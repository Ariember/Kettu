//! Bounded HTML decompression, charset decoding, head metadata parsing, and
//! strict plain-text link preview projection.
//!
//! Mirrors `src/agent-host/web-preview.ts` (`decompressBody`, `decodeHtmlBuffer`,
//! `parseWebMeta`, `decodeHtmlEntities`) and
//! `native/desktop/preview/live-linkpreview.ts` (`projectPlainTextPreview`).

use std::collections::HashMap;
use std::io::Read;
use std::sync::OnceLock;

use encoding_rs::Encoding;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};
use regex::{Captures, Regex};
use serde_json::{Map, Value, json};

use super::url_guard::is_unsafe_char;

pub const WEB_PREVIEW_MAX_HTML_BYTES: usize = 256 * 1024;
pub const WEB_PREVIEW_MAX_DECOMPRESSED_BYTES: usize = 512 * 1024;

const MAX_HEAD_SCAN_BYTES: usize = 65_536;
const MAX_CARD_LABEL_CHARS: usize = 60;
const MAX_CARD_TITLE_CHARS: usize = 200;
const MAX_CARD_BODY_CHARS: usize = 400;
const MAX_CARD_FOOTER_TEXT_CHARS: usize = 80;

pub const MAX_TITLE_CHARS: usize = 160;
pub const MAX_DESC_CHARS: usize = 280;
pub const MAX_SITE_CHARS: usize = 80;
pub const MAX_HOST_CHARS: usize = 120;
pub const MAX_KIND_CHARS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainTextLinkPreview {
    pub title: String,
    pub description: Option<String>,
    pub site_name: Option<String>,
    pub host: String,
    pub kind: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewReply {
    Ok(PlainTextLinkPreview),
    Unavailable,
}

impl PreviewReply {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    pub fn to_wire_json(&self) -> Value {
        match self {
            Self::Unavailable => json!({ "status": "unavailable" }),
            Self::Ok(preview) => {
                let mut obj = Map::new();
                obj.insert("title".to_owned(), Value::String(preview.title.clone()));
                if let Some(desc) = &preview.description {
                    obj.insert("description".to_owned(), Value::String(desc.clone()));
                }
                if let Some(site_name) = &preview.site_name {
                    obj.insert("siteName".to_owned(), Value::String(site_name.clone()));
                }
                obj.insert("host".to_owned(), Value::String(preview.host.clone()));
                if let Some(kind) = &preview.kind {
                    obj.insert("kind".to_owned(), Value::String(kind.clone()));
                }
                json!({
                    "status": "ok",
                    "preview": Value::Object(obj),
                })
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebPageMeta {
    pub title: String,
    pub description: Option<String>,
    pub site_name: Option<String>,
    pub og_type: Option<String>,
}

fn head_end_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)</head>").expect("valid head end regex"))
}

fn script_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<script\b.*?</script>").expect("valid script regex"))
}

fn style_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<style\b.*?</style>").expect("valid style regex"))
}

fn meta_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<meta\b[^>]*>").expect("valid meta tag regex"))
}

fn title_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<title\b[^>]*>(.*?)</title>").expect("valid title regex"))
}

fn attr_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"([a-zA-Z_:][a-zA-Z0-9_.:-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#)
            .expect("valid attr regex")
    })
}

fn charset_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)charset\s*=\s*["']?([a-zA-Z0-9._-]+)"#).expect("valid charset header re")
    })
}

fn charset_meta_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)<meta\b[^>]*charset\s*=\s*["']?([a-zA-Z0-9._-]+)"#)
            .expect("valid charset meta re")
    })
}

fn entity_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)&(#x[0-9a-f]+|#\d+|[a-z]+);").expect("valid html entity regex")
    })
}

fn html_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]*>").expect("valid html tag regex"))
}

fn unusable_title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:just a moment\.{0,3}|attention required!?|access denied|403 forbidden|404 not found|502 bad gateway|503 service unavailable|504 gateway time-?out|error \d{3}|robot check|verify you are human|please wait\.{0,3})$",
        )
        .expect("valid unusable title regex")
    })
}

pub fn is_html_content_type(content_type: &str) -> bool {
    let media = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media == "text/html" || media == "application/xhtml+xml"
}

