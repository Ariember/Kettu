use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

pub(crate) const NEEDS_HOST: &str = "needs_host";

pub(crate) const THREAD_DB_SCHEMA_VERSION: i64 = 20;
pub(crate) const MAX_SAFE_INT: i64 = 9_007_199_254_740_991; // 2^53 - 1
pub(crate) const MAX_ACCOUNT_VERSION: i64 = 1;

pub(crate) const ARTIFACT_ENTRY: &str = "index.html";
pub(crate) const ARTIFACT_RESERVED: &str = "_kettu";
pub(crate) const DOCUMENT_ENTRY: &str = "document.md";
pub(crate) const SLIDES_ENTRY: &str = "slides.json";
pub(crate) const SHEET_ENTRY: &str = "workbook.json";
pub(crate) const DIAGRAM_ENTRY: &str = "diagram.json";
pub(crate) const CANVAS_FILE: &str = "canvas.json";
pub(crate) const IMAGES_FOLDER: &str = "images/";
pub(crate) const LOCAL_DEVICE: &str = "local";
pub(crate) const OWNER: &str = "owner";
pub(crate) const NO_SESSION: &str = "";

pub(crate) const ARTIFACT_TITLE_CHARS: usize = 120;
pub(crate) const COMMENT_CHARS: usize = 4_000;
pub(crate) const SNIPPET_CHARS: usize = 120;
pub(crate) const THREADS_PER_ARTIFACT: i64 = 1_000;
pub(crate) const COMMENTS_PER_THREAD: usize = 200;
pub(crate) const EDIT_TEXT_CHARS: usize = 10_000;
pub(crate) const PARAMS_MAX: usize = 24;

pub(crate) const MAX_ARTIFACTS: usize = 1_000;
pub(crate) const MAX_VERSIONS: usize = 200;
pub(crate) const MAX_FILES: usize = 64;
pub(crate) const MAX_THREADS: usize = 200;
pub(crate) const MAX_COMMENTS_PER_THREAD: usize = 50;
pub(crate) const MAX_DOCUMENT_BYTES: usize = 256 * 1024;
pub(crate) const MAX_STRUCTURED_BYTES: usize = 512 * 1024;
pub(crate) const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_READ_FILE_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_INLINE_FILE_BYTES: usize = 5 * 1024 * 1024;
pub(crate) const MAX_DISK_FILE_BYTES: usize = 20 * 1024 * 1024;
pub(crate) const MAX_VERSION_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const VERSION_FILES: usize = 256;
pub(crate) const MAX_EXPORT_BYTES: usize = 6 * 1024 * 1024;
pub(crate) const MAX_EXPORT_BUNDLE_BYTES: usize = 24 * 1024 * 1024;
pub(crate) const MAX_EXPORT_BUNDLE_FILES: usize = 128;
pub(crate) const MAX_HTML_INSPECT_CHARS: usize = 512 * 1024;
pub(crate) const MAX_PREVIEW_CHARS: usize = 64_000;
pub(crate) const MAX_DOC_ANCHORS: usize = 80;
pub(crate) const MAX_DOC_IMAGES: usize = 24;
pub(crate) const MAX_SLIDES: usize = 100;
pub(crate) const MAX_SLIDE_IMAGES: usize = 8;
pub(crate) const MAX_SLIDE_BULLETS: usize = 20;
pub(crate) const MAX_SLIDE_STATS: usize = 8;
pub(crate) const MAX_SLIDE_TABLE_ROWS: usize = 20;
pub(crate) const MAX_SLIDE_TABLE_COLS: usize = 8;
pub(crate) const MAX_SHEETS: usize = 16;
pub(crate) const MAX_SHEET_ROWS: usize = 60;
pub(crate) const MAX_SHEET_COLS: usize = 16;
pub(crate) const MAX_CELL_CHARS: usize = 200;
pub(crate) const MAX_PROJECT_CHARS: usize = 32_768;
pub(crate) const MAX_VERSION: i64 = 1_000_000;
pub(crate) const MAX_OFFSET: i64 = 64 * 1024 * 1024;
pub(crate) const MAX_PAGE_NAME_CHARS: usize = 200;
pub(crate) const MAX_SENT_THREADS: usize = 50;
pub(crate) const MAX_HIDDEN_IDS: usize = 1_000;
pub(crate) const MAX_CONSENTS: usize = 500;
pub(crate) const MAX_ID_CHARS: usize = 128;
pub(crate) const MAX_WRITE_TEXT_CHARS: usize = 512 * 1024;
pub(crate) const MAX_CANVASES: usize = 20;
pub(crate) const MAX_CANVAS_PAGES: usize = 64;
pub(crate) const MAX_CANVAS_NOTES: usize = 120;
pub(crate) const MAX_WEB_HTML_SCAN_CHARS: usize = 256 * 1024;
pub(crate) const MAX_WEB_HEADINGS: usize = 8;
pub(crate) const MAX_CHANGE_ITEMS: usize = 12;
pub(crate) const MAX_HTML_ELEMENTS: usize = 160;
pub(crate) const MAX_HTML_TEXT_BLOCKS: usize = 80;
pub(crate) const MAX_HTML_HEADINGS: usize = 16;
pub(crate) const POSITIONS_PER_DEVICE: usize = 500;
pub(crate) const POSITION_DEVICES: usize = 50;
pub(crate) const MAX_SAFE_NAME_BYTES: usize = 180;
pub(crate) const CAPTURE_MIN_DIM: i64 = 120;
pub(crate) const CAPTURE_MAX_WIDTH: i64 = 1_600;
pub(crate) const CAPTURE_MAX_HEIGHT: i64 = 2_400;

