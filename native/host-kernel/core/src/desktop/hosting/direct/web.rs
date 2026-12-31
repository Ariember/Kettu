//! Safe read-only static web client responder for the direct cold LAN listener.
//!
//! Mirrors `src/remote-host/web.ts`, `src/remote-host/web-gzip.ts`, and
//! `native/desktop/preview/live-hosting-web.ts` without sockets, listeners,
//! credentials, or disk side effects.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};

use super::super::fs_safe::{
    OPERATION_RESTRICTED, REQUEST_FAILED, has_single_link, is_regular_single_link_meta,
    is_symlink_or_reparse, read_checked_file,
};

const FRAME_PATH: &str = "/frame/";
const ASSETS_PREFIX: &str = "/assets/";
const MEDIA_WORKER_PREFIX: &str = "/assets/media-worker-";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

const MAX_ASSET_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ACCEPT_LANGUAGE_BYTES: usize = 512;
const MAX_ACCEPT_LANGUAGE_ENTRIES: usize = 32;
const MAX_ACCEPT_LANGUAGE_PARAMS: usize = 8;

const PUBLIC_ROOT_FILES: &[&str] = &[
    "index.html",
    "manifest.webmanifest",
    "third-party-notices.txt",
    "sw.js",
    "push-worker.js",
    "favicon.ico",
];

const PAGE_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; frame-src 'self'; worker-src 'self' blob:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

const PAGE_HEADERS: &[(&str, &str)] = &[
    ("Content-Security-Policy", PAGE_CSP),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
    ("Cross-Origin-Opener-Policy", "same-origin"),
    ("Cross-Origin-Resource-Policy", "same-origin"),
    ("X-Frame-Options", "DENY"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Locale {
    En,
    ZhCn,
}

struct LoadedFile {
    bytes: Vec<u8>,
    content_type: &'static str,
    mtime: Option<SystemTime>,
}

enum AssetLoad {
    NotFound,
    TooLarge,
    Loaded(LoadedFile),
}

/// Serves one static HTTP/1.1 request against a packaged web client `root`.
///
/// Returns:
/// - `Ok(Some(bytes))` containing a complete HTTP/1.1 response with `Connection: close`.
/// - `Ok(None)` for preflight delegation when the request targets an authenticated artifact
///   frame (`/frame/<token>/...`), a WebSocket upgrade (such as `/channel`), or an unsupported
///   HTTP framing feature/oversized asset that requires the full host.
/// - `Err("operation_restricted")` if `root` itself is relative, malformed, not a directory,
///   or a symlink/reparse point.
pub fn serve(
    root: &Path,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
) -> Result<Option<Vec<u8>>, &'static str> {
    let root_exists = validate_web_root(root)?;

    let is_head = match method {
        "GET" => false,
        "HEAD" => true,
        _ => {
            return Ok(Some(plain_response(
                405,
                "Method Not Allowed",
                "Only GET and HEAD are allowed.",
                &[("Allow", "GET, HEAD")],
                false,
            )));
        }
    };

    if requires_host_preflight(headers) {
        return Ok(None);
    }

    let Some(raw_norm) = normalize_raw_path(target) else {
        return Ok(Some(plain_response(
            400,
            "Bad Request",
            "The path is not valid.",
            &[],
            is_head,
        )));
    };

    // Artifact frames are authenticated by token and served by the live host.
    if is_frame_path(&raw_norm) {
        return Ok(None);
    }

    let locale = request_locale(headers);
    if !root_exists || !has_valid_index(root) {
        return Ok(Some(plain_response(
            503,
            "Service Unavailable",
            page_no_web_client(locale),
            &[],
            is_head,
        )));
    }

    let Some(pathname) = decode_uri_path(&raw_norm) else {
        return Ok(Some(plain_response(
            400,
            "Bad Request",
            "The path is not valid.",
            &[],
            is_head,
        )));
    };

    if pathname.starts_with(FRAME_PATH) {
        return Ok(Some(not_found_response(locale, is_head)));
    }

    if pathname.starts_with(ASSETS_PREFIX) {
        let loaded = match load_public_file(root, &pathname) {
            AssetLoad::Loaded(file) => file,
            AssetLoad::TooLarge => return Ok(None),
            AssetLoad::NotFound => return Ok(Some(not_found_response(locale, is_head))),
        };
        let hashed = is_hashed_asset(&pathname);
        let media_worker = pathname.starts_with(MEDIA_WORKER_PREFIX);
        let cache_control = if hashed { IMMUTABLE } else { "no-cache" };
        return Ok(Some(file_response(
            &loaded,
            headers,
            is_head,
            cache_control,
            !hashed,
            media_worker,
        )));
    }

    let loaded = match load_public_file(root, &pathname) {
        AssetLoad::Loaded(file) => file,
        AssetLoad::TooLarge => return Ok(None),
        AssetLoad::NotFound => {
            if !is_page_route(&pathname) {
                return Ok(Some(not_found_response(locale, is_head)));
            }
            match load_public_file(root, "/index.html") {
                AssetLoad::Loaded(index) if !index.bytes.is_empty() => index,
                AssetLoad::TooLarge => return Ok(None),
                AssetLoad::Loaded(_) | AssetLoad::NotFound => {
                    return Ok(Some(plain_response(
                        503,
                        "Service Unavailable",
                        page_no_web_client(locale),
                        &[],
                        is_head,
                    )));
                }
            }
        }
    };

    Ok(Some(file_response(
        &loaded, headers, is_head, "no-cache", true, false,
    )))
}

fn validate_web_root(root: &Path) -> Result<bool, &'static str> {
    let Some(text) = root.to_str() else {
        return Err(OPERATION_RESTRICTED);
    };
    if text.is_empty()
        || !root.is_absolute()
        || text.contains('\0')
        || text.chars().any(char::is_control)
    {
        return Err(OPERATION_RESTRICTED);
    }
    match fs::symlink_metadata(root) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(REQUEST_FAILED),
    }
}