fn read_bounded_stream(
    mut reader: impl Read,
    max_bytes: usize,
    truncated: bool,
) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Some(out),
            Ok(n) => {
                let remaining = max_bytes.saturating_sub(out.len());
                if n > remaining {
                    out.extend_from_slice(&buf[..remaining]);
                    return Some(out);
                }
                out.extend_from_slice(&buf[..n]);
                if out.len() >= max_bytes {
                    return Some(out);
                }
            }
            Err(_) => {
                // Truncated HTTP responses can end mid-gzip/deflate stream; keep any
                // validly decompressed prefix so `<head>` metadata is still recoverable.
                if truncated && !out.is_empty() {
                    return Some(out);
                }
                return None;
            }
        }
    }
}

fn decompress_slice(slice: &[u8], kind: &str, truncated: bool) -> Option<Vec<u8>> {
    match kind {
        "gzip" | "x-gzip" => read_bounded_stream(
            GzDecoder::new(slice),
            WEB_PREVIEW_MAX_DECOMPRESSED_BYTES,
            truncated,
        ),
        "deflate" => read_bounded_stream(
            ZlibDecoder::new(slice),
            WEB_PREVIEW_MAX_DECOMPRESSED_BYTES,
            truncated,
        )
        .or_else(|| {
            read_bounded_stream(
                DeflateDecoder::new(slice),
                WEB_PREVIEW_MAX_DECOMPRESSED_BYTES,
                truncated,
            )
        }),
        _ => None,
    }
}

/// Decompresses `identity`, `gzip`/`x-gzip`, or `deflate` response bodies with a
/// strict `WEB_PREVIEW_MAX_DECOMPRESSED_BYTES` cap to block decompression bombs.
pub fn decompress_body(body: &[u8], encoding: Option<&str>, truncated: bool) -> Option<Vec<u8>> {
    let kind = encoding
        .and_then(|raw| raw.split(',').next())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if kind.is_empty() || kind == "identity" {
        let len = body.len().min(WEB_PREVIEW_MAX_DECOMPRESSED_BYTES);
        return Some(body[..len].to_vec());
    }
    if let Some(decoded) = decompress_slice(body, &kind, truncated)
        && !decoded.is_empty()
    {
        return Some(decoded);
    }
    if body.len() > 64 * 1024
        && let Some(decoded) = decompress_slice(&body[..64 * 1024], &kind, true)
        && !decoded.is_empty()
    {
        return Some(decoded);
    }
    if body.len() > 16 * 1024
        && let Some(decoded) = decompress_slice(&body[..16 * 1024], &kind, true)
        && !decoded.is_empty()
    {
        return Some(decoded);
    }
    None
}

pub fn decode_html_buffer(body: &[u8], content_type: Option<&str>) -> String {
    let header_charset = content_type.and_then(|ct| {
        charset_header_re()
            .captures(ct)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().trim().to_ascii_lowercase())
    });
    let meta_charset = if header_charset.is_none() {
        let head_len = body.len().min(4096);
        let latin_head: String = body[..head_len].iter().map(|&b| b as char).collect();
        charset_meta_re()
            .captures(&latin_head)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().trim().to_ascii_lowercase())
    } else {
        None
    };

    let charset = header_charset
        .or(meta_charset)
        .unwrap_or_else(|| "utf-8".to_owned());
    if charset == "utf-8" || charset == "utf8" {
        return String::from_utf8_lossy(body).into_owned();
    }
    if let Some(enc) = Encoding::for_label(charset.as_bytes()) {
        let (decoded, _, _) = enc.decode(body);
        decoded.into_owned()
    } else {
        String::from_utf8_lossy(body).into_owned()
    }
}

fn named_entity(lower: &str) -> Option<&'static str> {
    match lower {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" => Some("'"),
        "nbsp" => Some(" "),
        "ndash" => Some("\u{2013}"),
        "mdash" => Some("\u{2014}"),
        "middot" => Some("\u{00B7}"),
        "bull" => Some("\u{2022}"),
        "hellip" => Some("\u{2026}"),
        "copy" => Some("\u{00A9}"),
        "reg" => Some("\u{00AE}"),
        "trade" => Some("\u{2122}"),
        "lsquo" => Some("\u{2018}"),
        "rsquo" => Some("\u{2019}"),
        "ldquo" => Some("\u{201C}"),
        "rdquo" => Some("\u{201D}"),
        _ => None,
    }
}