pub(crate) const RUNTIME_VERSION: i64 = 1;
pub(crate) const CANVAS_LIMITS_OPS: usize = 2_000;

pub(crate) const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif"];
pub(crate) const OFFICE_FORMATS: &[&str] = &["docx", "pptx", "xlsx", "csv"];
pub(crate) const ARTIFACT_TYPES: &[&str] = &["document", "slides", "sheet", "diagram"];
pub(crate) const NOTE_KINDS: &[&str] =
    &["text", "sticky", "pen", "rect", "ellipse", "line", "arrow"];
pub(crate) const NOTE_COLORS: &[&str] =
    &["ink", "red", "orange", "yellow", "green", "blue", "violet"];
pub(crate) const EDITABLE_PROPERTIES: &[&str] = &[
    "color",
    "background-color",
    "font-size",
    "font-weight",
    "text-align",
    "padding",
    "border-radius",
];
pub(crate) const TEXT_ALIGNS: &[&str] = &["left", "center", "right", "justify"];

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

pub(crate) fn is_crockford_ulid(s: &str) -> bool {
    s.len() == 26
        && s.bytes().all(|b| {
            matches!(
                b,
                b'0'..=b'9' | b'A'..=b'H' | b'J'..=b'K' | b'M'..=b'N' | b'P'..=b'T' | b'V'..=b'Z'
            )
        })
}

pub(crate) fn is_artifact_id(s: &str) -> bool {
    s.strip_prefix("art_").is_some_and(is_crockford_ulid)
}

pub(crate) fn is_thread_id(s: &str) -> bool {
    s.strip_prefix("thr_").is_some_and(is_crockford_ulid)
}

pub(crate) fn is_valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn is_element_tag(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(crate) fn is_canvas_page_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

pub(crate) fn is_diagram_id(s: &str) -> bool {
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

pub(crate) fn is_param_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(crate) fn is_artifact_type_name(s: &str) -> bool {
    ARTIFACT_TYPES.contains(&s)
}

pub(crate) fn is_consent_capability(s: &str) -> bool {
    s == "files" || s == "sample"
}

pub(crate) fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub(crate) fn longer_codepoints(s: &str, max: usize) -> bool {
    s.chars().nth(max).is_some()
}

pub(crate) fn has_control_chars(s: &str) -> bool {
    s.chars().any(char::is_control)
}

pub(crate) fn has_disallowed_multiline_chars(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() && c != '\t' && c != '\n' && c != '\r')
}

/// Truncate by UTF-16 code units, matching JavaScript `String.prototype.slice(0, maxChars)`.
pub(crate) fn slice_utf16(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (idx, ch) in s.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            return &s[..idx];
        }
        units += len;
    }
    s
}