fn has_valid_index(root: &Path) -> bool {
    let index = root.join("index.html");
    let Ok(meta) = fs::symlink_metadata(&index) else {
        return false;
    };
    has_single_link(&index, &meta) && meta.len() > 0
}

fn requires_host_preflight(headers: &[(&str, &str)]) -> bool {
    for &(name, value) in headers {
        if name.eq_ignore_ascii_case("upgrade")
            && value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("websocket"))
        {
            return true;
        }
        if name.eq_ignore_ascii_case("transfer-encoding") && !value.trim().is_empty() {
            return true;
        }
        if name.eq_ignore_ascii_case("content-length") && value.trim() != "0" {
            return true;
        }
        if name.eq_ignore_ascii_case("expect") && !value.trim().is_empty() {
            return true;
        }
    }
    false
}

fn normalize_raw_path(target: &str) -> Option<String> {
    if target.is_empty()
        || !target.starts_with('/')
        || target.starts_with("//")
        || target.bytes().any(|b| b <= 0x20 || b == 0x7f || b == b'\\')
    {
        return None;
    }
    let raw_path = target.split(['?', '#']).next().unwrap_or("");
    let parts: Vec<&str> = raw_path[1..].split('/').collect();
    let last_idx = parts.len().saturating_sub(1);
    let mut out: Vec<&str> = Vec::with_capacity(parts.len());
    for (idx, seg) in parts.into_iter().enumerate() {
        if is_dot_segment(seg) {
            if idx == last_idx && !out.is_empty() {
                out.push("");
            }
        } else if is_double_dot_segment(seg) {
            out.pop();
            if idx == last_idx && !out.is_empty() {
                out.push("");
            }
        } else {
            out.push(seg);
        }
    }
    let mut normalized = String::with_capacity(raw_path.len());
    normalized.push('/');
    normalized.push_str(&out.join("/"));
    Some(normalized)
}

fn is_dot_segment(seg: &str) -> bool {
    seg == "." || seg.eq_ignore_ascii_case("%2e")
}

fn is_double_dot_segment(seg: &str) -> bool {
    seg == ".."
        || seg.eq_ignore_ascii_case("%2e.")
        || seg.eq_ignore_ascii_case(".%2e")
        || seg.eq_ignore_ascii_case("%2e%2e")
}

fn is_frame_path(raw_norm: &str) -> bool {
    raw_norm
        .strip_prefix(FRAME_PATH)
        .is_some_and(|rest| rest.contains('/'))
}

fn decode_uri_path(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    if decoded.bytes().any(|b| b <= 0x1f || b == 0x7f) {
        return None;
    }
    Some(decoded)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_public_web_asset(relative: &str) -> bool {
    if PUBLIC_ROOT_FILES.contains(&relative) {
        return true;
    }
    if !(relative.starts_with("assets/") || relative.starts_with("icons/")) {
        return false;
    }
    if relative.to_ascii_lowercase().ends_with(".map") {
        return false;
    }
    relative.split('/').all(is_safe_segment)
}

fn is_safe_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.starts_with('.')
        && !seg.ends_with('.')
        && !seg.ends_with(' ')
        && !seg
            .bytes()
            .any(|b| b <= 0x1f || b == 0x7f || matches!(b, b'/' | b'\\' | b':'))
}

fn content_type_for(relative: &str) -> Option<&'static str> {
    let file_name = relative.rsplit('/').next()?;
    let (_, ext) = file_name.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "html" => Some("text/html; charset=utf-8"),
        "js" | "mjs" => Some("text/javascript; charset=utf-8"),
        "css" => Some("text/css; charset=utf-8"),
        "svg" => Some("image/svg+xml"),
        "webp" => Some("image/webp"),
        "woff" => Some("font/woff"),
        "ttf" => Some("font/ttf"),
        "png" => Some("image/png"),
        "woff2" => Some("font/woff2"),
        "json" => Some("application/json"),
        "wasm" => Some("application/wasm"),
        "ico" => Some("image/x-icon"),
        "txt" => Some("text/plain; charset=utf-8"),
        "webmanifest" => Some("application/manifest+json"),
        // Deployed pdfjs cmaps and standard fonts live only under assets/pdfjs/.
        "bcmap" | "pfb" if relative.starts_with("assets/pdfjs/") => {
            Some("application/octet-stream")
        }
        _ => None,
    }
}

fn load_public_file(root: &Path, pathname: &str) -> AssetLoad {
    let Some(relative) = pathname.strip_prefix('/') else {
        return AssetLoad::NotFound;
    };
    if !is_public_web_asset(relative) {
        return AssetLoad::NotFound;
    }
    let Some(content_type) = content_type_for(relative) else {
        return AssetLoad::NotFound;
    };

    let segments: Vec<&str> = relative.split('/').collect();
    if segments.is_empty() || !segments.iter().copied().all(is_safe_segment) {
        return AssetLoad::NotFound;
    }

    let mut current = root.to_path_buf();
    let last_idx = segments.len() - 1;
    let mut mtime = None;
    for (idx, seg) in segments.into_iter().enumerate() {
        current.push(seg);
        let Ok(meta) = fs::symlink_metadata(&current) else {
            return AssetLoad::NotFound;
        };
        if idx < last_idx {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return AssetLoad::NotFound;
            }
        } else {
            if !is_regular_single_link_meta(&meta) {
                return AssetLoad::NotFound;
            }
            mtime = meta.modified().ok();
        }
    }

    let bytes = match read_checked_file(&current, MAX_ASSET_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return AssetLoad::NotFound,
        Err(err) if err.kind() == io::ErrorKind::InvalidData => return AssetLoad::TooLarge,
        Err(_) => return AssetLoad::NotFound,
    };

    let (Ok(canon_root), Ok(canon_file)) = (fs::canonicalize(root), fs::canonicalize(&current))
    else {
        return AssetLoad::NotFound;
    };
    if !canon_file.starts_with(&canon_root) || canon_file == canon_root {
        return AssetLoad::NotFound;
    }

    AssetLoad::Loaded(LoadedFile {
        bytes,
        content_type,
        mtime,
    })
}