pub fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    entity_re()
        .replace_all(input, |caps: &Captures<'_>| {
            let full = caps.get(0).map_or("", |m| m.as_str());
            let entity = caps.get(1).map_or("", |m| m.as_str());
            let lower = entity.to_ascii_lowercase();
            if let Some(hex) = lower.strip_prefix("#x") {
                if let Ok(code) = u32::from_str_radix(hex, 16)
                    && code > 0
                    && code <= 0x10_ffff
                    && let Some(ch) = char::from_u32(code)
                {
                    return ch.to_string();
                }
                return full.to_owned();
            }
            if let Some(dec) = lower.strip_prefix('#') {
                if let Ok(code) = dec.parse::<u32>()
                    && code > 0
                    && code <= 0x10_ffff
                    && let Some(ch) = char::from_u32(code)
                {
                    return ch.to_string();
                }
                return full.to_owned();
            }
            named_entity(&lower).unwrap_or(full).to_owned()
        })
        .into_owned()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn floor_char_boundary(text: &str, max_bytes: usize) -> usize {
    if max_bytes >= text.len() {
        return text.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn clean_meta_text(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let raw = raw?;
    if raw.is_empty() {
        return None;
    }
    let decoded = decode_html_entities(raw);
    let collapsed = collapse_whitespace(&decoded);
    if collapsed.is_empty() {
        return None;
    }
    Some(truncate_chars(&collapsed, max_chars))
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn parse_attributes(tag: &str) -> HashMap<String, String> {
    let mut attrs = HashMap::new();
    for caps in attr_re().captures_iter(tag) {
        let Some(key_m) = caps.get(1) else {
            continue;
        };
        let key = key_m.as_str().to_ascii_lowercase();
        let val = caps
            .get(2)
            .or_else(|| caps.get(3))
            .or_else(|| caps.get(4))
            .map_or("", |m| m.as_str());
        attrs.entry(key).or_insert_with(|| val.to_owned());
    }
    attrs
}

/// Extracts Open Graph, Twitter Card, and standard HTML metadata from `<head>`
/// (or the first 64 KiB of the document). Discards scripts, styles, and media.
pub fn parse_web_meta(html: &str) -> Option<WebPageMeta> {
    let bounded = &html[..floor_char_boundary(html, MAX_HEAD_SCAN_BYTES * 2)];
    let no_script = script_block_re().replace_all(bounded, "");
    let cleaned = style_block_re().replace_all(&no_script, "");
    let slice = match head_end_re().find(&cleaned) {
        Some(m) => &cleaned[..m.end()],
        None => &cleaned[..floor_char_boundary(&cleaned, MAX_HEAD_SCAN_BYTES)],
    };

    let mut meta: HashMap<String, String> = HashMap::new();
    for m in meta_tag_re().find_iter(&slice) {
        let attrs = parse_attributes(m.as_str());
        let key = attrs
            .get("property")
            .or_else(|| attrs.get("name"))
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let content = attrs.get("content").map(|s| s.trim()).unwrap_or("");
        if !key.is_empty() && !content.is_empty() {
            meta.entry(key).or_insert_with(|| content.to_owned());
        }
    }

    let title_tag = title_tag_re()
        .captures(&slice)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str());
    let raw_title = meta
        .get("og:title")
        .or_else(|| meta.get("twitter:title"))
        .map(String::as_str)
        .or(title_tag);
    let title = clean_meta_text(raw_title, MAX_CARD_TITLE_CHARS)?;
    if unusable_title_re().is_match(&title) {
        return None;
    }

    let raw_desc = meta
        .get("og:description")
        .or_else(|| meta.get("twitter:description"))
        .or_else(|| meta.get("description"))
        .map(String::as_str);
    let description = clean_meta_text(raw_desc, MAX_CARD_BODY_CHARS).filter(|d| d != &title);

    let raw_site = meta
        .get("og:site_name")
        .or_else(|| meta.get("application-name"))
        .map(String::as_str);
    let site_name = clean_meta_text(raw_site, MAX_CARD_FOOTER_TEXT_CHARS);

    let og_type = clean_meta_text(meta.get("og:type").map(String::as_str), 40)
        .map(|s| s.to_ascii_lowercase());

    Some(WebPageMeta {
        title,
        description,
        site_name,
        og_type,
    })
}

pub fn short_type_label(og_type: Option<&str>) -> Option<&'static str> {
    let kind = og_type?;
    if kind == "article" || kind.starts_with("article:") {
        return Some("Article");
    }
    if kind == "video" || kind.starts_with("video.") {
        return Some("Video");
    }
    if kind == "music" || kind.starts_with("music.") {
        return Some("Audio");
    }
    if kind == "book" {
        return Some("Book");
    }
    if kind == "profile" {
        return Some("Profile");
    }
    None
}

pub fn sanitize_plain_text(raw: &str, max_chars: usize) -> Option<String> {
    let no_tags = html_tag_re().replace_all(raw, " ");
    let mut cleaned = String::with_capacity(no_tags.len());
    for ch in no_tags.chars() {
        cleaned.push(if is_unsafe_char(ch) { ' ' } else { ch });
    }
    let collapsed = collapse_whitespace(&cleaned);
    if collapsed.is_empty() {
        return None;
    }
    Some(truncate_chars(&collapsed, max_chars))
}

fn valid_kind(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_KIND_CHARS {
        return false;
    }
    bytes[0].is_ascii_alphabetic()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b' ' || b == b'-')
}