pub(crate) fn sanitize_line(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_chars));
    let mut in_ctrl = false;
    for ch in s.chars() {
        if ch.is_control() {
            if !in_ctrl {
                out.push(' ');
                in_ctrl = true;
            }
        } else {
            in_ctrl = false;
            out.push(ch);
        }
    }
    let trimmed = out.trim();
    if utf16_len(trimmed) <= max_chars {
        trimmed.to_owned()
    } else {
        slice_utf16(trimmed, max_chars).trim_end().to_owned()
    }
}

pub(crate) fn sanitize_multiline(s: &str, max_chars: usize) -> (String, bool) {
    let mut cleaned = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            cleaned.push('\n');
        } else if ch.is_control() && ch != '\t' && ch != '\n' {
            continue;
        } else {
            cleaned.push(ch);
        }
    }
    if utf16_len(&cleaned) <= max_chars {
        (cleaned, false)
    } else {
        (slice_utf16(&cleaned, max_chars).to_owned(), true)
    }
}

pub(crate) fn snippet(s: &str, max_codepoints: usize) -> String {
    let mut out = String::new();
    let mut in_space = false;
    for ch in s.chars() {
        if ch <= '\x1f' || ch == '\x7f' || ch.is_whitespace() {
            if !in_space && !out.is_empty() {
                out.push(' ');
                in_space = true;
            }
        } else {
            in_space = false;
            out.push(ch);
        }
    }
    let trimmed = out.trim();
    trimmed.chars().take(max_codepoints).collect()
}

pub(crate) fn folder_basename(project_path: &str) -> String {
    let trimmed = project_path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return project_path.to_owned();
    }
    match trimmed.rfind(['/', '\\']) {
        Some(sep) => {
            let tail = &trimmed[sep + 1..];
            if tail.is_empty() {
                trimmed.to_owned()
            } else {
                tail.to_owned()
            }
        }
        None => trimmed.to_owned(),
    }
}

pub(crate) fn is_image_path(path: &str) -> bool {
    if !path.starts_with(IMAGES_FOLDER) || path.len() == IMAGES_FOLDER.len() {
        return false;
    }
    let Some(dot) = path.rfind('.') else {
        return false;
    };
    let ext = path[dot + 1..].to_ascii_lowercase();
    IMAGE_EXTENSIONS.contains(&ext.as_str())
}

pub(crate) fn artifact_file_type(path: &str) -> &'static str {
    let name = match path.rfind('/') {
        Some(idx) => &path[idx + 1..],
        None => path,
    };
    let ext = match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_ascii_lowercase(),
        _ => String::new(),
    };
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "tsv" => "text/tab-separated-values; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        _ => "application/octet-stream",
    }
}

pub(crate) fn is_html_path(path: &str) -> bool {
    artifact_file_type(path).starts_with("text/html")
}

pub(crate) fn artifact_path_problem(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("empty");
    }
    if utf16_len(path) > 512 {
        return Some("too_long");
    }
    if path.starts_with('/') {
        return Some("leading_slash");
    }
    for ch in path.chars() {
        let c = ch as u32;
        if c < 0x20 || c == 0x7f || matches!(ch, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            return Some("refused_char");
        }
    }
    for seg in path.split('/') {
        if seg.is_empty() {
            return Some("empty_segment");
        }
        if seg == "." || seg == ".." {
            return Some("dot_segment");
        }
        if utf16_len(seg) > 255 {
            return Some("segment_too_long");
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Some("trailing_dot_or_space");
        }
    }
    if path.starts_with(ARTIFACT_RESERVED) {
        return Some("reserved_prefix");
    }
    None
}

pub(crate) fn new_artifact_path_problem(path: &str) -> Option<&'static str> {
    if let Some(prob) = artifact_path_problem(path) {
        return Some(prob);
    }
    for seg in path.split('/') {
        if seg.len() > 255 {
            return Some("segment_too_long_bytes");
        }
        if is_windows_reserved_name(seg) {
            return Some("windows_reserved");
        }
    }
    None
}

pub(crate) fn has_case_clash(paths: &[String]) -> bool {
    let mut seen: HashMap<String, &str> = HashMap::with_capacity(paths.len());
    for p in paths {
        let key: String = p.nfc().collect::<String>().to_lowercase();
        if let Some(&prev) = seen.get(&key)
            && prev != p.as_str()
        {
            return true;
        }
        seen.insert(key, p.as_str());
    }
    false
}