/// Matches Vite content-hashed assets directly under `/assets/` as `<name>-<hash>.<ext>`
/// where `<hash>` is either 6+ lowercase hex characters or an 8-character base64url token.
fn is_hashed_asset(pathname: &str) -> bool {
    let Some(rest) = pathname.strip_prefix(ASSETS_PREFIX) else {
        return false;
    };
    if rest.contains('/') {
        return false;
    }
    let Some((stem, ext)) = rest.rsplit_once('.') else {
        return false;
    };
    if ext.is_empty() || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let bytes = stem.as_bytes();
    // 8-char base64url hash can contain '-' itself (e.g. CloudUploadIcon-D8c8ktM-.js).
    if bytes.len() >= 10
        && bytes[bytes.len() - 9] == b'-'
        && bytes[bytes.len() - 8..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return true;
    }
    if let Some((prefix, hash)) = stem.rsplit_once('-') {
        return !prefix.is_empty()
            && hash.len() >= 6
            && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    }
    false
}

fn is_page_route(pathname: &str) -> bool {
    if pathname.starts_with("/api/") {
        return false;
    }
    if pathname.contains('\\') || pathname.split('/').any(|seg| seg == "." || seg == "..") {
        return false;
    }
    posix_extname(pathname).len() <= 1
}

fn posix_extname(pathname: &str) -> &str {
    let trimmed = pathname.trim_end_matches('/');
    let base = trimmed.rsplit('/').next().unwrap_or("");
    if base.is_empty() || base == "." || base == ".." {
        return "";
    }
    match base.rfind('.') {
        Some(dot) if dot > 0 => &base[dot..],
        _ => "",
    }
}

fn is_text_type(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || content_type.starts_with("application/json")
        || content_type.starts_with("application/manifest+json")
        || content_type.starts_with("image/svg+xml")
}

fn accepts_gzip(headers: &[(&str, &str)]) -> bool {
    let mut any = false;
    for &(name, value) in headers {
        if !name.eq_ignore_ascii_case("accept-encoding") {
            continue;
        }
        for part in value.split(',') {
            let mut pieces = part.split(';').map(|piece| piece.trim());
            let Some(encoding) = pieces.next() else {
                continue;
            };
            let weight = pieces.find_map(|param| {
                let lower = param.to_ascii_lowercase();
                lower.strip_prefix("q=").map(str::to_owned)
            });
            let taken = match weight {
                None => true,
                Some(raw) => raw.parse::<f64>().is_ok_and(|q| q > 0.0),
            };
            if encoding.eq_ignore_ascii_case("gzip") {
                return taken;
            }
            if encoding == "*" {
                any = taken;
            }
        }
    }
    any
}

fn gzip_if_smaller(plain: &[u8]) -> Option<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(plain).ok()?;
    let compressed = encoder.finish().ok()?;
    (compressed.len() < plain.len()).then_some(compressed)
}

fn weak_etag(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut tag = String::with_capacity(28);
    tag.push_str("W/\"");
    for byte in &digest[..12] {
        let _ = write!(&mut tag, "{byte:02x}");
    }
    tag.push('"');
    tag
}

fn is_fresh(headers: &[(&str, &str)], etag: &str) -> bool {
    let bare = etag.strip_prefix("W/").unwrap_or(etag);
    for &(name, value) in headers {
        if !name.eq_ignore_ascii_case("if-none-match") {
            continue;
        }
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "*" {
            return true;
        }
        if trimmed
            .split(',')
            .any(|tag| tag.trim().strip_prefix("W/").unwrap_or(tag.trim()) == bare)
        {
            return true;
        }
    }
    false
}

fn format_http_date(time: SystemTime) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = match time.duration_since(UNIX_EPOCH) {
        Ok(dur) => dur.as_secs() as i64,
        Err(err) => -(err.duration().as_secs() as i64),
    };
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;
    let wday = (days + 4).rem_euclid(7) as usize;

    // Howard Hinnant civil-from-days algorithm in UTC.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        DAYS[wday],
        day,
        MONTHS[(month - 1) as usize],
        year,
        hour,
        minute,
        second
    )
}

fn file_response(
    file: &LoadedFile,
    headers: &[(&str, &str)],
    is_head: bool,
    cache_control: &str,
    revalidate: bool,
    media_worker: bool,
) -> Vec<u8> {
    let text = is_text_type(file.content_type);

    if revalidate {
        let etag = weak_etag(&file.bytes);
        let last_modified = file.mtime.map(format_http_date);
        if is_fresh(headers, &etag) {
            let mut head = String::with_capacity(768);
            head.push_str("HTTP/1.1 304 Not Modified\r\n");
            push_page_headers(&mut head);
            if media_worker {
                head.push_str("Service-Worker-Allowed: /\r\n");
            }
            let _ = write!(&mut head, "Cache-Control: {cache_control}\r\n");
            if text {
                head.push_str("Vary: Accept-Encoding\r\n");
            }
            let _ = write!(&mut head, "ETag: {etag}\r\n");
            if let Some(lm) = last_modified {
                let _ = write!(&mut head, "Last-Modified: {lm}\r\n");
            }
            head.push_str("Connection: close\r\n\r\n");
            return head.into_bytes();
        }
        return finish_ok_response(
            file,
            headers,
            is_head,
            cache_control,
            media_worker,
            Some(&etag),
            last_modified.as_deref(),
        );
    }

    finish_ok_response(
        file,
        headers,
        is_head,
        cache_control,
        media_worker,
        None,
        None,
    )
}