/// Projects parsed page metadata into strictly whitelisted plain-text fields,
/// matching the combined pipeline of `web-preview.ts` and `live-linkpreview.ts`.
pub fn project_meta_to_preview(meta: &WebPageMeta, display_host: &str) -> PreviewReply {
    let Some(title) = sanitize_plain_text(&meta.title, MAX_TITLE_CHARS) else {
        return PreviewReply::Unavailable;
    };
    let description = meta
        .description
        .as_deref()
        .and_then(|d| sanitize_plain_text(d, MAX_DESC_CHARS))
        .filter(|d| d != &title);

    let card_host = truncate_chars(display_host, MAX_CARD_LABEL_CHARS);
    let site_source = meta.site_name.as_deref().unwrap_or(&card_host);
    let site_name = sanitize_plain_text(site_source, MAX_SITE_CHARS);
    let host = sanitize_plain_text(&card_host, MAX_HOST_CHARS)
        .or_else(|| sanitize_plain_text(display_host, MAX_HOST_CHARS))
        .unwrap_or_else(|| truncate_chars(display_host, MAX_HOST_CHARS));
    if host.is_empty() {
        return PreviewReply::Unavailable;
    }
    let kind = short_type_label(meta.og_type.as_deref())
        .and_then(|k| sanitize_plain_text(k, MAX_KIND_CHARS))
        .filter(|k| valid_kind(k));

    PreviewReply::Ok(PlainTextLinkPreview {
        title,
        description,
        site_name,
        host,
        kind,
    })
}

/// Projects a raw `links.preview` card JSON object into strictly whitelisted
/// plain-text fields, discarding media, icons, badges, fields, and HTML.
pub fn project_card_value_to_preview(result: &Value, fallback_host: &str) -> PreviewReply {
    if result.get("ok") != Some(&Value::Bool(true)) {
        return PreviewReply::Unavailable;
    }
    let Some(card) = result.get("card").and_then(Value::as_object) else {
        return PreviewReply::Unavailable;
    };
    let Some(title) = card
        .get("title")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_plain_text(s, MAX_TITLE_CHARS))
    else {
        return PreviewReply::Unavailable;
    };
    let description = card
        .get("body")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_plain_text(s, MAX_DESC_CHARS))
        .filter(|d| d != &title);
    let site_name = card
        .get("footer")
        .and_then(Value::as_object)
        .and_then(|f| f.get("text"))
        .and_then(Value::as_str)
        .and_then(|s| sanitize_plain_text(s, MAX_SITE_CHARS));
    let host = card
        .get("label")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_plain_text(s, MAX_HOST_CHARS))
        .or_else(|| sanitize_plain_text(fallback_host, MAX_HOST_CHARS))
        .unwrap_or_else(|| truncate_chars(fallback_host, MAX_HOST_CHARS));
    let kind = card
        .get("end")
        .and_then(Value::as_str)
        .and_then(|s| sanitize_plain_text(s, MAX_KIND_CHARS))
        .filter(|k| valid_kind(k));

    PreviewReply::Ok(PlainTextLinkPreview {
        title,
        description,
        site_name,
        host,
        kind,
    })
}