pub(crate) fn project_file_problem(value: &str, extensions: &[&str]) -> Option<&'static str> {
    let units = utf16_len(value);
    if units == 0 || units > 1024 {
        return Some("length");
    }
    if value.contains('\0') {
        return Some("nul");
    }
    let bytes = value.as_bytes();
    if value.starts_with('/')
        || value.starts_with('\\')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return Some("absolute");
    }
    let segments: Vec<&str> = value
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if segments.is_empty() {
        return Some("empty");
    }
    if segments.contains(&"..") {
        return Some("traversal");
    }
    if segments.contains(&".git") {
        return Some("git");
    }
    let name = segments[segments.len() - 1];
    let Some(dot) = name.rfind('.') else {
        return Some("ext");
    };
    if dot == 0 {
        return Some("ext");
    }
    let ext = name[dot + 1..].to_ascii_lowercase();
    if !extensions.contains(&ext.as_str()) {
        return Some("ext");
    }
    None
}

pub(crate) fn office_file_problem(value: &str) -> Option<&'static str> {
    project_file_problem(value, OFFICE_FORMATS)
}

pub(crate) fn normalize_project_file(value: &str) -> String {
    value
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect::<Vec<_>>()
        .join("/")
}

pub(crate) fn is_windows_reserved_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or("");
    let stem = stem.trim_end_matches(' ');
    if matches!(
        stem,
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$" | "clock$"
    ) {
        return true;
    }
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    if prefix == "com" || prefix == "lpt" {
        let rest: String = chars.collect();
        if rest.chars().count() == 1
            && let Some(c) = rest.chars().next()
        {
            return matches!(c, '1'..='9' | '\u{00b9}' | '\u{00b2}' | '\u{00b3}');
        }
    }
    false
}

fn is_invisible_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061c}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

fn truncate_graphemes_by_bytes(value: &str, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for g in value.graphemes(true) {
        if used + g.len() > max_bytes {
            break;
        }
        out.push_str(g);
        used += g.len();
    }
    out
}

fn split_preserved_extension(value: &str, max_bytes: usize) -> Option<(&str, &str)> {
    let lower = value.to_ascii_lowercase();
    for suffix in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"] {
        if lower.ends_with(suffix) && value.len() > suffix.len() {
            let cut = value.len() - suffix.len();
            let ext = &value[cut..];
            if ext.len() < max_bytes {
                return Some((&value[..cut], ext));
            }
        }
    }
    let last_dot = value.rfind('.')?;
    if last_dot == 0 {
        return None;
    }
    let ext = &value[last_dot..];
    let rest = &ext[1..];
    if rest.is_empty() || rest.len() > 16 {
        return None;
    }
    let mut bytes = rest.bytes();
    if !bytes.next()?.is_ascii_alphanumeric() {
        return None;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        return None;
    }
    if ext.len() >= max_bytes {
        return None;
    }
    Some((&value[..last_dot], ext))
}

fn sanitize_name(value: &str, max_bytes: usize) -> String {
    let mut cleaned = String::with_capacity(value.len());
    for ch in value.chars() {
        if is_invisible_format_char(ch) {
            continue;
        }
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            cleaned.push('-');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim_matches(['.', ' ']);
    if trimmed.is_empty() {
        return String::new();
    }
    let candidate = if trimmed.len() <= max_bytes {
        trimmed.to_owned()
    } else if let Some((stem, ext)) = split_preserved_extension(trimmed, max_bytes) {
        let budget = max_bytes - ext.len();
        let kept = truncate_graphemes_by_bytes(stem, budget);
        let kept = kept.trim_end_matches(['.', ' ']);
        if kept.is_empty() {
            String::new()
        } else {
            format!("{kept}{ext}")
        }
    } else {
        truncate_graphemes_by_bytes(trimmed, max_bytes)
            .trim_end_matches(['.', ' '])
            .to_owned()
    };
    if candidate.is_empty() || is_windows_reserved_name(&candidate) {
        String::new()
    } else {
        candidate
    }
}

pub(crate) fn safe_name(title: &str, fallback: &str) -> String {
    let a = sanitize_name(title, MAX_SAFE_NAME_BYTES);
    if !a.is_empty() {
        return a;
    }
    let b = sanitize_name(fallback, MAX_SAFE_NAME_BYTES);
    if !b.is_empty() {
        return b;
    }
    "file".to_owned()
}

pub(crate) fn document_file_name(title: &str) -> String {
    format!("{}.md", safe_name(title, "document"))
}

pub(crate) fn safe_agent_id(value: Option<&str>) -> Option<String> {
    let id = value?;
    if !is_agent_id(id) || harness_of(id) == "fake-agent" {
        return None;
    }
    Some(id.to_owned())
}

pub(crate) fn new_ulid(now_ms: i64) -> Result<String, &'static str> {
    if now_ms < 0 || now_ms >= (1i64 << 48) {
        return Err("request_failed");
    }
    let mut random = [0u8; 10];
    getrandom::fill(&mut random).map_err(|_| "request_failed")?;
    let mut out = [0u8; 26];
    let mut t = now_ms as u64;
    for i in (0..10).rev() {
        out[i] = CROCKFORD[(t % 32) as usize];
        t /= 32;
    }
    let mut bits = 0u128;
    for &b in &random {
        bits = (bits << 8) | u128::from(b);
    }
    for i in (10..26).rev() {
        out[i] = CROCKFORD[(bits & 31) as usize];
        bits >>= 5;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

pub(crate) fn new_artifact_id(now_ms: i64) -> Result<String, &'static str> {
    Ok(format!("art_{}", new_ulid(now_ms)?))
}

pub(crate) fn new_thread_id(now_ms: i64) -> Result<String, &'static str> {
    Ok(format!("thr_{}", new_ulid(now_ms)?))
}

