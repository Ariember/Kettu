//! Embedded diagram reference parsing, local same-project/same-account resolution,
//! static SVG rendering, PNG baking for documents and slide decks, and staleness tracking.
//!
//! Mirrors `src/shared/diagram-embed.ts`, `src/agent-host/artifacts/embedded-diagrams.ts`,
//! `src/shared/diagram/{palette,measure,drawing,svg}.ts`,
//! `src/host-services/sharing/bake-diagrams.ts`, and
//! `src/host-services/sharing/diagram-staleness.ts`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::desktop::account::store::{
    check_profile_dir, check_regular_file_or_missing, is_symlink_or_reparse, read_checked_file,
    sha256_hex,
};

use super::kettu::PageFile;
use super::store::{SharingFailure, is_artifact_id};
use super::viewers::{ArtifactTypeName, PublishLocale};

pub const ARTIFACT_LINK_PREFIX: &str = "kettu://artifact/";
pub const MAX_EMBEDDED_DIAGRAMS: usize = 40;
const MAX_OVERFLOW_DIAGRAMS: usize = 200;
const MAX_SLIDE_ELEMENTS: usize = 60;
const MAX_DIAGRAM_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_ENTRY_FILE_BYTES: usize = 20 * 1024 * 1024;
const MAX_BAKED_PNG_BYTES: usize = 20 * 1024 * 1024;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Rasterizes a self-contained static diagram SVG into PNG bytes for static published bundles.
///
/// Desktop can implement this hook with `resvg` + `tiny-skia` PNG encoding without adding
/// image rendering crates to `kettu-host-core`. Returning `None` refuses the publish rather
/// than writing raw `kettu://` links or placeholder images.
pub trait DiagramRasterizer: Send + Sync {
    fn rasterize(&self, svg: &str, width: u32, height: u32) -> Option<Vec<u8>>;
}