fn finish_ok_response(
    file: &LoadedFile,
    headers: &[(&str, &str)],
    is_head: bool,
    cache_control: &str,
    media_worker: bool,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> Vec<u8> {
    let text = is_text_type(file.content_type);
    let gzipped = if text && accepts_gzip(headers) {
        gzip_if_smaller(&file.bytes)
    } else {
        None
    };
    let (body, encoded_gzip): (&[u8], bool) = match &gzipped {
        Some(small) => (small.as_slice(), true),
        None => (file.bytes.as_slice(), false),
    };

    let mut head = String::with_capacity(768);
    head.push_str("HTTP/1.1 200 OK\r\n");
    push_page_headers(&mut head);
    if media_worker {
        head.push_str("Service-Worker-Allowed: /\r\n");
    }
    let _ = write!(&mut head, "Cache-Control: {cache_control}\r\n");
    if text {
        head.push_str("Vary: Accept-Encoding\r\n");
    }
    if let Some(tag) = etag {
        let _ = write!(&mut head, "ETag: {tag}\r\n");
    }
    if let Some(lm) = last_modified {
        let _ = write!(&mut head, "Last-Modified: {lm}\r\n");
    }
    let _ = write!(&mut head, "Content-Type: {}\r\n", file.content_type);
    if encoded_gzip {
        head.push_str("Content-Encoding: gzip\r\n");
    }
    let _ = write!(&mut head, "Content-Length: {}\r\n", body.len());
    head.push_str("Connection: close\r\n\r\n");

    let mut out = head.into_bytes();
    if !is_head {
        out.extend_from_slice(body);
    }
    out
}

fn push_page_headers(head: &mut String) {
    for &(name, value) in PAGE_HEADERS {
        let _ = write!(head, "{name}: {value}\r\n");
    }
}

fn plain_response(
    status: u16,
    reason: &str,
    text: &str,
    extra: &[(&str, &str)],
    is_head: bool,
) -> Vec<u8> {
    let mut body = String::with_capacity(text.len() + 1);
    body.push_str(text);
    body.push('\n');

    let mut head = String::with_capacity(768);
    let _ = write!(&mut head, "HTTP/1.1 {status} {reason}\r\n");
    push_page_headers(&mut head);
    for &(name, value) in extra {
        let _ = write!(&mut head, "{name}: {value}\r\n");
    }
    head.push_str("Content-Type: text/plain; charset=utf-8\r\n");
    let _ = write!(&mut head, "Content-Length: {}\r\n", body.len());
    head.push_str("Cache-Control: no-store\r\n");
    head.push_str("Connection: close\r\n\r\n");

    let mut out = head.into_bytes();
    if !is_head {
        out.extend_from_slice(body.as_bytes());
    }
    out
}

fn not_found_response(locale: Locale, is_head: bool) -> Vec<u8> {
    let message = match locale {
        Locale::En => "Not found.",
        Locale::ZhCn => "\u{627e}\u{4e0d}\u{5230}\u{8fd9}\u{4e2a}\u{9875}\u{9762}\u{3002}",
    };
    plain_response(404, "Not Found", message, &[], is_head)
}

fn page_no_web_client(locale: Locale) -> &'static str {
    match locale {
        Locale::En => "This Oinas has no web client.",
        Locale::ZhCn => "\u{8fd9}\u{4e2a} Oinas \u{6ca1}\u{6709}\u{7f51}\u{9875}\u{7248}\u{3002}",
    }
}