pub(crate) fn classify_kind(type_name: Option<&str>, pages: i64, canvas: bool) -> &'static str {
    match type_name {
        Some("document") => "document",
        Some("slides") => "slides",
        Some("sheet") => "sheet",
        Some("diagram") => "diagram",
        _ => {
            if canvas || pages >= 2 {
                "canvas"
            } else {
                "web"
            }
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ArtifactRecord {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) head: i64,
    pub(crate) session_id: String,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) deleted_at: Option<i64>,
    pub(crate) seen: Option<i64>,
    pub(crate) owner_account_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ArtifactListingRow {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) project: String,
    pub(crate) shown_under: String,
    pub(crate) head: i64,
    pub(crate) pages: i64,
    pub(crate) canvas: bool,
    pub(crate) files: i64,
    pub(crate) size: i64,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) deleted_at: Option<i64>,
    pub(crate) seen: Option<i64>,
    pub(crate) type_name: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct VersionRecord {
    pub(crate) version: i64,
    pub(crate) size: i64,
    pub(crate) pages: i64,
    pub(crate) author: Option<String>,
    pub(crate) note: Option<String>,
    pub(crate) created_at: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct StoredFile {
    pub(crate) path: String,
    pub(crate) hash: String,
    pub(crate) size: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct ArtifactTypeInfo {
    pub(crate) name: String,
    pub(crate) format: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct FoundVersion {
    pub(crate) artifact: ArtifactRecord,
    pub(crate) version: VersionRecord,
    pub(crate) files: Vec<StoredFile>,
    pub(crate) type_info: Option<ArtifactTypeInfo>,
}

#[derive(Debug, Clone)]
pub(crate) struct CommentPageRef {
    pub(crate) number: i64,
    pub(crate) name: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct CommentAnchor {
    pub(crate) version: i64,
    pub(crate) path: String,
    pub(crate) page: Option<CommentPageRef>,
    pub(crate) offset: Option<i64>,
    pub(crate) tag: Option<String>,
    pub(crate) text: String,
    pub(crate) missing: bool,
    pub(crate) has_nodes: bool,
    pub(crate) raw_extra: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone)]
pub(crate) struct ArtifactCommentRow {
    pub(crate) n: i64,
    pub(crate) person: String,
    pub(crate) session_id: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) sent_at: Option<i64>,
    pub(crate) body: String,
}

#[derive(Debug, Clone)]
pub(crate) struct CommentThreadRow {
    pub(crate) id: String,
    pub(crate) anchor: CommentAnchor,
    pub(crate) resolved_at: Option<i64>,
    pub(crate) sent_at: Option<i64>,
    pub(crate) sent_to: Option<String>,
    pub(crate) comments: Vec<ArtifactCommentRow>,
}

#[derive(Debug, Clone)]
pub(crate) struct ConsentDbRow {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) project: String,
    pub(crate) capabilities: Vec<String>,
}