/// Validates that rasterized bytes are non-empty PNG data within the publish file size cap.
pub fn is_valid_png(bytes: &[u8]) -> bool {
    bytes.len() >= PNG_MAGIC.len()
        && bytes.len() <= MAX_BAKED_PNG_BYTES
        && bytes.starts_with(PNG_MAGIC)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiagramRef {
    pub id: String,
    pub page: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownDiagramRef {
    pub target: String,
    pub alt: String,
    pub diagram_ref: Option<DiagramRef>,
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmbeddedDiagramStatus {
    Ready,
    Deleted,
    OtherProject,
    Forbidden,
    NotFound,
    MissingPage,
    NotDiagram,
    TooMany,
    Unavailable,
}

impl EmbeddedDiagramStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Deleted => "deleted",
            Self::OtherProject => "other_project",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::MissingPage => "missing_page",
            Self::NotDiagram => "not_diagram",
            Self::TooMany => "too_many",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedDiagramSnapshot {
    pub key: String,
    pub id: String,
    pub page_id: Option<String>,
    pub status: EmbeddedDiagramStatus,
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddedDiagramSvg {
    pub key: String,
    pub id: String,
    pub page_id: Option<String>,
    pub title: String,
    pub page_name: String,
    pub svg: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ResolvedEmbeddedDiagrams {
    pub snapshots: HashMap<String, EmbeddedDiagramSnapshot>,
    pub svgs: Vec<EmbeddedDiagramSvg>,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BakedPublishedDiagrams {
    pub entry_text: String,
    pub extra_files: Vec<PageFile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedPublishedDiagrams {
    pub entry_path: String,
    pub entry_bytes: Vec<u8>,
    pub extra_files: Vec<PageFile>,
    pub diagrams_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleDiagramEntry {
    pub digest: String,
    pub changed_at: u64,
}

#[derive(Clone, Copy, Debug)]
struct FallbackCopy {
    diagram: &'static str,
    unavailable: &'static str,
    too_many: &'static str,
}

fn fallback_copy(locale: PublishLocale) -> FallbackCopy {
    match locale {
        PublishLocale::ZhCn => FallbackCopy {
            diagram: "\u{56fe}",
            unavailable: "\u{56fe}\u{6682}\u{4e0d}\u{53ef}\u{7528}",
            too_many: "\u{8fd9}\u{4e00}\u{9875}\u{91cc}\u{7684}\u{56fe}\u{592a}\u{591a}\u{4e86}",
        },
        PublishLocale::En => FallbackCopy {
            diagram: "Diagram",
            unavailable: "Diagram unavailable",
            too_many: "Too many diagrams here",
        },
    }
}

pub fn is_kettu_target(target: &str) -> bool {
    target.len() >= 6 && target.as_bytes()[..6].eq_ignore_ascii_case(b"kettu:")
}

pub fn diagram_ref_key(r: &DiagramRef) -> String {
    match &r.page {
        Some(p) => format!("{}/{p}", r.id),
        None => r.id.clone(),
    }
}

pub fn is_diagram_id(s: &str) -> bool {
    let count = s.chars().count();
    if count == 0 || count > 64 {
        return false;
    }
    s.chars().all(|c| {
        c.is_alphanumeric()
            || c == '_'
            || c == '-'
            || matches!(
                c as u32,
                0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
            )
    })
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Parses `kettu://artifact/<id>` or `kettu://artifact/<id>/page/<pageId>`,
/// matching `parseDiagramRef()` in `src/shared/diagram-embed.ts`.
pub fn parse_diagram_ref(target: &str) -> Option<DiagramRef> {
    let trimmed = target.trim();
    let rest = trimmed.strip_prefix(ARTIFACT_LINK_PREFIX)?;
    if trimmed.contains('?') || trimmed.contains('#') {
        return None;
    }
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        [id] if is_artifact_id(id) => Some(DiagramRef {
            id: (*id).to_owned(),
            page: None,
        }),
        [id, "page", encoded] if is_artifact_id(id) => {
            let page = percent_decode_utf8(encoded)?;
            if !is_diagram_id(&page) {
                return None;
            }
            Some(DiagramRef {
                id: (*id).to_owned(),
                page: Some(page),
            })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Markdown diagram reference scanner and rewriter
// ---------------------------------------------------------------------------

struct ScannedLinkRef {
    label: String,
    from: usize,
    to: usize,
}

struct ScannedMarkdownRefs {
    refs: Vec<(MarkdownDiagramRef, Option<String>)>,
    link_refs: Vec<ScannedLinkRef>,
    non_image_link_labels: HashSet<String>,
}

fn normal_label(inner: &str) -> String {
    inner
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn unwrap_url(target: &str) -> &str {
    target
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(target)
}

fn is_escaped_at(bytes: &[u8], pos: usize) -> bool {
    let mut slashes = 0usize;
    let mut i = pos;
    while i > 0 && bytes[i - 1] == b'\\' {
        slashes += 1;
        i -= 1;
    }
    slashes % 2 == 1
}

/// Computes code block byte spans (fenced & indented) and link reference definitions.
fn scan_block_structure(
    text: &str,
) -> (
    Vec<(usize, usize)>,
    HashMap<String, String>,
    Vec<ScannedLinkRef>,
) {
    let mut code_spans: Vec<(usize, usize)> = Vec::new();
    let mut references: HashMap<String, String> = HashMap::new();
    let mut link_refs: Vec<ScannedLinkRef> = Vec::new();

    let mut active_fence: Option<(u8, usize, usize)> = None;
    let mut prev_blank = true;
    let mut in_indented_code = false;
    let mut indent_start = 0usize;

    let mut offset = 0usize;
    for raw_line in text.split_inclusive('\n') {
        let line_start = offset;
        offset += raw_line.len();
        let line_no_nl = raw_line
            .strip_suffix('\n')
            .unwrap_or(raw_line)
            .strip_suffix('\r')
            .unwrap_or(raw_line.strip_suffix('\n').unwrap_or(raw_line));
        let line_content_end = line_start + line_no_nl.len();

        // Strip blockquote prefixes for fence checks.
        let mut stripped = line_no_nl;
        let mut leading_prefix_len = 0usize;
        loop {
            let sp = stripped.bytes().take_while(|&b| b == b' ').take(3).count();
            if stripped.as_bytes().get(sp) == Some(&b'>') {
                let mut adv = sp + 1;
                if stripped.as_bytes().get(adv) == Some(&b' ') {
                    adv += 1;
                }
                stripped = &stripped[adv..];
                leading_prefix_len += adv;
            } else {
                break;
            }
        }

        if let Some((fch, flen, start)) = active_fence {
            let sp = stripped.bytes().take_while(|&b| b == b' ').take(3).count();
            let rest = &stripped[sp..];
            let run = rest.bytes().take_while(|&b| b == fch).count();
            if run >= flen && rest[run..].bytes().all(|b| b == b' ' || b == b'\t') {
                code_spans.push((start, offset));
                active_fence = None;
                prev_blank = false;
            }
            continue;
        }

        let is_blank = stripped.bytes().all(|b| b == b' ' || b == b'\t');
        let is_indented = leading_prefix_len == 0
            && (line_no_nl.starts_with("    ") || line_no_nl.starts_with('\t'));

        if in_indented_code {
            if is_indented || is_blank {
                continue;
            } else {
                code_spans.push((indent_start, line_start));
                in_indented_code = false;
            }
        } else if prev_blank && is_indented && !is_blank {
            in_indented_code = true;
            indent_start = line_start;
            prev_blank = false;
            continue;
        }

        // Check fenced code opening.
        let sp = stripped.bytes().take_while(|&b| b == b' ').take(3).count();
        let after_sp = &stripped[sp..];
        if let Some(&first) = after_sp.as_bytes().first()
            && (first == b'`' || first == b'~')
        {
            let run = after_sp.bytes().take_while(|&b| b == first).count();
            if run >= 3 {
                let info = &after_sp[run..];
                if !(first == b'`' && info.as_bytes().contains(&b'`')) {
                    active_fence = Some((first, run, line_start));
                    prev_blank = false;
                    continue;
                }
            }
        }

        // Check link reference definition at top level: `[label]: url [title]`.
        if leading_prefix_len == 0
            && !is_blank
            && let Some((label, url)) = parse_link_reference_def(line_no_nl)
        {
            references.entry(label.clone()).or_insert(url);
            link_refs.push(ScannedLinkRef {
                label,
                from: line_start,
                to: line_content_end,
            });
            prev_blank = false;
            continue;
        }

        prev_blank = is_blank;
    }

    if let Some((_, _, start)) = active_fence {
        code_spans.push((start, text.len()));
    }
    if in_indented_code {
        code_spans.push((indent_start, text.len()));
    }
    (code_spans, references, link_refs)
}

fn parse_link_reference_def(line: &str) -> Option<(String, String)> {
    let sp = line.bytes().take_while(|&b| b == b' ').take(3).count();
    let rest = &line[sp..];
    if !rest.starts_with('[') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut i = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'[' {
            return None;
        }
        if bytes[i] == b']' {
            break;
        }
        i += 1;
    }
    if i >= bytes.len() || bytes.get(i + 1) != Some(&b':') {
        return None;
    }
    let raw_label = &rest[1..i];
    if raw_label.trim().is_empty() {
        return None;
    }
    let after_colon = rest[i + 2..].trim_start_matches([' ', '\t']);
    if after_colon.is_empty() {
        return None;
    }
    let (url, rem) = if let Some(inner) = after_colon.strip_prefix('<') {
        let close = inner.find('>')?;
        (&after_colon[..close + 2], &inner[close + 1..])
    } else {
        let end = after_colon
            .find(|c: char| c.is_whitespace())
            .unwrap_or(after_colon.len());
        (&after_colon[..end], &after_colon[end..])
    };
    let rem = rem.trim();
    if !rem.is_empty() {
        let valid_title = (rem.starts_with('"') && rem.ends_with('"') && rem.len() >= 2)
            || (rem.starts_with('\'') && rem.ends_with('\'') && rem.len() >= 2)
            || (rem.starts_with('(') && rem.ends_with(')') && rem.len() >= 2);
        if !valid_title {
            return None;
        }
    }
    Some((normal_label(raw_label), url.to_owned()))
}

fn find_matching_bracket(bytes: &[u8], open_pos: usize) -> Option<usize> {
    let mut i = open_pos + 1;
    let mut depth = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            i += ticks;
            let mut found_close = false;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                    i += run;
                    if run == ticks {
                        found_close = true;
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            if !found_close {
                return None;
            }
            continue;
        }
        if bytes[i] == b'[' {
            depth += 1;
        } else if bytes[i] == b']' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn parse_inline_dest(text: &str, open_paren: usize) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let mut i = open_paren + 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let url_start = i;
    let url_end;
    if bytes[i] == b'<' {
        i += 1;
        while i < bytes.len() && bytes[i] != b'>' && bytes[i] != b'\n' && bytes[i] != b'\r' {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
            } else {
                i += 1;
            }
        }
        if bytes.get(i) != Some(&b'>') {
            return None;
        }
        i += 1;
        url_end = i;
    } else {
        let mut paren_depth = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b.is_ascii_whitespace() {
                break;
            }
            if b == b'(' {
                paren_depth += 1;
            } else if b == b')' {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
            }
            i += 1;
        }
        url_end = i;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) == Some(&b')') {
        return Some((text[url_start..url_end].to_owned(), i + 1));
    }
    // Skip optional quoted title before `)`.
    let quote = *bytes.get(i)?;
    let close_quote = match quote {
        b'"' => b'"',
        b'\'' => b'\'',
        b'(' => b')',
        _ => return None,
    };
    i += 1;
    while i < bytes.len() && bytes[i] != close_quote {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
        } else {
            i += 1;
        }
    }
    if bytes.get(i) != Some(&close_quote) {
        return None;
    }
    i += 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) == Some(&b')') {
        Some((text[url_start..url_end].to_owned(), i + 1))
    } else {
        None
    }
}

fn scan_markdown_diagram_refs(text: &str) -> ScannedMarkdownRefs {
    let (code_spans, references, link_refs) = scan_block_structure(text);
    let mut non_image_link_labels = HashSet::new();
    let mut refs = Vec::new();
    let bytes = text.as_bytes();
    let mut code_idx = 0usize;
    let mut def_idx = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        // Advance past code blocks.
        while code_idx < code_spans.len() && code_spans[code_idx].1 <= i {
            code_idx += 1;
        }
        if code_idx < code_spans.len() && i >= code_spans[code_idx].0 {
            i = code_spans[code_idx].1;
            continue;
        }
        // Advance past link reference definition lines themselves.
        while def_idx < link_refs.len() && link_refs[def_idx].to <= i {
            def_idx += 1;
        }
        if def_idx < link_refs.len() && i >= link_refs[def_idx].from {
            i = link_refs[def_idx].to;
            continue;
        }

        // Skip inline code spans.
        if bytes[i] == b'`' && !is_escaped_at(bytes, i) {
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let mut j = i + ticks;
            let mut closed = None;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                    j += run;
                    if run == ticks {
                        closed = Some(j);
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            if let Some(end) = closed {
                i = end;
            } else {
                i += ticks;
            }
            continue;
        }

        // Image: `![alt](...)` or `![alt][label]` or `![alt][]` or `![alt]`.
        if bytes[i] == b'!' && bytes.get(i + 1) == Some(&b'[') && !is_escaped_at(bytes, i) {
            if let Some(alt_close) = find_matching_bracket(bytes, i + 1) {
                let alt = &text[i + 2..alt_close];
                let after = alt_close + 1;
                let parsed: Option<(String, Option<String>, usize)> =
                    if bytes.get(after) == Some(&b'(') {
                        parse_inline_dest(text, after).map(|(url, end)| (url, None, end))
                    } else if bytes.get(after) == Some(&b'[') {
                        find_matching_bracket(bytes, after).and_then(|label_close| {
                            let raw_label = &text[after + 1..label_close];
                            let key = if raw_label.is_empty() {
                                normal_label(alt)
                            } else {
                                normal_label(raw_label)
                            };
                            references
                                .get(&key)
                                .map(|url| (url.clone(), Some(key), label_close + 1))
                        })
                    } else {
                        let key = normal_label(alt);
                        references
                            .get(&key)
                            .map(|url| (url.clone(), Some(key), after))
                    };

                if let Some((raw_url, ref_label, end)) = parsed {
                    let target = unwrap_url(&raw_url).to_owned();
                    if is_kettu_target(&target) {
                        let diagram_ref = parse_diagram_ref(&target);
                        refs.push((
                            MarkdownDiagramRef {
                                target,
                                alt: alt.to_owned(),
                                diagram_ref,
                                from: i,
                                to: end,
                            },
                            ref_label,
                        ));
                    }
                    i = end;
                    continue;
                }
            }
        }

        // Non-image reference link: record label without skipping nested image syntax.
        if bytes[i] == b'['
            && !is_escaped_at(bytes, i)
            && !(i > 0 && bytes[i - 1] == b'!' && !is_escaped_at(bytes, i - 1))
        {
            if let Some(close) = find_matching_bracket(bytes, i) {
                let inner = &text[i + 1..close];
                let after = close + 1;
                if bytes.get(after) == Some(&b'[') {
                    if let Some(label_close) = find_matching_bracket(bytes, after) {
                        let raw_label = &text[after + 1..label_close];
                        let key = if raw_label.is_empty() {
                            normal_label(inner)
                        } else {
                            normal_label(raw_label)
                        };
                        if references.contains_key(&key) {
                            non_image_link_labels.insert(key);
                        }
                    }
                } else if bytes.get(after) != Some(&b'(') {
                    let key = normal_label(inner);
                    if references.contains_key(&key) {
                        non_image_link_labels.insert(key);
                    }
                }
            }
        }

        i += 1;
    }

    ScannedMarkdownRefs {
        refs,
        link_refs,
        non_image_link_labels,
    }
}

/// Every `![alt](kettu:...)` image reference in `text`, ignoring code blocks and inline code.
pub fn markdown_diagram_refs(text: &str) -> Vec<MarkdownDiagramRef> {
    if !text.to_ascii_lowercase().contains("kettu:") {
        return Vec::new();
    }
    scan_markdown_diagram_refs(text)
        .refs
        .into_iter()
        .map(|(entry, _)| entry)
        .collect()
}

/// Unique valid diagram references in `document.md`, preserving first-seen order.
pub fn unique_markdown_diagram_refs(text: &str) -> Vec<DiagramRef> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in markdown_diagram_refs(text) {
        let Some(r) = entry.diagram_ref else {
            continue;
        };
        let key = diagram_ref_key(&r);
        if seen.insert(key) {
            out.push(r);
        }
    }
    out
}

/// Rewrites every `kettu:` image reference in `text`, dropping reference definitions used
/// solely by rewritten diagram images, matching `rewriteMarkdownDiagramRefs()`.
pub fn rewrite_markdown_diagram_refs(
    text: &str,
    mut replace: impl FnMut(&MarkdownDiagramRef) -> String,
) -> String {
    if !text.to_ascii_lowercase().contains("kettu:") {
        return text.to_owned();
    }
    let scanned = scan_markdown_diagram_refs(text);
    if scanned.refs.is_empty() {
        return text.to_owned();
    }
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut rewritten_labels = HashSet::new();
    for (entry, ref_label) in &scanned.refs {
        let value = replace(entry);
        edits.push((entry.from, entry.to, value.clone()));
        if let Some(label) = ref_label
            && value != text[entry.from..entry.to]
        {
            rewritten_labels.insert(label.clone());
        }
    }
    let bytes = text.as_bytes();
    for def in &scanned.link_refs {
        if !rewritten_labels.contains(&def.label)
            || scanned.non_image_link_labels.contains(&def.label)
        {
            continue;
        }
        let mut to = def.to;
        if def.from == 0 || bytes.get(def.from - 1) == Some(&b'\n') {
            if bytes.get(to) == Some(&b'\r') && bytes.get(to + 1) == Some(&b'\n') {
                to += 2;
            } else if bytes.get(to) == Some(&b'\n') {
                to += 1;
            }
        }
        edits.push((def.from, to, String::new()));
    }
    edits.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = text.to_owned();
    for (from, to, value) in edits {
        out.replace_range(from..to, &value);
    }
    out
}

// ---------------------------------------------------------------------------
// Slide deck diagram references & baking
// ---------------------------------------------------------------------------

/// Extracts unique valid diagram references from a parsed `slides.json` deck,
/// matching `deckDiagramRefs()` in `src/shared/artifact-slides.ts`.
pub fn deck_diagram_refs(deck: &Value) -> Vec<DiagramRef> {
    let Some(slides) = deck.get("slides").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push_ref = |id: &str, page: Option<&str>| {
        if !is_artifact_id(id) {
            return;
        }
        if let Some(p) = page
            && !is_diagram_id(p)
        {
            return;
        }
        let r = DiagramRef {
            id: id.to_owned(),
            page: page.map(str::to_owned),
        };
        let key = diagram_ref_key(&r);
        if seen.insert(key) {
            out.push(r);
        }
    };
    for slide in slides {
        let Some(obj) = slide.as_object() else {
            continue;
        };
        let layout = obj.get("layout").and_then(Value::as_str);
        if matches!(layout, Some("diagram" | "bullets"))
            && let Some(id) = obj.get("diagram").and_then(Value::as_str)
        {
            let page = obj.get("page").and_then(Value::as_str);
            push_ref(id, page);
        }
        if let Some(elements) = obj.get("elements").and_then(Value::as_array) {
            for elem in elements {
                let Some(eobj) = elem.as_object() else {
                    continue;
                };
                if eobj.get("type").and_then(Value::as_str) == Some("diagram")
                    && let Some(id) = eobj.get("diagram").and_then(Value::as_str)
                {
                    let page = eobj.get("page").and_then(Value::as_str);
                    push_ref(id, page);
                }
            }
        }
    }
    out
}

/// Returns `true` when `entry_text` for a `document` or `slides` artifact contains
/// any diagram reference (valid or invalid `kettu:` / slide diagram field).
pub fn entry_has_diagram_refs(kind: ArtifactTypeName, entry_text: &str) -> bool {
    match kind {
        ArtifactTypeName::Document => !markdown_diagram_refs(entry_text).is_empty(),
        ArtifactTypeName::Slides => {
            let Ok(deck) = serde_json::from_str::<Value>(entry_text) else {
                return false;
            };
            let Some(slides) = deck.get("slides").and_then(Value::as_array) else {
                return false;
            };
            slides.iter().any(|slide| {
                let Some(obj) = slide.as_object() else {
                    return false;
                };
                if obj.get("layout").and_then(Value::as_str) == Some("diagram")
                    || obj.get("diagram").is_some_and(|v| !v.is_null())
                {
                    return true;
                }
                obj.get("elements")
                    .and_then(Value::as_array)
                    .is_some_and(|els| {
                        els.iter()
                            .any(|e| e.get("type").and_then(Value::as_str) == Some("diagram"))
                    })
            })
        }
        _ => false,
    }
}

fn safe_markdown_alt(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_nl = false;
    for ch in text.chars() {
        if ch == '\r' || ch == '\n' {
            if !prev_nl {
                out.push(' ');
                prev_nl = true;
            }
        } else {
            prev_nl = false;
            if ch != '[' && ch != ']' {
                out.push(ch);
            }
        }
    }
    out.trim().to_owned()
}

fn slide_size(aspect: Option<&str>) -> (i64, i64) {
    if aspect == Some("4:3") {
        (960, 720)
    } else {
        (1280, 720)
    }
}

fn remap_boxes_diagram_to_image(boxes: Option<&Value>) -> Option<Value> {
    let obj = boxes?.as_object()?;
    let mut next = obj.clone();
    if let Some(diag_box) = next.remove("diagram") {
        next.insert("image".into(), diag_box);
    }
    Some(Value::Object(next))
}

fn bake_slide(
    slide: &Value,
    aspect: Option<&str>,
    baked_path: &dyn Fn(&str, Option<&str>) -> Option<String>,
    status_of: &dyn Fn(&str, Option<&str>) -> Option<EmbeddedDiagramStatus>,
    fallback: FallbackCopy,
) -> Value {
    let Some(obj) = slide.as_object() else {
        return slide.clone();
    };
    let unavailable_text = |id: &str, page: Option<&str>, alt: Option<&str>| -> String {
        if status_of(id, page) == Some(EmbeddedDiagramStatus::TooMany) {
            fallback.too_many.to_owned()
        } else {
            alt.map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(fallback.unavailable)
                .to_owned()
        }
    };

    let baked_elements: Option<Vec<Value>> =
        obj.get("elements")
            .and_then(Value::as_array)
            .map(|elements| {
                elements
                    .iter()
                    .map(|elem| {
                        let Some(eobj) = elem.as_object() else {
                            return elem.clone();
                        };
                        if eobj.get("type").and_then(Value::as_str) != Some("diagram") {
                            return elem.clone();
                        }
                        let id = eobj.get("diagram").and_then(Value::as_str).unwrap_or("");
                        let page = eobj.get("page").and_then(Value::as_str);
                        let alt = eobj.get("alt").and_then(Value::as_str);
                        let mut out = Map::new();
                        if let Some(path) = baked_path(id, page) {
                            out.insert("type".into(), json!("image"));
                            for k in ["x", "y", "w", "h"] {
                                if let Some(v) = eobj.get(k) {
                                    out.insert(k.into(), v.clone());
                                }
                            }
                            out.insert("image".into(), json!(path));
                            if let Some(a) = alt
                                && !a.is_empty()
                            {
                                out.insert("alt".into(), json!(a));
                            }
                        } else {
                            out.insert("type".into(), json!("text"));
                            for k in ["x", "y", "w", "h"] {
                                if let Some(v) = eobj.get(k) {
                                    out.insert(k.into(), v.clone());
                                }
                            }
                            out.insert("text".into(), json!(unavailable_text(id, page, alt)));
                            out.insert("align".into(), json!("center"));
                            out.insert("valign".into(), json!("middle"));
                        }
                        Value::Object(out)
                    })
                    .collect()
            });

    let layout = obj.get("layout").and_then(Value::as_str);

    if layout == Some("diagram") {
        let id = obj.get("diagram").and_then(Value::as_str).unwrap_or("");
        let page = obj.get("page").and_then(Value::as_str);
        let alt = obj.get("alt").and_then(Value::as_str);
        let title = obj.get("title").and_then(Value::as_str);
        if let Some(path) = baked_path(id, page) {
            let mut next = obj.clone();
            next.remove("diagram");
            next.remove("page");
            let remapped_boxes = remap_boxes_diagram_to_image(next.remove("boxes").as_ref());
            next.insert("layout".into(), json!("image"));
            next.insert("image".into(), json!(path));
            let resolved_alt = alt
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| title.map(str::trim).filter(|s| !s.is_empty()))
                .unwrap_or(fallback.diagram);
            next.insert("alt".into(), json!(resolved_alt));
            if let Some(b) = remapped_boxes {
                next.insert("boxes".into(), b);
            }
            if let Some(els) = baked_elements {
                next.insert("elements".into(), Value::Array(els));
            }
            return Value::Object(next);
        }

        let (width, height) = slide_size(aspect);
        let mut fallback_elements: Vec<Value> = Vec::new();
        if let Some(t) = title
            && !t.trim().is_empty()
        {
            fallback_elements.push(json!({
                "type": "text",
                "role": "title",
                "x": 96,
                "y": 64,
                "w": width - 192,
                "h": 100,
                "text": t,
                "size": 44,
                "bold": true,
            }));
        }
        let y_pos = ((height as f64) * 0.42).round() as i64;
        fallback_elements.push(json!({
            "type": "text",
            "x": 96,
            "y": y_pos,
            "w": width - 192,
            "h": 120,
            "text": unavailable_text(id, page, alt),
            "size": 24,
            "align": "center",
            "valign": "middle",
        }));
        if let Some(els) = baked_elements {
            fallback_elements.extend(els);
        }
        fallback_elements.truncate(MAX_SLIDE_ELEMENTS);
        let mut next = Map::new();
        next.insert("layout".into(), json!("blank"));
        next.insert("elements".into(), Value::Array(fallback_elements));
        if let Some(notes) = obj.get("notes")
            && notes.as_str().is_some_and(|s| !s.is_empty())
        {
            next.insert("notes".into(), notes.clone());
        }
        return Value::Object(next);
    }

    if layout == Some("bullets")
        && let Some(id) = obj.get("diagram").and_then(Value::as_str)
    {
        let page = obj.get("page").and_then(Value::as_str);
        let orig_alt = obj.get("alt").cloned();
        let orig_boxes = obj.get("boxes").cloned();
        let mut next = obj.clone();
        next.remove("diagram");
        next.remove("page");
        next.remove("alt");
        next.remove("boxes");
        if let Some(path) = baked_path(id, page) {
            next.insert("image".into(), json!(path));
            if let Some(a) = orig_alt
                && a.as_str().is_some_and(|s| !s.is_empty())
            {
                next.insert("alt".into(), a);
            }
            if let Some(b) = remap_boxes_diagram_to_image(orig_boxes.as_ref()) {
                next.insert("boxes".into(), b);
            }
        } else if let Some(Value::Object(mut bmap)) = orig_boxes {
            bmap.remove("diagram");
            if !bmap.is_empty() {
                next.insert("boxes".into(), Value::Object(bmap));
            }
        }
        if let Some(els) = baked_elements {
            next.insert("elements".into(), Value::Array(els));
        }
        return Value::Object(next);
    }

    if let Some(els) = baked_elements {
        let mut next = obj.clone();
        next.insert("elements".into(), Value::Array(els));
        return Value::Object(next);
    }
    slide.clone()
}

/// Rasterizes ready embedded diagrams to PNGs under `images/` and rewrites `entry_text`
/// so no live `kettu://` link, diagram artifact ID, or unreferenced page survives into
/// the published copy. Matches `bakePublishedDiagrams()` in `bake-diagrams.ts`.
pub fn bake_published_diagrams(
    kind: ArtifactTypeName,
    entry_text: &str,
    existing_paths: &HashSet<String>,
    embedded: &ResolvedEmbeddedDiagrams,
    rasterize: &dyn DiagramRasterizer,
    locale: PublishLocale,
) -> Result<Option<BakedPublishedDiagrams>, SharingFailure> {
    if !matches!(kind, ArtifactTypeName::Document | ArtifactTypeName::Slides) {
        return Ok(None);
    }
    if embedded.snapshots.is_empty() && !entry_has_diagram_refs(kind, entry_text) {
        return Ok(None);
    }
    let copy = fallback_copy(locale);
    let mut taken: HashSet<String> = existing_paths
        .iter()
        .map(|p| p.to_ascii_lowercase())
        .collect();
    let mut counter = 0usize;
    let mut next_path = || -> String {
        loop {
            counter += 1;
            let candidate = format!("images/kettu-diagram-{counter}.png");
            if taken.insert(candidate.to_ascii_lowercase()) {
                return candidate;
            }
        }
    };

    let mut extra_files = Vec::with_capacity(embedded.svgs.len());
    let mut baked_by_key: HashMap<String, String> = HashMap::with_capacity(embedded.svgs.len());
    for svg_entry in &embedded.svgs {
        let Some(png) = rasterize.rasterize(&svg_entry.svg, svg_entry.width, svg_entry.height)
        else {
            return Err(SharingFailure::Failed);
        };
        if !is_valid_png(&png) {
            return Err(SharingFailure::Failed);
        }
        let path = next_path();
        baked_by_key.insert(svg_entry.key.clone(), path.clone());
        extra_files.push(PageFile { path, bytes: png });
    }

    if kind == ArtifactTypeName::Document {
        let rewritten = rewrite_markdown_diagram_refs(entry_text, |entry| {
            if let Some(ref r) = entry.diagram_ref {
                let key = diagram_ref_key(r);
                let snap = embedded.snapshots.get(&key);
                if let Some(baked) = baked_by_key.get(&key) {
                    let raw_label = if !entry.alt.is_empty() {
                        entry.alt.as_str()
                    } else if let Some(t) = snap.and_then(|s| s.title.as_deref()) {
                        t
                    } else {
                        copy.diagram
                    };
                    let label = safe_markdown_alt(raw_label);
                    return format!("![{label}]({baked})");
                }
                if snap.is_some_and(|s| s.status == EmbeddedDiagramStatus::TooMany) {
                    return format!("*({})*", safe_markdown_alt(copy.too_many));
                }
            }
            let raw_fallback = if !entry.alt.is_empty() {
                entry.alt.as_str()
            } else {
                copy.unavailable
            };
            format!("*({})*", safe_markdown_alt(raw_fallback))
        });
        return Ok(Some(BakedPublishedDiagrams {
            entry_text: rewritten,
            extra_files,
        }));
    }

    let mut deck: Value = serde_json::from_str(entry_text).map_err(|_| SharingFailure::Failed)?;
    let obj = deck.as_object_mut().ok_or(SharingFailure::Failed)?;
    let aspect = obj.get("aspect").and_then(Value::as_str).map(str::to_owned);
    let slides = obj
        .get("slides")
        .and_then(Value::as_array)
        .ok_or(SharingFailure::Failed)?
        .clone();

    let lookup_baked = |id: &str, page: Option<&str>| -> Option<String> {
        let key = diagram_ref_key(&DiagramRef {
            id: id.to_owned(),
            page: page.map(str::to_owned),
        });
        baked_by_key.get(&key).cloned()
    };
    let lookup_status = |id: &str, page: Option<&str>| -> Option<EmbeddedDiagramStatus> {
        let key = diagram_ref_key(&DiagramRef {
            id: id.to_owned(),
            page: page.map(str::to_owned),
        });
        embedded.snapshots.get(&key).map(|s| s.status)
    };
    let next_slides: Vec<Value> = slides
        .iter()
        .map(|s| bake_slide(s, aspect.as_deref(), &lookup_baked, &lookup_status, copy))
        .collect();
    obj.insert("slides".into(), Value::Array(next_slides));
    let serialized = serde_json::to_string_pretty(&deck).map_err(|_| SharingFailure::Failed)?;
    Ok(Some(BakedPublishedDiagrams {
        entry_text: serialized,
        extra_files,
    }))
}

/// Resolves and bakes embedded diagrams for a document or slide deck before publishing.
/// Refuses to publish raw diagram references whenever rasterization is unavailable.
#[allow(clippy::too_many_arguments)]
pub fn prepare_published_diagrams(
    profile: &Path,
    conn: &Connection,
    host_project: &str,
    active_account_id: Option<&str>,
    kind: ArtifactTypeName,
    entry_text: &str,
    existing_paths: &HashSet<String>,
    rasterize: Option<&dyn DiagramRasterizer>,
    locale: PublishLocale,
) -> Result<Option<PreparedPublishedDiagrams>, SharingFailure> {
    if !matches!(kind, ArtifactTypeName::Document | ArtifactTypeName::Slides) {
        return Ok(None);
    }
    if !entry_has_diagram_refs(kind, entry_text) {
        return Ok(None);
    }
    let Some(rasterize) = rasterize else {
        return Err(SharingFailure::Unavailable);
    };
    let embedded = resolve_local_embedded_diagrams(
        profile,
        conn,
        host_project,
        active_account_id,
        kind,
        entry_text,
    )?;
    let Some(baked) = bake_published_diagrams(
        kind,
        entry_text,
        existing_paths,
        &embedded,
        rasterize,
        locale,
    )?
    else {
        return Ok(None);
    };
    Ok(Some(PreparedPublishedDiagrams {
        entry_path: kind.content_entry().to_owned(),
        entry_bytes: baked.entry_text.into_bytes(),
        extra_files: baked.extra_files,
        diagrams_digest: embedded.digest,
    }))
}

// ---------------------------------------------------------------------------
// Local SQLite embedded diagram resolution (same-project + same-account)
// ---------------------------------------------------------------------------

enum TargetDiagram {
    Ready { title: String, pages: Vec<Value> },
    Deleted { title: String },
    OtherProject,
    Forbidden,
    NotFound,
    NotDiagram { title: String },
    Unavailable { title: Option<String> },
}

fn artifact_visible(owner_account_id: Option<&str>, active_account_id: Option<&str>) -> bool {
    match owner_account_id {
        None => true,
        Some(owner) => active_account_id.is_some_and(|cur| cur == owner),
    }
}

fn read_content_file_checked(
    content_dir: &Path,
    canonical_content: &Path,
    hash: &str,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let path = content_dir.join(hash);
    let buf = read_checked_file(&path, max_bytes as u64).ok()??;
    let canonical_file = fs::canonicalize(&path).ok()?;
    if !canonical_file.starts_with(canonical_content) {
        return None;
    }
    Some(buf)
}

fn load_target_diagram(
    content_dir: &Path,
    canonical_content: &Path,
    conn: &Connection,
    host_project: &str,
    active_account_id: Option<&str>,
    target_id: &str,
) -> TargetDiagram {
    let row: Option<(String, String, i64, Option<i64>, Option<String>)> = match conn
        .query_row(
            "SELECT project, title, head, deleted_at, owner_account_id FROM artifacts WHERE id = ?",
            params![target_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
    {
        Ok(r) => r,
        Err(_) => return TargetDiagram::Unavailable { title: None },
    };
    let Some((project, title, head, deleted_at, owner_account_id)) = row else {
        return TargetDiagram::NotFound;
    };
    if !artifact_visible(owner_account_id.as_deref(), active_account_id) {
        return TargetDiagram::Forbidden;
    }
    if project != host_project {
        return TargetDiagram::OtherProject;
    }
    if deleted_at.is_some() {
        return TargetDiagram::Deleted { title };
    }
    let type_name: Option<String> = match conn
        .query_row(
            "SELECT type FROM artifact_types WHERE artifact_id = ? AND n = ?",
            params![target_id, head],
            |r| r.get(0),
        )
        .optional()
    {
        Ok(t) => t,
        Err(_) => return TargetDiagram::Unavailable { title: Some(title) },
    };
    if type_name.as_deref() != Some("diagram") {
        return TargetDiagram::NotDiagram { title };
    }
    let hash: Option<String> = match conn
        .query_row(
            "SELECT hash FROM artifact_files WHERE artifact_id = ? AND n = ? AND path = 'diagram.json'",
            params![target_id, head],
            |r| r.get(0),
        )
        .optional()
    {
        Ok(h) => h,
        Err(_) => return TargetDiagram::Unavailable { title: Some(title) },
    };
    let Some(hash) = hash else {
        return TargetDiagram::Unavailable { title: Some(title) };
    };
    let Some(bytes) = read_content_file_checked(
        content_dir,
        canonical_content,
        &hash,
        MAX_DIAGRAM_FILE_BYTES,
    ) else {
        return TargetDiagram::Unavailable { title: Some(title) };
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return TargetDiagram::Unavailable { title: Some(title) };
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return TargetDiagram::Unavailable { title: Some(title) };
    };
    if val.get("format").is_some_and(|f| f.as_u64() != Some(1)) {
        return TargetDiagram::Unavailable { title: Some(title) };
    }
    let Some(pages) = val.get("pages").and_then(Value::as_array).filter(|p| {
        !p.is_empty()
            && p.len() <= 30
            && p.iter().all(|page| {
                page.as_object().is_some_and(|obj| {
                    obj.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(is_diagram_id)
                        && obj.get("name").and_then(Value::as_str).is_some()
                        && obj.get("nodes").and_then(Value::as_array).is_some()
                })
            })
    }) else {
        return TargetDiagram::Unavailable { title: Some(title) };
    };
    TargetDiagram::Ready {
        title,
        pages: pages.clone(),
    }
}

/// Resolves all embedded diagram references for a local document or slide artifact,
/// enforcing same-project and active-account isolation and generating static SVGs
/// and a deterministic SHA-256 digest matching `resolveEmbeddedDiagrams()`.
pub fn resolve_local_embedded_diagrams(
    profile: &Path,
    conn: &Connection,
    host_project: &str,
    active_account_id: Option<&str>,
    kind: ArtifactTypeName,
    entry_text: &str,
) -> Result<ResolvedEmbeddedDiagrams, SharingFailure> {
    if !matches!(kind, ArtifactTypeName::Document | ArtifactTypeName::Slides) {
        return Ok(ResolvedEmbeddedDiagrams::default());
    }
    let (all_refs, dark_theme) = match kind {
        ArtifactTypeName::Document => (unique_markdown_diagram_refs(entry_text), false),
        ArtifactTypeName::Slides => {
            let Ok(deck) = serde_json::from_str::<Value>(entry_text) else {
                return Ok(ResolvedEmbeddedDiagrams::default());
            };
            let dark = deck.get("theme").and_then(Value::as_str) == Some("dark");
            (deck_diagram_refs(&deck), dark)
        }
        _ => return Ok(ResolvedEmbeddedDiagrams::default()),
    };
    if all_refs.is_empty() {
        return Ok(ResolvedEmbeddedDiagrams::default());
    }
    let artifacts_dir = profile.join("artifacts");
    let artifacts_meta =
        fs::symlink_metadata(&artifacts_dir).map_err(|_| SharingFailure::Unavailable)?;
    if is_symlink_or_reparse(&artifacts_meta) || !artifacts_meta.is_dir() {
        return Err(SharingFailure::Unavailable);
    }
    let content_dir = artifacts_dir.join("content");
    let content_meta =
        fs::symlink_metadata(&content_dir).map_err(|_| SharingFailure::Unavailable)?;
    if is_symlink_or_reparse(&content_meta) || !content_meta.is_dir() {
        return Err(SharingFailure::Unavailable);
    }
    let canonical_content =
        fs::canonicalize(&content_dir).map_err(|_| SharingFailure::Unavailable)?;

    let split_at = all_refs.len().min(MAX_EMBEDDED_DIAGRAMS);
    let refs = &all_refs[..split_at];
    let overflow_end = all_refs
        .len()
        .min(MAX_EMBEDDED_DIAGRAMS + MAX_OVERFLOW_DIAGRAMS);
    let overflow = &all_refs[split_at..overflow_end];

    let mut cache: HashMap<String, TargetDiagram> = HashMap::new();
    let mut snapshots = HashMap::with_capacity(refs.len() + overflow.len());
    let mut svgs = Vec::new();
    let mut digest_parts = Vec::with_capacity(refs.len() + overflow.len());

    for r in refs {
        let key = diagram_ref_key(r);
        if !cache.contains_key(&r.id) {
            let loaded = load_target_diagram(
                &content_dir,
                &canonical_content,
                conn,
                host_project,
                active_account_id,
                &r.id,
            );
            cache.insert(r.id.clone(), loaded);
        }
        let target = cache.get(&r.id).unwrap();
        let (status, title, drawn) = match target {
            TargetDiagram::Ready { title, pages } => {
                let page_val = match &r.page {
                    Some(pid) => pages
                        .iter()
                        .find(|p| p.get("id").and_then(Value::as_str) == Some(pid.as_str())),
                    None => pages.first(),
                };
                match page_val {
                    None => (
                        EmbeddedDiagramStatus::MissingPage,
                        Some(title.clone()),
                        String::new(),
                    ),
                    Some(page) => {
                        let page_name = page
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(title.as_str())
                            .to_owned();
                        let (svg, width, height) = render_diagram_svg(page, dark_theme);
                        svgs.push(EmbeddedDiagramSvg {
                            key: key.clone(),
                            id: r.id.clone(),
                            page_id: r.page.clone(),
                            title: title.clone(),
                            page_name,
                            svg,
                            width,
                            height,
                        });
                        let drawn = serde_json::to_string(page).unwrap_or_default();
                        (EmbeddedDiagramStatus::Ready, Some(title.clone()), drawn)
                    }
                }
            }
            TargetDiagram::Deleted { title } => (
                EmbeddedDiagramStatus::Deleted,
                Some(title.clone()),
                String::new(),
            ),
            TargetDiagram::OtherProject => {
                (EmbeddedDiagramStatus::OtherProject, None, String::new())
            }
            TargetDiagram::Forbidden => (EmbeddedDiagramStatus::Forbidden, None, String::new()),
            TargetDiagram::NotFound => (EmbeddedDiagramStatus::NotFound, None, String::new()),
            TargetDiagram::NotDiagram { title } => (
                EmbeddedDiagramStatus::NotDiagram,
                Some(title.clone()),
                String::new(),
            ),
            TargetDiagram::Unavailable { title } => (
                EmbeddedDiagramStatus::Unavailable,
                title.clone(),
                String::new(),
            ),
        };
        digest_parts.push(format!(
            "{key}\0{}\0{}\0{drawn}",
            status.as_str(),
            title.as_deref().unwrap_or("")
        ));
        snapshots.insert(
            key.clone(),
            EmbeddedDiagramSnapshot {
                key,
                id: r.id.clone(),
                page_id: r.page.clone(),
                status,
                title,
            },
        );
    }

    for r in overflow {
        let key = diagram_ref_key(r);
        digest_parts.push(format!("{key}\0too_many\0\0"));
        snapshots.insert(
            key.clone(),
            EmbeddedDiagramSnapshot {
                key,
                id: r.id.clone(),
                page_id: r.page.clone(),
                status: EmbeddedDiagramStatus::TooMany,
                title: None,
            },
        );
    }

    digest_parts.sort();
    let digest = sha256_hex(digest_parts.join("\n").as_bytes());
    Ok(ResolvedEmbeddedDiagrams {
        snapshots,
        svgs,
        digest,
    })
}

/// Computes the live embedded-diagram digest for a local document or slide artifact version.
pub fn resolve_local_artifact_embedded_diagrams(
    profile: &Path,
    artifact_id: &str,
    version: u64,
    active_account_id: Option<&str>,
) -> Result<Option<ResolvedEmbeddedDiagrams>, SharingFailure> {
    if !is_artifact_id(artifact_id) || version < 1 {
        return Ok(None);
    }
    check_profile_dir(profile).map_err(|_| SharingFailure::Unavailable)?;
    let state_dir = profile.join("state");
    let state_meta = match fs::symlink_metadata(&state_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(SharingFailure::Unavailable),
    };
    if is_symlink_or_reparse(&state_meta) || !state_meta.is_dir() {
        return Err(SharingFailure::Unavailable);
    }
    let db_path = state_dir.join("threads.db");
    match check_regular_file_or_missing(&db_path) {
        Ok(false) => return Ok(None),
        Ok(true) => {}
        Err(_) => return Err(SharingFailure::Unavailable),
    }
    let conn = crate::desktop::read_database(&db_path).map_err(|_| SharingFailure::Unavailable)?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(500));
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|_| SharingFailure::Unavailable)?;
    if ver != 20 {
        return Err(SharingFailure::Unavailable);
    }
    let row: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT project, owner_account_id FROM artifacts WHERE id = ?",
            params![artifact_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| SharingFailure::Unavailable)?;
    let Some((project, owner)) = row else {
        return Ok(None);
    };
    if !artifact_visible(owner.as_deref(), active_account_id) {
        return Ok(None);
    }
    let type_name: Option<String> = conn
        .query_row(
            "SELECT type FROM artifact_types WHERE artifact_id = ? AND n = ?",
            params![artifact_id, version as i64],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| SharingFailure::Unavailable)?;
    let Some(kind) = type_name.as_deref().and_then(ArtifactTypeName::parse) else {
        return Ok(None);
    };
    if !matches!(kind, ArtifactTypeName::Document | ArtifactTypeName::Slides) {
        return Ok(None);
    }
    let entry_path = kind.content_entry();
    let hash: Option<String> = conn
        .query_row(
            "SELECT hash FROM artifact_files WHERE artifact_id = ? AND n = ? AND path = ?",
            params![artifact_id, version as i64, entry_path],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| SharingFailure::Unavailable)?;
    let Some(hash) = hash else {
        return Ok(None);
    };
    let artifacts_dir = profile.join("artifacts");
    let artifacts_meta =
        fs::symlink_metadata(&artifacts_dir).map_err(|_| SharingFailure::Unavailable)?;
    if is_symlink_or_reparse(&artifacts_meta) || !artifacts_meta.is_dir() {
        return Err(SharingFailure::Unavailable);
    }
    let content_dir = artifacts_dir.join("content");
    let content_meta =
        fs::symlink_metadata(&content_dir).map_err(|_| SharingFailure::Unavailable)?;
    if is_symlink_or_reparse(&content_meta) || !content_meta.is_dir() {
        return Err(SharingFailure::Unavailable);
    }
    let canonical_content =
        fs::canonicalize(&content_dir).map_err(|_| SharingFailure::Unavailable)?;
    let Some(bytes) = read_content_file_checked(
        &content_dir,
        &canonical_content,
        &hash,
        MAX_ENTRY_FILE_BYTES,
    ) else {
        return Err(SharingFailure::Unavailable);
    };
    let text = String::from_utf8(bytes).map_err(|_| SharingFailure::Unavailable)?;
    resolve_local_embedded_diagrams(profile, &conn, &project, active_account_id, kind, &text)
        .map(Some)
}

// ---------------------------------------------------------------------------
// Pure-Rust self-contained static Diagram SVG renderer
// ---------------------------------------------------------------------------

struct Palette {
    ground: &'static str,
    text: &'static str,
    muted: &'static str,
    fill: &'static str,
    line: &'static str,
    edge: &'static str,
    lane: &'static str,
    lane_line: &'static str,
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
};

fn named_color(name: &str, dark: bool) -> Option<(&'static str, &'static str)> {
    match (name, dark) {
        ("gray", false) => Some(("#f1f2f4", "#a4a8b0")),
        ("blue", false) => Some(("#e8effb", "#7fa5e6")),
        ("green", false) => Some(("#e6f2eb", "#74b494")),
        ("amber", false) => Some(("#faf1dd", "#d3a94c")),
        ("red", false) => Some(("#f9e9e6", "#d98c80")),
        ("violet", false) => Some(("#f0ebfa", "#a78fdd")),
        ("gray", true) => Some(("#2b2c30", "#6c6f77")),
        ("blue", true) => Some(("#1d2a40", "#4f78bd")),
        ("green", true) => Some(("#1b3126", "#458a67")),
        ("amber", true) => Some(("#352b17", "#957431")),
        ("red", true) => Some(("#3a2320", "#a85d52")),
        ("violet", true) => Some(("#2b2440", "#7a62b5")),
        _ => None,
    }
}

const SVG_MARGIN: f64 = 32.0;
const SVG_FONT_SIZE: f64 = 13.0;
const SVG_LINE_HEIGHT: f64 = 18.0;
const SVG_LABEL_SIZE: f64 = 12.0;
const SVG_LANE_TITLE: f64 = 36.0;
const SVG_DATA_RIM: f64 = 9.0;
const SVG_FONTS: &str = "-apple-system, BlinkMacSystemFont, 'Segoe UI', system-ui, 'PingFang SC', 'Hiragino Sans', 'Microsoft YaHei', 'Noto Sans CJK SC', sans-serif";

#[derive(Clone)]
struct PlacedNode {
    id: String,
    shape: String,
    text: String,
    color: Option<String>,
    lane: Option<String>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn default_node_size(shape: &str, text: &str) -> (f64, f64) {
    let lines = text.lines().count().max(1);
    let max_chars = text.lines().map(|l| l.chars().count()).max().unwrap_or(1);
    let est_w = (max_chars as f64) * 8.2 + 32.0;
    let est_h = (lines as f64) * SVG_LINE_HEIGHT + 22.0;
    match shape {
        "decision" => (est_w.clamp(148.0, 260.0), est_h.max(84.0)),
        "start-end" => (est_w.clamp(124.0, 220.0), est_h.max(44.0)),
        "data" => (est_w.clamp(132.0, 220.0), est_h.max(68.0)),
        "text" => (est_w.clamp(48.0, 260.0), est_h.max(26.0)),
        "note" => (est_w.clamp(168.0, 240.0), est_h.max(60.0)),
        "lane" => (480.0, 140.0),
        _ => (est_w.clamp(148.0, 220.0), est_h.max(52.0)),
    }
}

fn xml_escape(text: &str) -> String {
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

fn fmt_n(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    let clean = if r == 0.0 { 0.0 } else { r };
    if clean.fract() == 0.0 {
        format!("{}", clean as i64)
    } else {
        format!("{clean}")
    }
}

fn svg_round_rect(x: f64, y: f64, w: f64, h: f64, radius: f64) -> String {
    let r = radius.min(w / 2.0).min(h / 2.0);
    format!(
        "M{} {}H{}A{} {} 0 0 1 {} {}V{}A{} {} 0 0 1 {} {}H{}A{} {} 0 0 1 {} {}V{}A{} {} 0 0 1 {} {}Z",
        fmt_n(x + r),
        fmt_n(y),
        fmt_n(x + w - r),
        fmt_n(r),
        fmt_n(r),
        fmt_n(x + w),
        fmt_n(y + r),
        fmt_n(y + h - r),
        fmt_n(r),
        fmt_n(r),
        fmt_n(x + w - r),
        fmt_n(y + h),
        fmt_n(x + r),
        fmt_n(r),
        fmt_n(r),
        fmt_n(x),
        fmt_n(y + h - r),
        fmt_n(y + r),
        fmt_n(r),
        fmt_n(r),
        fmt_n(x + r),
        fmt_n(y),
    )
}

fn node_outline(node: &PlacedNode) -> (String, String) {
    let (x, y, w, h) = (node.x, node.y, node.w, node.h);
    match node.shape.as_str() {
        "text" => (String::new(), String::new()),
        "start-end" => (svg_round_rect(x, y, w, h, h / 2.0), String::new()),
        "decision" => (
            format!(
                "M{} {}L{} {}L{} {}L{} {}Z",
                fmt_n(x + w / 2.0),
                fmt_n(y),
                fmt_n(x + w),
                fmt_n(y + h / 2.0),
                fmt_n(x + w / 2.0),
                fmt_n(y + h),
                fmt_n(x),
                fmt_n(y + h / 2.0),
            ),
            String::new(),
        ),
        "data" => {
            let rim = SVG_DATA_RIM.min(h / 4.0);
            let rx = fmt_n(w / 2.0);
            let ry = fmt_n(rim);
            let outline = format!(
                "M{} {}A{rx} {ry} 0 0 1 {} {}V{}A{rx} {ry} 0 0 1 {} {}Z",
                fmt_n(x),
                fmt_n(y + rim),
                fmt_n(x + w),
                fmt_n(y + rim),
                fmt_n(y + h - rim),
                fmt_n(x),
                fmt_n(y + h - rim),
            );
            let detail = format!(
                "M{} {}A{rx} {ry} 0 0 0 {} {}",
                fmt_n(x),
                fmt_n(y + rim),
                fmt_n(x + w),
                fmt_n(y + rim),
            );
            (outline, detail)
        }
        "note" => {
            let fold = 14.0_f64.min(w / 3.0).min(h / 3.0);
            let outline = format!(
                "M{} {}H{}L{} {}V{}H{}Z",
                fmt_n(x),
                fmt_n(y),
                fmt_n(x + w - fold),
                fmt_n(x + w),
                fmt_n(y + fold),
                fmt_n(y + h),
                fmt_n(x),
            );
            let detail = format!(
                "M{} {}V{}H{}",
                fmt_n(x + w - fold),
                fmt_n(y),
                fmt_n(y + fold),
                fmt_n(x + w),
            );
            (outline, detail)
        }
        _ => (svg_round_rect(x, y, w, h, 8.0), String::new()),
    }
}

fn arrow_head(tip: (f64, f64), from: (f64, f64)) -> String {
    let dx = tip.0 - from.0;
    let dy = tip.1 - from.1;
    let len = dx.hypot(dy).max(1.0);
    let ux = dx / len;
    let uy = dy / len;
    let bx = tip.0 - ux * 9.0;
    let by = tip.1 - uy * 9.0;
    format!(
        "M{} {}L{} {}L{} {}Z",
        fmt_n(tip.0),
        fmt_n(tip.1),
        fmt_n(bx - uy * 4.5),
        fmt_n(by + ux * 4.5),
        fmt_n(bx + uy * 4.5),
        fmt_n(by - ux * 4.5),
    )
}

fn side_point(node: &PlacedNode, side: &str) -> (f64, f64) {
    let cx = node.x + node.w / 2.0;
    let cy = node.y + node.h / 2.0;
    match side {
        "top" => (cx, node.y),
        "bottom" => (cx, node.y + node.h),
        "left" => (node.x, cy),
        _ => (node.x + node.w, cy),
    }
}

fn choose_sides(from: &PlacedNode, to: &PlacedNode) -> (&'static str, &'static str) {
    let dx = (to.x + to.w / 2.0) - (from.x + from.w / 2.0);
    let dy = (to.y + to.h / 2.0) - (from.y + from.h / 2.0);
    if dx.abs() >= dy.abs() {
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

/// Renders one validated `DiagramPage` JSON value as a self-contained static SVG string
/// with `(svg, width, height)`. Contains no scripts, stylesheets, external links, or images.
pub fn render_diagram_svg(page: &Value, dark: bool) -> (String, u32, u32) {
    let palette = if dark { &DARK_PALETTE } else { &LIGHT_PALETTE };
    let page_name = page
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Diagram");
    let direction = page
        .get("direction")
        .and_then(Value::as_str)
        .unwrap_or("right");

    let raw_nodes = page
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let raw_edges = page
        .get("edges")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Place nodes: keep explicit coordinates; place unplaced nodes in rank order.
    let mut nodes: Vec<PlacedNode> = Vec::with_capacity(raw_nodes.len());
    let mut unplaced_indices = Vec::new();
    for raw in raw_nodes {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let shape = obj
            .get("shape")
            .and_then(Value::as_str)
            .unwrap_or("step")
            .to_owned();
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let color = obj.get("color").and_then(Value::as_str).map(str::to_owned);
        let lane = obj.get("lane").and_then(Value::as_str).map(str::to_owned);
        let (dw, dh) = default_node_size(&shape, &text);
        let w = obj.get("w").and_then(Value::as_f64).unwrap_or(dw);
        let h = obj.get("h").and_then(Value::as_f64).unwrap_or(dh);
        let x = obj.get("x").and_then(Value::as_f64);
        let y = obj.get("y").and_then(Value::as_f64);
        let idx = nodes.len();
        if let (Some(px), Some(py)) = (x, y) {
            nodes.push(PlacedNode {
                id,
                shape,
                text,
                color,
                lane,
                x: px,
                y: py,
                w,
                h,
            });
        } else {
            nodes.push(PlacedNode {
                id,
                shape,
                text,
                color,
                lane,
                x: 0.0,
                y: 0.0,
                w,
                h,
            });
            unplaced_indices.push(idx);
        }
    }

    if !unplaced_indices.is_empty() {
        let mut cursor = 0.0_f64;
        for &idx in &unplaced_indices {
            if nodes[idx].shape == "lane" {
                continue;
            }
            let (w, h) = (nodes[idx].w, nodes[idx].h);
            match direction {
                "down" => {
                    nodes[idx].x = 0.0;
                    nodes[idx].y = cursor;
                    cursor += h + 56.0;
                }
                "up" => {
                    nodes[idx].x = 0.0;
                    nodes[idx].y = -cursor - h;
                    cursor += h + 56.0;
                }
                "left" => {
                    nodes[idx].x = -cursor - w;
                    nodes[idx].y = 0.0;
                    cursor += w + 56.0;
                }
                _ => {
                    nodes[idx].x = cursor;
                    nodes[idx].y = 0.0;
                    cursor += w + 56.0;
                }
            }
        }
        // Fit unplaced lanes around their member nodes.
        let mut lane_offset = 0.0_f64;
        for &idx in &unplaced_indices {
            if nodes[idx].shape != "lane" {
                continue;
            }
            let lane_id = nodes[idx].id.clone();
            let mut x0 = f64::INFINITY;
            let mut y0 = f64::INFINITY;
            let mut x1 = f64::NEG_INFINITY;
            let mut y1 = f64::NEG_INFINITY;
            for n in &nodes {
                if n.lane.as_deref() == Some(lane_id.as_str()) {
                    x0 = x0.min(n.x);
                    y0 = y0.min(n.y);
                    x1 = x1.max(n.x + n.w);
                    y1 = y1.max(n.y + n.h);
                }
            }
            if x0.is_finite() {
                nodes[idx].x = x0 - SVG_LANE_TITLE - 28.0;
                nodes[idx].y = y0 - 28.0;
                nodes[idx].w = (x1 - x0) + SVG_LANE_TITLE + 56.0;
                nodes[idx].h = (y1 - y0) + 56.0;
            } else {
                nodes[idx].x = 0.0;
                nodes[idx].y = lane_offset;
                lane_offset += nodes[idx].h + 24.0;
            }
        }
    }

    let by_id: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();

    // Compute overall bounds.
    let mut x0 = f64::INFINITY;
    let mut y0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut y1 = f64::NEG_INFINITY;
    for n in &nodes {
        x0 = x0.min(n.x);
        y0 = y0.min(n.y);
        x1 = x1.max(n.x + n.w);
        y1 = y1.max(n.y + n.h);
    }
    if !x0.is_finite() {
        x0 = 0.0;
        y0 = 0.0;
        x1 = 240.0;
        y1 = 120.0;
    }

    let vx = (x0 - SVG_MARGIN).floor() as i64;
    let vy = (y0 - SVG_MARGIN).floor() as i64;
    let vw = ((x1 - x0) + 2.0 * SVG_MARGIN).ceil().max(64.0) as u32;
    let vh = ((y1 - y0) + 2.0 * SVG_MARGIN).ceil().max(64.0) as u32;

    let mut out = String::with_capacity(2048);
    let _ = writeln!(
        &mut out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{vw}\" height=\"{vh}\" viewBox=\"{vx} {vy} {vw} {vh}\" font-family=\"{SVG_FONTS}\" font-size=\"{SVG_FONT_SIZE}\">"
    );
    let _ = writeln!(&mut out, "<title>{}</title>", xml_escape(page_name));
    let _ = writeln!(
        &mut out,
        "<rect x=\"{vx}\" y=\"{vy}\" width=\"{vw}\" height=\"{vh}\" fill=\"{}\"/>",
        palette.ground
    );

    // 1. Lanes
    for n in nodes.iter().filter(|n| n.shape == "lane") {
        let paint = n.color.as_deref().and_then(|c| named_color(c, dark));
        let stroke = paint.map(|p| p.1).unwrap_or(palette.lane_line);
        let strip_fill = paint.map(|p| p.0).unwrap_or(palette.lane);
        let _ = writeln!(
            &mut out,
            "<path d=\"{}\" fill=\"{}\" stroke=\"{stroke}\"/>",
            svg_round_rect(n.x, n.y, n.w, n.h, 10.0),
            palette.lane
        );
        let upright = matches!(direction, "right" | "left");
        let (sx, sy, sw, sh) = if upright {
            let sx = if direction == "right" {
                n.x
            } else {
                n.x + n.w - SVG_LANE_TITLE
            };
            (sx, n.y, SVG_LANE_TITLE, n.h)
        } else {
            let sy = if direction == "down" {
                n.y
            } else {
                n.y + n.h - SVG_LANE_TITLE
            };
            (n.x, sy, n.w, SVG_LANE_TITLE)
        };
        let _ = writeln!(
            &mut out,
            "<path d=\"{}\" fill=\"{strip_fill}\" stroke=\"{stroke}\"/>",
            svg_round_rect(sx, sy, sw, sh, 10.0),
        );
        let cx = sx + sw / 2.0;
        let cy = sy + sh / 2.0;
        let rot = if upright {
            format!(" transform=\"rotate(-90 {} {})\"", fmt_n(cx), fmt_n(cy))
        } else {
            String::new()
        };
        let _ = writeln!(
            &mut out,
            "<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" font-weight=\"600\" fill=\"{}\"{rot}>{}</text>",
            fmt_n(cx),
            fmt_n(cy + SVG_FONT_SIZE * 0.35),
            palette.text,
            xml_escape(&n.text),
        );
    }

    // 2. Edges
    let mut edge_labels: Vec<(f64, f64, String)> = Vec::new();
    for raw_edge in raw_edges {
        let Some(eobj) = raw_edge.as_object() else {
            continue;
        };
        let Some(from_id) = eobj.get("from").and_then(Value::as_str) else {
            continue;
        };
        let Some(to_id) = eobj.get("to").and_then(Value::as_str) else {
            continue;
        };
        let (Some(&fi), Some(&ti)) = (by_id.get(from_id), by_id.get(to_id)) else {
            continue;
        };
        let from_node = &nodes[fi];
        let to_node = &nodes[ti];
        let (default_out, default_in) = choose_sides(from_node, to_node);
        let out_side = eobj
            .get("fromSide")
            .and_then(Value::as_str)
            .unwrap_or(default_out);
        let in_side = eobj
            .get("toSide")
            .and_then(Value::as_str)
            .unwrap_or(default_in);
        let p0 = side_point(from_node, out_side);
        let p1 = side_point(to_node, in_side);
        let color = eobj
            .get("color")
            .and_then(Value::as_str)
            .and_then(|c| named_color(c, dark))
            .map(|p| p.1)
            .unwrap_or(palette.edge);
        let dash = if eobj.get("dashed") == Some(&Value::Bool(true)) {
            " stroke-dasharray=\"5 4\""
        } else {
            ""
        };
        let _ = writeln!(
            &mut out,
            "<path d=\"M{} {}L{} {}\" fill=\"none\" stroke=\"{color}\" stroke-width=\"1.5\"{dash}/>",
            fmt_n(p0.0),
            fmt_n(p0.1),
            fmt_n(p1.0),
            fmt_n(p1.1),
        );
        let arrow = eobj.get("arrow").and_then(Value::as_str).unwrap_or("end");
        let mut heads = String::new();
        if arrow != "none" {
            heads.push_str(&arrow_head(p1, p0));
        }
        if arrow == "both" {
            heads.push_str(&arrow_head(p0, p1));
        }
        if !heads.is_empty() {
            let _ = writeln!(&mut out, "<path d=\"{heads}\" fill=\"{color}\"/>");
        }
        if let Some(label) = eobj.get("text").and_then(Value::as_str)
            && !label.trim().is_empty()
        {
            edge_labels.push(((p0.0 + p1.0) / 2.0, (p0.1 + p1.1) / 2.0, label.to_owned()));
        }
    }

    // 3. Nodes
    for n in nodes.iter().filter(|n| n.shape != "lane") {
        let paint = n.color.as_deref().and_then(|c| named_color(c, dark));
        let line = paint.map(|p| p.1).unwrap_or(palette.line);
        let (outline, detail) = node_outline(n);
        if !outline.is_empty() {
            let fill = paint.map(|p| p.0).unwrap_or(palette.fill);
            let _ = writeln!(
                &mut out,
                "<path d=\"{outline}\" fill=\"{fill}\" stroke=\"{line}\" stroke-width=\"1.25\"/>"
            );
        }
        if !detail.is_empty() {
            let _ = writeln!(
                &mut out,
                "<path d=\"{detail}\" fill=\"none\" stroke=\"{line}\" stroke-width=\"1.25\"/>"
            );
        }
        let ink = if n.shape == "text" {
            paint.map(|p| p.1).unwrap_or(palette.muted)
        } else {
            palette.text
        };
        let start_align = n.shape == "note" || n.shape == "text";
        let anchor = if start_align { "start" } else { "middle" };
        let tx = if start_align {
            n.x + if n.shape == "note" { 12.0 } else { 0.0 }
        } else {
            n.x + n.w / 2.0
        };
        let lines: Vec<&str> = n.text.lines().collect();
        let mid = n.y
            + n.h / 2.0
            + if n.shape == "data" {
                SVG_DATA_RIM / 2.0
            } else {
                0.0
            };
        let first_y = mid - ((lines.len().saturating_sub(1) as f64) * SVG_LINE_HEIGHT) / 2.0
            + SVG_FONT_SIZE * 0.35;
        for (idx, line_text) in lines.iter().enumerate() {
            if line_text.is_empty() {
                continue;
            }
            let ty = first_y + (idx as f64) * SVG_LINE_HEIGHT;
            let _ = writeln!(
                &mut out,
                "<text x=\"{}\" y=\"{}\" text-anchor=\"{anchor}\" fill=\"{ink}\">{}</text>",
                fmt_n(tx),
                fmt_n(ty),
                xml_escape(line_text),
            );
        }
    }

    // 4. Edge labels
    for (mx, my, label) in edge_labels {
        let lw = ((label.chars().count() as f64) * 7.2 + 12.0).clamp(24.0, 180.0);
        let lh = 20.0;
        let _ = writeln!(
            &mut out,
            "<path d=\"{}\" fill=\"{}\"/>",
            svg_round_rect(mx - lw / 2.0, my - lh / 2.0, lw, lh, 5.0),
            palette.ground,
        );
        let _ = writeln!(
            &mut out,
            "<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" font-size=\"{SVG_LABEL_SIZE}\" fill=\"{}\">{}</text>",
            fmt_n(mx),
            fmt_n(my + SVG_LABEL_SIZE * 0.35),
            palette.muted,
            xml_escape(&label),
        );
    }

    out.push_str("</svg>\n");
    (out, vw, vh)
}

#[cfg(test)]
mod utf8_tests {
    use super::*;

    #[test]
    fn is_kettu_target_handles_multibyte_utf8() {
        assert!(!is_kettu_target("图片链接"));
        assert!(is_kettu_target("KETTU:diagram/1"));
    }
}