fn request_locale(headers: &[(&str, &str)]) -> Locale {
    let raw = headers
        .iter()
        .find_map(|&(name, value)| {
            name.eq_ignore_ascii_case("accept-language")
                .then_some(value)
        })
        .unwrap_or("");
    if raw.trim().is_empty() {
        return Locale::En;
    }
    let slice = truncate_utf8(raw, MAX_ACCEPT_LANGUAGE_BYTES);
    let mut ranked: Vec<(&str, f64, usize)> = Vec::new();
    for (index, part) in slice
        .split(',')
        .take(MAX_ACCEPT_LANGUAGE_ENTRIES)
        .enumerate()
    {
        let mut pieces = part.split(';').take(MAX_ACCEPT_LANGUAGE_PARAMS);
        let tag = pieces.next().unwrap_or("").trim();
        if tag.is_empty() {
            continue;
        }
        let mut q = 1.0_f64;
        for param in pieces {
            let trimmed = param.trim();
            if let Some(rest) = trimmed
                .strip_prefix("q=")
                .or_else(|| trimmed.strip_prefix("Q="))
            {
                let value = rest.trim();
                if is_quality_value(value)
                    && let Ok(parsed) = value.parse::<f64>()
                {
                    q = parsed;
                }
                break;
            }
        }
        if q == 0.0 {
            continue;
        }
        ranked.push((if tag == "*" { "en" } else { tag }, q, index));
    }
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    for (tag, _, _) in ranked {
        if let Some(locale) = match_locale_tag(tag) {
            return locale;
        }
    }
    Locale::En
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn is_quality_value(value: &str) -> bool {
    if value == "0" || value == "1" {
        return true;
    }
    if let Some(frac) = value.strip_prefix("0.") {
        return !frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(frac) = value.strip_prefix("1.") {
        return !frac.is_empty() && frac.bytes().all(|b| b == b'0');
    }
    false
}

fn match_locale_tag(tag: &str) -> Option<Locale> {
    let mut subtags = tag.split(['-', '_']);
    let primary = subtags.next()?;
    if !(2..=3).contains(&primary.len()) || !primary.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let rest: Vec<&str> = subtags.collect();
    if rest
        .iter()
        .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return None;
    }
    if primary.eq_ignore_ascii_case("en") {
        return Some(Locale::En);
    }
    if primary.eq_ignore_ascii_case("zh") {
        for sub in &rest {
            if sub.len() == 4 && sub.bytes().all(|b| b.is_ascii_alphabetic()) {
                return sub.eq_ignore_ascii_case("hans").then_some(Locale::ZhCn);
            }
        }
        for sub in &rest {
            if sub.len() == 2 && sub.bytes().all(|b| b.is_ascii_alphabetic()) {
                if sub.eq_ignore_ascii_case("tw")
                    || sub.eq_ignore_ascii_case("hk")
                    || sub.eq_ignore_ascii_case("mo")
                {
                    return None;
                }
                return Some(Locale::ZhCn);
            }
        }
        return Some(Locale::ZhCn);
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Read as _;

    use flate2::read::GzDecoder;
    use tempfile::tempdir;

    use super::*;

    struct ParsedResponse {
        status: u16,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    fn parse_http(raw: &[u8]) -> ParsedResponse {
        let split = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP response must have header terminator");
        let head = std::str::from_utf8(&raw[..split]).expect("HTTP headers must be UTF-8");
        let mut lines = head.split("\r\n");
        let status_line = lines.next().expect("status line");
        assert!(
            status_line.starts_with("HTTP/1.1 "),
            "unexpected status line: {status_line}"
        );
        let status: u16 = status_line[9..12].parse().expect("numeric status");
        let mut headers = HashMap::new();
        for line in lines {
            let (name, value) = line.split_once(": ").expect("header separator");
            headers.insert(name.to_ascii_lowercase(), value.to_owned());
        }
        assert_eq!(
            headers.get("connection").map(String::as_str),
            Some("close"),
            "every response must send Connection: close"
        );
        ParsedResponse {
            status,
            headers,
            body: raw[split + 4..].to_vec(),
        }
    }

    fn gunzip(bytes: &[u8]) -> Vec<u8> {
        let mut decoder = GzDecoder::new(bytes);
        let mut out = Vec::new();
        decoder.read_to_end(&mut out).expect("valid gzip");
        out
    }

    fn build_web_root() -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("assets").join("pdfjs").join("cmaps")).unwrap();
        fs::create_dir_all(root.join("assets").join("pdfjs").join("standard_fonts")).unwrap();
        fs::create_dir_all(root.join("icons")).unwrap();
        fs::write(
            root.join("index.html"),
            format!(
                "<!doctype html><html><body>{}</body></html>",
                "oinas ".repeat(200)
            ),
        )
        .unwrap();
        fs::write(root.join("manifest.webmanifest"), r#"{"name":"Oinas"}"#).unwrap();
        fs::write(root.join("third-party-notices.txt"), "MIT notices").unwrap();
        fs::write(
            root.join("icons").join("icon-192.png"),
            b"\x89PNG\r\n\x1a\npng",
        )
        .unwrap();
        fs::write(
            root.join("assets").join("index-DVoHNO1c.js"),
            "console.log('oinas');\n".repeat(200),
        )
        .unwrap();
        fs::write(
            root.join("assets").join("CloudUploadIcon-D8c8ktM-.js"),
            "export const icon = 1;\n",
        )
        .unwrap();
        fs::write(
            root.join("assets").join("media-worker-B3x_K9aZ.js"),
            "self.onmessage = null;\n".repeat(80),
        )
        .unwrap();
        fs::write(
            root.join("assets").join("app-abc123.css"),
            "body{color:red}\n".repeat(200),
        )
        .unwrap();
        fs::write(
            root.join("assets").join("mark-123456.svg"),
            format!("<svg>{}</svg>", "<g/>".repeat(200)),
        )
        .unwrap();
        fs::write(
            root.join("assets").join("plain.js"),
            "console.log('plain');\n",
        )
        .unwrap();
        fs::write(root.join("assets").join("tiny-abc123.js"), "x").unwrap();
        fs::write(
            root.join("assets").join("photo-abc123.png"),
            "png ".repeat(200),
        )
        .unwrap();
        fs::write(
            root.join("assets").join("font-abc123.woff2"),
            "font ".repeat(200),
        )
        .unwrap();
        fs::write(
            root.join("assets")
                .join("pdfjs")
                .join("cmaps")
                .join("Adobe-GB1-UCS2.bcmap"),
            b"cmap-v1",
        )
        .unwrap();
        fs::write(
            root.join("assets")
                .join("pdfjs")
                .join("standard_fonts")
                .join("FoxitFixed.pfb"),
            b"pfb-v1",
        )
        .unwrap();
        // Disallowed files that must never be served.
        fs::write(root.join("host.cjs"), "secret host bundle").unwrap();
        fs::write(root.join("secret.txt"), "top-level secret").unwrap();
        fs::write(root.join(".env"), "TOKEN=secret").unwrap();
        fs::write(
            root.join("assets").join("index-DVoHNO1c.js.map"),
            "sourcemap",
        )
        .unwrap();
        fs::write(root.join("assets").join("UPPER.MAP"), "uppercase sourcemap").unwrap();
        fs::write(root.join("assets").join(".hidden.js"), "dotfile").unwrap();
        fs::write(root.join("assets").join("evil.bin"), "disallowed ext").unwrap();
        fs::write(
            root.join("assets").join("evil.bcmap"),
            "bcmap outside pdfjs",
        )
        .unwrap();
        fs::write(
            root.join("assets").join("pdfjs").join("LICENSE_JBIG2"),
            "license",
        )
        .unwrap();
        dir
    }

    #[test]
    fn serves_spa_routes_security_headers_media_worker_and_cache_rules() {
        let dir = build_web_root();
        let root = dir.path();

        for route in [
            "/",
            "/?_refresh=1732776000000",
            "/pair",
            "/pair/",
            "/pair?_refresh=1.5",
            "/pair?file=notes.txt",
            "/session/1",
            "/v1.2/session",
            "/apis",
            "/api",
            "/channel",
        ] {
            let res = parse_http(&serve(root, "GET", route, &[]).unwrap().unwrap());
            assert_eq!(res.status, 200, "route {route}");
            assert_eq!(res.headers["content-type"], "text/html; charset=utf-8");
            assert_eq!(res.headers["cache-control"], "no-cache");
            assert_eq!(res.headers["vary"], "Accept-Encoding");
            assert_eq!(res.headers["content-security-policy"], PAGE_CSP);
            assert_eq!(res.headers["x-content-type-options"], "nosniff");
            assert_eq!(res.headers["referrer-policy"], "no-referrer");
            assert_eq!(res.headers["cross-origin-opener-policy"], "same-origin");
            assert_eq!(res.headers["cross-origin-resource-policy"], "same-origin");
            assert_eq!(res.headers["x-frame-options"], "DENY");
            assert!(res.headers.contains_key("etag"));
            assert!(res.headers.contains_key("last-modified"));
            assert!(std::str::from_utf8(&res.body).unwrap().contains("oinas"));
        }

        // Public root files and icons work with no-cache and validators.
        let manifest = parse_http(
            &serve(root, "GET", "/manifest.webmanifest", &[])
                .unwrap()
                .unwrap(),
        );
        assert_eq!(manifest.status, 200);
        assert_eq!(
            manifest.headers["content-type"],
            "application/manifest+json"
        );
        assert_eq!(manifest.headers["cache-control"], "no-cache");
        assert_eq!(manifest.headers["vary"], "Accept-Encoding");

        let icon = parse_http(
            &serve(root, "GET", "/icons/icon-192.png", &[])
                .unwrap()
                .unwrap(),
        );
        assert_eq!(icon.status, 200);
        assert_eq!(icon.headers["content-type"], "image/png");
        assert_eq!(icon.headers["cache-control"], "no-cache");
        assert!(!icon.headers.contains_key("vary"));

        // Hashed Vite assets (including base64url hash containing '-') are immutable without ETag.
        for path in [
            "/assets/index-DVoHNO1c.js",
            "/assets/CloudUploadIcon-D8c8ktM-.js",
            "/assets/app-abc123.css",
        ] {
            let res = parse_http(&serve(root, "GET", path, &[]).unwrap().unwrap());
            assert_eq!(res.status, 200, "asset {path}");
            assert_eq!(res.headers["cache-control"], IMMUTABLE);
            assert!(!res.headers.contains_key("etag"));
            assert!(!res.headers.contains_key("service-worker-allowed"));
        }

        // Media worker asset sets Service-Worker-Allowed: / and stays immutable when hashed.
        let worker = parse_http(
            &serve(root, "GET", "/assets/media-worker-B3x_K9aZ.js", &[])
                .unwrap()
                .unwrap(),
        );
        assert_eq!(worker.status, 200);
        assert_eq!(worker.headers["service-worker-allowed"], "/");
        assert_eq!(worker.headers["cache-control"], IMMUTABLE);
        assert!(!worker.headers.contains_key("etag"));

        // Unhashed assets and pdfjs subtree use no-cache with ETag/Last-Modified and 304.
        for path in [
            "/assets/plain.js",
            "/assets/pdfjs/cmaps/Adobe-GB1-UCS2.bcmap",
            "/assets/pdfjs/standard_fonts/FoxitFixed.pfb",
        ] {
            let first = parse_http(&serve(root, "GET", path, &[]).unwrap().unwrap());
            assert_eq!(first.status, 200, "unhashed {path}");
            assert_eq!(first.headers["cache-control"], "no-cache");
            let etag = first.headers["etag"].clone();
            let last_mod = first.headers["last-modified"].clone();

            let hit = parse_http(
                &serve(root, "GET", path, &[("If-None-Match", &etag)])
                    .unwrap()
                    .unwrap(),
            );
            assert_eq!(hit.status, 304);
            assert!(hit.body.is_empty());
            assert_eq!(hit.headers["etag"], etag);
            assert_eq!(hit.headers["cache-control"], "no-cache");

            // If-Modified-Since alone never triggers 304.
            let ims_only = parse_http(
                &serve(root, "GET", path, &[("If-Modified-Since", &last_mod)])
                    .unwrap()
                    .unwrap(),
            );
            assert_eq!(ims_only.status, 200);
            assert!(!ims_only.body.is_empty());
        }
    }

    #[test]
    fn gzip_negotiation_head_semantics_and_method_filtering() {
        let dir = build_web_root();
        let root = dir.path();

        for path in [
            "/",
            "/assets/index-DVoHNO1c.js",
            "/assets/app-abc123.css",
            "/assets/mark-123456.svg",
        ] {
            let plain = parse_http(&serve(root, "GET", path, &[]).unwrap().unwrap());
            let gz = parse_http(
                &serve(root, "GET", path, &[("Accept-Encoding", "gzip, deflate")])
                    .unwrap()
                    .unwrap(),
            );
            assert_eq!(plain.headers.get("content-encoding"), None);
            assert_eq!(
                gz.headers.get("content-encoding").map(String::as_str),
                Some("gzip")
            );
            assert!(gz.body.len() < plain.body.len());
            assert_eq!(gunzip(&gz.body), plain.body);
            assert_eq!(gz.headers["vary"], "Accept-Encoding");
            assert_eq!(plain.headers["vary"], "Accept-Encoding");
        }

        for (header, expected_gzip) in [
            ("br", false),
            ("gzip;q=0, *", false),
            ("*;q=0", false),
            ("br, GZIP;q=0.5", true),
            ("*", true),
        ] {
            let res = parse_http(
                &serve(
                    root,
                    "GET",
                    "/assets/index-DVoHNO1c.js",
                    &[("Accept-Encoding", header)],
                )
                .unwrap()
                .unwrap(),
            );
            assert_eq!(
                res.headers.get("content-encoding").map(String::as_str),
                expected_gzip.then_some("gzip"),
                "Accept-Encoding: {header}"
            );
        }

        // Binary assets and tiny text files that grow under gzip are sent uncompressed.
        for path in [
            "/assets/photo-abc123.png",
            "/assets/font-abc123.woff2",
            "/assets/tiny-abc123.js",
        ] {
            let res = parse_http(
                &serve(root, "GET", path, &[("Accept-Encoding", "gzip")])
                    .unwrap()
                    .unwrap(),
            );
            assert_eq!(res.headers.get("content-encoding"), None, "asset {path}");
        }

        // HEAD returns matching headers and Content-Length with empty body.
        let get = parse_http(
            &serve(
                root,
                "GET",
                "/assets/index-DVoHNO1c.js",
                &[("Accept-Encoding", "gzip")],
            )
            .unwrap()
            .unwrap(),
        );
        let head = parse_http(
            &serve(
                root,
                "HEAD",
                "/assets/index-DVoHNO1c.js",
                &[("Accept-Encoding", "gzip")],
            )
            .unwrap()
            .unwrap(),
        );
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        assert_eq!(head.headers["content-encoding"], "gzip");
        assert_eq!(
            head.headers["content-length"],
            get.headers["content-length"]
        );

        let head_404 = parse_http(
            &serve(root, "HEAD", "/assets/missing.js", &[])
                .unwrap()
                .unwrap(),
        );
        assert_eq!(head_404.status, 404);
        assert!(head_404.body.is_empty());
        assert_ne!(head_404.headers["content-length"], "0");

        // Methods other than GET and HEAD get 405 with Allow: GET, HEAD.
        for method in ["POST", "PUT", "DELETE", "OPTIONS", "get"] {
            let res = parse_http(&serve(root, method, "/", &[]).unwrap().unwrap());
            assert_eq!(res.status, 405, "method {method}");
            assert_eq!(res.headers["allow"], "GET, HEAD");
            assert_eq!(res.headers["cache-control"], "no-store");
        }
    }

    #[test]
    fn preflight_delegates_frames_websockets_and_unsupported_framing() {
        let dir = build_web_root();
        let root = dir.path();
        let token = "A".repeat(43);

        // Authenticated frame paths delegate with Ok(None).
        assert_eq!(
            serve(root, "GET", &format!("/frame/{token}/index.html"), &[]).unwrap(),
            None
        );
        assert_eq!(
            serve(
                root,
                "HEAD",
                &format!("/frame/{token}/_kettu/v/2/style.css"),
                &[]
            )
            .unwrap(),
            None
        );
        assert_eq!(
            serve(root, "GET", &format!("/x/../frame/{token}/index.html"), &[]).unwrap(),
            None
        );

        // WebSocket upgrades delegate with Ok(None), while h2c stays HTTP/1.1.
        assert_eq!(
            serve(
                root,
                "GET",
                "/channel",
                &[("Connection", "Upgrade"), ("Upgrade", "websocket")],
            )
            .unwrap(),
            None
        );
        let h2c = parse_http(
            &serve(root, "GET", "/", &[("Upgrade", "h2c")])
                .unwrap()
                .unwrap(),
        );
        assert_eq!(h2c.status, 200);

        // Unsupported framing (body or Expect) delegates with Ok(None), while Content-Length: 0 works.
        assert_eq!(
            serve(root, "GET", "/", &[("Transfer-Encoding", "chunked")]).unwrap(),
            None
        );
        assert_eq!(
            serve(root, "GET", "/", &[("Content-Length", "12")]).unwrap(),
            None
        );
        assert_eq!(
            serve(root, "GET", "/", &[("Expect", "100-continue")]).unwrap(),
            None
        );
        let cl_zero = parse_http(
            &serve(root, "GET", "/", &[("Content-Length", "0")])
                .unwrap()
                .unwrap(),
        );
        assert_eq!(cl_zero.status, 200);

        // Incomplete /frame/ paths are 404 (not delegated).
        for path in ["/frame/unknown", "/frame/", "/frame/abc%2Fdef"] {
            let res = parse_http(&serve(root, "GET", path, &[]).unwrap().unwrap());
            assert_eq!(res.status, 404, "frame path {path}");
        }
    }

    #[test]
    fn refuses_arbitrary_files_sourcemaps_traversal_disallowed_types_and_links() {
        let dir = build_web_root();
        let root = dir.path();

        for path in [
            "/host.cjs",
            "/secret.txt",
            "/assets/index-DVoHNO1c.js.map",
            "/assets/UPPER.MAP",
            "/assets/.hidden.js",
            "/assets/evil.bin",
            "/assets/evil.bcmap",
            "/assets/pdfjs/LICENSE_JBIG2",
            "/favicon.ico",
            "/robots.txt",
            "/deep/app.js.map?v=1",
            "/api/status",
            "/api/",
            "/api%2Fstatus",
            "/pair/%2e%2e/api/status",
            "/pair/..%2f..%2fsecret.txt",
            "/pair/..%2f..%2fsecret",
            "/media/token/clip.mp4?v=1",
        ] {
            let res = parse_http(&serve(root, "GET", path, &[]).unwrap().unwrap());
            assert_eq!(res.status, 404, "blocked path {path}");
        }

        // Malformed targets get 400 Bad Request.
        for bad in [
            "",
            "relative",
            "//evil.com/x",
            "/a\\b",
            "/pair/%ZZ",
            "/pair/%00",
        ] {
            let res = parse_http(&serve(root, "GET", bad, &[]).unwrap().unwrap());
            assert_eq!(res.status, 400, "malformed target {bad:?}");
        }

        // Hardlinked file inside assets must never be served.
        let outside = tempdir().unwrap();
        let secret = outside.path().join("outside.js");
        fs::write(&secret, "console.log('secret');").unwrap();
        let linked = root.join("assets").join("hardlink.js");
        if fs::hard_link(&secret, &linked).is_ok() {
            let res = parse_http(
                &serve(root, "GET", "/assets/hardlink.js", &[])
                    .unwrap()
                    .unwrap(),
            );
            assert_eq!(res.status, 404);
        }

        // Symlinked file and directory inside assets must never be served.
        let sym_file = root.join("assets").join("sym.js");
        let sym_dir = root.join("assets").join("symdir");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, &sym_file).unwrap();
            std::os::unix::fs::symlink(outside.path(), &sym_dir).unwrap();
            assert_eq!(
                parse_http(&serve(root, "GET", "/assets/sym.js", &[]).unwrap().unwrap()).status,
                404
            );
            assert_eq!(
                parse_http(
                    &serve(root, "GET", "/assets/symdir/outside.js", &[])
                        .unwrap()
                        .unwrap()
                )
                .status,
                404
            );
            let sym_root = outside.path().join("symroot");
            std::os::unix::fs::symlink(root, &sym_root).unwrap();
            assert_eq!(serve(&sym_root, "GET", "/", &[]), Err(OPERATION_RESTRICTED));
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(&secret, &sym_file).is_ok() {
                assert_eq!(
                    parse_http(&serve(root, "GET", "/assets/sym.js", &[]).unwrap().unwrap()).status,
                    404
                );
            }
            if std::os::windows::fs::symlink_dir(outside.path(), &sym_dir).is_ok() {
                assert_eq!(
                    parse_http(
                        &serve(root, "GET", "/assets/symdir/outside.js", &[])
                            .unwrap()
                            .unwrap()
                    )
                    .status,
                    404
                );
            }
            let sym_root = outside.path().join("symroot");
            if std::os::windows::fs::symlink_dir(root, &sym_root).is_ok() {
                assert_eq!(serve(&sym_root, "GET", "/", &[]), Err(OPERATION_RESTRICTED));
            }
        }

        // Relative root is rejected with Err("operation_restricted").
        assert_eq!(
            serve(Path::new("relative-web-root"), "GET", "/", &[]),
            Err(OPERATION_RESTRICTED)
        );
    }

    #[test]
    fn missing_bundle_returns_503_and_accept_language_negotiates_locale() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("no-such-web");
        let en = parse_http(&serve(&missing, "GET", "/", &[]).unwrap().unwrap());
        assert_eq!(en.status, 503);
        assert_eq!(
            std::str::from_utf8(&en.body).unwrap(),
            "This Oinas has no web client.\n"
        );
        let zh = parse_http(
            &serve(&missing, "GET", "/", &[("Accept-Language", "zh-CN")])
                .unwrap()
                .unwrap(),
        );
        assert_eq!(zh.status, 503);
        assert_eq!(
            std::str::from_utf8(&zh.body).unwrap(),
            "\u{8fd9}\u{4e2a} Oinas \u{6ca1}\u{6709}\u{7f51}\u{9875}\u{7248}\u{3002}\n"
        );

        let web = build_web_root();
        let root = web.path();
        let ask_404 = |al: &str| {
            let res = parse_http(
                &serve(
                    root,
                    "GET",
                    "/assets/missing.js",
                    &[("Accept-Language", al)],
                )
                .unwrap()
                .unwrap(),
            );
            assert_eq!(res.status, 404);
            String::from_utf8(res.body).unwrap()
        };
        let en_404 = "Not found.\n";
        let zh_404 = "\u{627e}\u{4e0d}\u{5230}\u{8fd9}\u{4e2a}\u{9875}\u{9762}\u{3002}\n";
        assert_eq!(ask_404("en"), en_404);
        assert_eq!(ask_404("zh-CN"), zh_404);
        assert_eq!(ask_404("en;q=0, zh-CN;q=0.9"), zh_404);
        assert_eq!(ask_404("zh-CN;q=0.5, en;q=0.9"), en_404);
        assert_eq!(ask_404("zh-CN;q=abc, en;q=0.9"), zh_404);
        assert_eq!(ask_404("*, zh-CN;q=0.5"), en_404);
        assert_eq!(ask_404("*;q=0, zh-CN;q=0.5"), zh_404);
        assert_eq!(ask_404("zh-TW, en"), en_404);
        let huge = format!("{}zh-CN", "fr;q=0.1,".repeat(500));
        assert_eq!(ask_404(&huge), en_404);
    }

    #[test]
    fn http_date_formats_known_utc_timestamps() {
        assert_eq!(
            format_http_date(UNIX_EPOCH),
            "Thu, 01 Jan 1970 00:00:00 GMT"
        );
        let leap = UNIX_EPOCH
            + std::time::Duration::from_secs(19_782 * 86_400 + 12 * 3_600 + 34 * 60 + 56);
        assert_eq!(format_http_date(leap), "Thu, 29 Feb 2024 12:34:56 GMT");
    }
}
