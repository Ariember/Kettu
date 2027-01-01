//! Native bounded media & document preview extractors for `desktop::files`.
//!
//! Mirrors `FilesService::preview` in `native/desktop/preview/live-files.ts`,
//! `native/desktop/preview/live-files-media.ts`, `src/agent-host/media.ts`,
//! `src/shared/leading-markup.ts`, and `native/host-kernel/src/pdf_preview/`.
//!
//! Handles static/animated/oversized images (including JPEG EXIF orientation,
//! SVG/BMP/ICO/AVIF), playable audio, MP4/MOV/WebM/MKV video metadata,
//! bounded PDF text extraction, and Office (DOCX/XLSX/PPTX/XLS) previews.
//! Files whose magic bytes do not match their extension fall back to the
//! encoding-aware non-media reader; unsupported or corrupt archives return a
//! standard `unsupported` media preview without side effects.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use flate2::read::DeflateDecoder;
use flate2::{Decompress, FlushDecompress, Status};
use memchr::{memchr, memchr_iter, memmem};
use serde_json::{Map, Value, json};

use super::platform::read_bytes_at;
use super::roots;
use super::{
    CanonicalRoot, DOCX_TYPE, ELLIPSIS, IMAGE_PREVIEW_LIMIT, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS,
    MAX_INSPECT_CHUNKS, MEDIA_HEAD_BYTES, PPTX_TYPE, ReadOutcome, XLSX_TYPE, check_optional_fields,
    is_bidi_control, is_js_whitespace, is_sensitive_file, open_verified_regular_file,
    parse_editor_flag, read_bounded, read_non_media_file, redact_log_text, require_safe_path,
    resolve_confined, resolve_strict, validate_root,
};

const XLS_TYPE: &str = "application/vnd.ms-excel";

const AUDIO_PREVIEW_LIMIT: u64 = 10 * 1024 * 1024;
const PDF_PREVIEW_LIMIT: u64 = 25_000_000;
const OFFICE_PREVIEW_LIMIT: u64 = 25_000_000;
const VIDEO_PROBE_CHUNK_BYTES: usize = 512 * 1024;

const PDF_SIGNATURE_BYTES: usize = 1024;
const ZIP_END_SEARCH_BYTES: usize = 22 + 0xffff;
const ZIP_DIRECTORY_MAX_BYTES: usize = 1024 * 1024;
const MAX_XML_ENTRY_BYTES: usize = 4 * 1024 * 1024;

const MAX_OFFICE_TEXT_BYTES: usize = 160 * 1024;
const MAX_DOCX_BLOCKS: usize = 400;
const MAX_DOCX_TABLES: usize = 32;
const MAX_DOCX_TABLE_ROWS: usize = 40;
const MAX_DOCX_TABLE_COLS: usize = 16;
const MAX_XLSX_SHEETS: usize = 12;
const MAX_XLSX_ROWS: usize = 120;
const MAX_XLSX_COLS: usize = 24;
const MAX_PPTX_SLIDES: usize = 60;
const MAX_PPTX_BLOCKS_PER_SLIDE: usize = 40;

const MAX_PDF_TEXT_BYTES: usize = 200 * 1024;
const MAX_PDF_PAGES: usize = 40;
const MAX_PDF_STREAMS: usize = MAX_PDF_PAGES * 128;
const MAX_PDF_STREAM_BYTES: usize = 2 * 1024 * 1024;
const PDF_DECODE_BUDGET: usize = MAX_PDF_STREAM_BYTES * MAX_PDF_PAGES;
const PDF_TEXT_BUDGET: usize = 2 * MAX_PDF_STREAM_BYTES;
const PDF_LINE_OVERHEAD: usize = 64;
const PDF_MAX_PAGE_COUNT: u32 = 100_000;
const PDF_COUNT_LOOKAHEAD: usize = 400;
const PDF_MAX_DICT_BODY: usize = 1200;
const PDF_MAX_INFO_BYTES: usize = 64 * 1024;

const OLE2_SIGNATURE: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

// ---------------------------------------------------------------------------
// Entry point: `action: "preview"`
// ---------------------------------------------------------------------------

pub(super) fn handle_preview(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &["root", "editor"])?;
    let editor = parse_editor_flag(body)?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    // Preview always blocks sensitive files regardless of `editor`.
    if is_sensitive_file(rel) {
        return Err("operation_restricted");
    }
    let canonical_root = validate_root(&target_root)?;

    let file_name = rel.rsplit('/').next().unwrap_or(rel);
    let nominated = nominate_media_kind(file_name);

    let Some(nominated) = nominated else {
        return preview_non_media(
            profile,
            base,
            workspace_root,
            &target_root,
            &canonical_root,
            rel,
            editor,
        );
    };

    // Always enforce sensitive-file block on canonical target even when `editor` is true.
    let confined = resolve_confined(&canonical_root, rel, true)?;
    let (mut file, meta) = match open_verified_regular_file(&confined) {
        Ok(pair) => pair,
        Err("is_directory") => return Err("invalid_request"),
        Err(code) => return Err(code),
    };
    let size = meta.len();
    let head_len = size.min(MEDIA_HEAD_BYTES as u64);
    let (head, _) = read_bounded(&mut file, head_len)?;

    let detected = detect_media(&file, size, &head, file_name, nominated);
    let Some(media) = detected else {
        // Extension nominated media/doc, but bytes do not match: fall back to non-media text/binary.
        return preview_non_media(
            profile,
            base,
            workspace_root,
            &target_root,
            &canonical_root,
            rel,
            editor,
        );
    };

    let grant_dims = if media.kind == MediaKind::Image {
        pixel_size(media.mime_type, &head)
    } else {
        None
    };

    match media.kind {
        MediaKind::Image => preview_image(&canonical_root, rel, media.mime_type, size, grant_dims),
        MediaKind::Audio => preview_audio(&canonical_root, rel, media.mime_type, size),
        MediaKind::Video => preview_video(&canonical_root, rel, media.mime_type, size, grant_dims),
        MediaKind::Document => preview_document(&canonical_root, rel, media.mime_type, size),
    }
}

fn preview_non_media(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    target_root: &Path,
    canonical_root: &CanonicalRoot,
    rel: &str,
    editor: bool,
) -> Result<Value, &'static str> {
    // Check canonical target against sensitiveFile even when editor is true.
    let _ = resolve_confined(canonical_root, rel, true)?;
    match read_non_media_file(
        profile,
        base,
        workspace_root,
        target_root,
        canonical_root,
        rel,
        editor,
    )? {
        ReadOutcome::Directory => Err("invalid_request"),
        ReadOutcome::TooLarge { size, limit } => Ok(json!({
            "kind": "too-large",
            "size": size,
            "limit": limit,
        })),
        ReadOutcome::Binary { size, chosen, .. } => Ok(json!({
            "kind": "binary",
            "size": size,
            "encoding": { "used": Value::Null, "chosen": chosen },
        })),
        ReadOutcome::Text {
            size,
            encoding,
            chosen,
            text,
            redacted,
            version,
        } => Ok(json!({
            "kind": "text",
            "size": size,
            "text": text,
            "redacted": redacted,
            "version": version,
            "encoding": { "used": encoding, "chosen": chosen },
        })),
    }
}

// ---------------------------------------------------------------------------
// Media nomination & magic-byte detection (parity with `src/agent-host/media.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaKind {
    Image,
    Audio,
    Video,
    Document,
}

impl MediaKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Document => "document",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DetectedMedia {
    kind: MediaKind,
    mime_type: &'static str,
}

fn nominate_media_kind(file_name: &str) -> Option<MediaKind> {
    let (stem, ext) = file_name.rsplit_once('.')?;
    let ext_lower = ext.to_ascii_lowercase();
    if matches!(ext_lower.as_str(), "pdf" | "docx" | "xlsx" | "xls" | "pptx") {
        return Some(MediaKind::Document);
    }
    if stem.is_empty() {
        return None;
    }
    match ext_lower.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "ico" | "svg" => {
            Some(MediaKind::Image)
        }
        "mp3" | "wav" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "flac" | "weba" => {
            Some(MediaKind::Audio)
        }
        "mp4" | "m4v" | "webm" | "mov" | "mkv" => Some(MediaKind::Video),
        _ => None,
    }
}

pub(in crate::desktop) fn detect_image_mime(head: &[u8]) -> Option<&'static str> {
    if head.len() >= 8 && &head[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if head.len() >= 3 && head[0] == 0xff && head[1] == 0xd8 && head[2] == 0xff {
        return Some("image/jpeg");
    }
    if head.len() >= 6 && (&head[..6] == b"GIF87a" || &head[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" && matches!(&head[8..12], b"avif" | b"avis") {
        return Some("image/avif");
    }
    if head.len() >= 2 && &head[..2] == b"BM" {
        return Some("image/bmp");
    }
    if head.len() >= 4 && &head[..4] == b"\x00\x00\x01\x00" {
        return Some("image/x-icon");
    }
    if is_svg_head(head) {
        return Some("image/svg+xml");
    }
    None
}

fn is_svg_head(head: &[u8]) -> bool {
    let slice = &head[..head.len().min(4096)];
    let text = String::from_utf8_lossy(slice);
    starts_with_svg(&text)
}

/// Exact parity with `startsWithSvg` in `src/shared/leading-markup.ts`.
fn starts_with_svg(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut at = skip_ascii_ws(bytes, 0);
    // Optional `<?xml ... ?>` declaration.
    if bytes[at..].len() >= 5
        && bytes[at..at + 5].eq_ignore_ascii_case(b"<?xml")
        && let Some(rel) = memmem::find(&bytes[at + 5..], b"?>")
    {
        at += 5 + rel + 2;
    }
    loop {
        // Skip whitespace and `<!-- ... -->` comments.
        loop {
            at = skip_ascii_ws(bytes, at);
            if bytes[at..].starts_with(b"<!--")
                && let Some(rel) = memmem::find(&bytes[at + 4..], b"-->")
            {
                at += 4 + rel + 3;
                continue;
            }
            break;
        }
        // Optional `<!DOCTYPE ...>` (with optional `[...]`).
        if bytes[at..].len() >= 9 && bytes[at..at + 9].eq_ignore_ascii_case(b"<!DOCTYPE") {
            let mut pos = at + 9;
            while pos < bytes.len() && bytes[pos] != b'>' && bytes[pos] != b'[' {
                pos += 1;
            }
            if pos < bytes.len() && bytes[pos] == b'[' {
                if let Some(rel) = memchr(b']', &bytes[pos + 1..]) {
                    pos = skip_ascii_ws(bytes, pos + 1 + rel + 1);
                } else {
                    break;
                }
            }
            if pos < bytes.len() && bytes[pos] == b'>' {
                at = pos + 1;
                continue;
            }
        }
        break;
    }
    bytes[at..].len() >= 5
        && bytes[at..at + 4].eq_ignore_ascii_case(b"<svg")
        && matches!(
            bytes[at + 4],
            b' ' | b'\t' | b'\r' | b'\n' | 0x0c | b'/' | b'>'
        )
}

fn skip_ascii_ws(bytes: &[u8], mut at: usize) -> usize {
    while at < bytes.len() && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    at
}

fn ebml_vint(bytes: &[u8], at: usize) -> Option<(u64, usize)> {
    let first = *bytes.get(at)?;
    if first == 0 {
        return None;
    }
    let length = (first.leading_zeros() as usize) + 1;
    if length > 8 || at.checked_add(length).is_none_or(|end| end > bytes.len()) {
        return None;
    }
    let mask = if length == 8 { 0 } else { 0xffu8 >> length };
    let mut value = u64::from(first & mask);
    for &b in &bytes[at + 1..at + length] {
        value = (value << 8) | u64::from(b);
    }
    Some((value, length))
}

fn ebml_doc_type(bytes: &[u8]) -> Option<&[u8]> {
    let (header_size, header_len) = ebml_vint(bytes, 4)?;
    let start_pos = 4usize.checked_add(header_len)?;
    let end = start_pos
        .saturating_add(usize::try_from(header_size).unwrap_or(usize::MAX))
        .min(bytes.len());
    let mut at = start_pos;
    while at.saturating_add(2) < end {
        let id = u16::from_be_bytes([bytes[at], bytes[at + 1]]);
        let (size, size_len) = ebml_vint(bytes, at + 2)?;
        let value_start = at.checked_add(2)?.checked_add(size_len)?;
        let size_usize = usize::try_from(size).ok()?;
        if id == 0x4282 {
            let value_end = value_start.saturating_add(size_usize).min(end);
            return bytes.get(value_start..value_end);
        }
        at = value_start.checked_add(size_usize)?;
    }
    None
}

fn detect_av(head: &[u8], file_name: &str, nominated: MediaKind) -> Option<DetectedMedia> {
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let brand = &head[8..12];
        if matches!(
            brand,
            b"avif" | b"avis" | b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1"
        ) {
            return None;
        }
        if brand == b"qt  " {
            return Some(DetectedMedia {
                kind: MediaKind::Video,
                mime_type: "video/quicktime",
            });
        }
        let is_m4_audio_brand =
            &brand[0..2] == b"M4" && matches!(brand[2], b'A' | b'B' | b'P') && brand[3] == b' ';
        if is_m4_audio_brand || nominated == MediaKind::Audio {
            return Some(DetectedMedia {
                kind: MediaKind::Audio,
                mime_type: "audio/mp4",
            });
        }
        return Some(DetectedMedia {
            kind: MediaKind::Video,
            mime_type: "video/mp4",
        });
    }
    if head.len() >= 4 && &head[..4] == &[0x1a, 0x45, 0xdf, 0xa3] {
        return match ebml_doc_type(head) {
            Some(b"webm") => Some(if nominated == MediaKind::Audio {
                DetectedMedia {
                    kind: MediaKind::Audio,
                    mime_type: "audio/webm",
                }
            } else {
                DetectedMedia {
                    kind: MediaKind::Video,
                    mime_type: "video/webm",
                }
            }),
            Some(b"matroska") => Some(DetectedMedia {
                kind: MediaKind::Video,
                mime_type: "video/x-matroska",
            }),
            _ => None,
        };
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        return Some(DetectedMedia {
            kind: MediaKind::Audio,
            mime_type: "audio/wav",
        });
    }
    if head.len() >= 4 && &head[..4] == b"OggS" {
        return Some(DetectedMedia {
            kind: MediaKind::Audio,
            mime_type: "audio/ogg",
        });
    }
    if head.len() >= 4 && &head[..4] == b"fLaC" {
        return Some(DetectedMedia {
            kind: MediaKind::Audio,
            mime_type: "audio/flac",
        });
    }
    if head.len() >= 3 && &head[..3] == b"ID3" {
        let is_aac = file_name.len() >= 4
            && file_name.as_bytes()[file_name.len() - 4..].eq_ignore_ascii_case(b".aac");
        return Some(DetectedMedia {
            kind: MediaKind::Audio,
            mime_type: if is_aac { "audio/aac" } else { "audio/mpeg" },
        });
    }
    if head.len() >= 3 && head[0] == 0xff {
        if (head[1] & 0xf6) == 0xf0 {
            return Some(DetectedMedia {
                kind: MediaKind::Audio,
                mime_type: "audio/aac",
            });
        }
        let is_mpeg_frame = (head[1] & 0xe0) == 0xe0
            && ((head[1] >> 3) & 3) != 1
            && ((head[1] >> 1) & 3) != 0
            && (head[2] >> 4) != 15;
        if is_mpeg_frame {
            return Some(DetectedMedia {
                kind: MediaKind::Audio,
                mime_type: "audio/mpeg",
            });
        }
    }
    None
}

fn detect_document(file: &File, size: u64, head: &[u8], file_name: &str) -> Option<DetectedMedia> {
    let (_, ext) = file_name.rsplit_once('.')?;
    let ext_lower = ext.to_ascii_lowercase();
    if ext_lower == "pdf" {
        let window = &head[..head.len().min(PDF_SIGNATURE_BYTES)];
        return memmem::find(window, b"%PDF-").map(|_| DetectedMedia {
            kind: MediaKind::Document,
            mime_type: "application/pdf",
        });
    }
    let ole2 = head.len() >= OLE2_SIGNATURE.len() && head[..OLE2_SIGNATURE.len()] == OLE2_SIGNATURE;
    if ext_lower == "xls" {
        return ole2.then_some(DetectedMedia {
            kind: MediaKind::Document,
            mime_type: XLS_TYPE,
        });
    }
    let (mime_type, required_entry) = match ext_lower.as_str() {
        "docx" => (DOCX_TYPE, "word/document.xml"),
        "xlsx" => (XLSX_TYPE, "xl/workbook.xml"),
        "pptx" => (PPTX_TYPE, "ppt/presentation.xml"),
        _ => return None,
    };
    if ole2 {
        return Some(DetectedMedia {
            kind: MediaKind::Document,
            mime_type,
        });
    }
    if head.len() < 4 || &head[..4] != b"PK\x03\x04" {
        return None;
    }
    if zip_has_entry_from_handle(file, size, required_entry) {
        Some(DetectedMedia {
            kind: MediaKind::Document,
            mime_type,
        })
    } else {
        None
    }
}

fn detect_media(
    file: &File,
    size: u64,
    head: &[u8],
    file_name: &str,
    nominated: MediaKind,
) -> Option<DetectedMedia> {
    match nominated {
        MediaKind::Image => detect_image_mime(head).map(|mime_type| DetectedMedia {
            kind: MediaKind::Image,
            mime_type,
        }),
        MediaKind::Audio | MediaKind::Video => detect_av(head, file_name, nominated),
        MediaKind::Document => detect_document(file, size, head, file_name),
    }
}

// ---------------------------------------------------------------------------
// Image dimensions (including EXIF orientation) & inspection
// ---------------------------------------------------------------------------

fn read_be_u16(b: &[u8], at: usize) -> Option<u16> {
    let slice = b.get(at..at + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_le_u16(b: &[u8], at: usize) -> Option<u16> {
    let slice = b.get(at..at + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_be_u32(b: &[u8], at: usize) -> Option<u32> {
    let slice = b.get(at..at + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_le_u32(b: &[u8], at: usize) -> Option<u32> {
    let slice = b.get(at..at + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_le_i32(b: &[u8], at: usize) -> Option<i32> {
    let slice = b.get(at..at + 4)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_be_u64(b: &[u8], at: usize) -> Option<u64> {
    let slice = b.get(at..at + 8)?;
    Some(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn exif_orientation(b: &[u8], start: usize, end: usize) -> u16 {
    if start + 6 > end || &b[start..start + 6] != b"Exif\0\0" {
        return 1;
    }
    let tiff = start + 6;
    if tiff + 8 > end {
        return 1;
    }
    let little = &b[tiff..tiff + 2] == b"II";
    let read_u16 = |at: usize| -> Option<u16> {
        if little {
            read_le_u16(b, at)
        } else {
            read_be_u16(b, at)
        }
    };
    let read_u32 = |at: usize| -> Option<u32> {
        if little {
            read_le_u32(b, at)
        } else {
            read_be_u32(b, at)
        }
    };
    let Some(ifd_off) = read_u32(tiff + 4).map(|v| v as usize) else {
        return 1;
    };
    let Some(ifd) = tiff.checked_add(ifd_off) else {
        return 1;
    };
    if ifd + 2 > end {
        return 1;
    }
    let Some(count) = read_u16(ifd).map(usize::from) else {
        return 1;
    };
    for i in 0..count {
        let Some(entry) = ifd.checked_add(2 + i * 12) else {
            return 1;
        };
        if entry + 12 > end {
            return 1;
        }
        if read_u16(entry) == Some(0x0112) {
            return read_u16(entry + 8).unwrap_or(1);
        }
    }
    1
}

/// Exact parity with `jpegSize` in `src/agent-host/media.ts`.
fn jpeg_pixel_size(b: &[u8]) -> Option<(u32, u32)> {
    let mut orientation = 1u16;
    let mut at = 2usize;
    while at + 4 <= b.len() {
        if b[at] != 0xff {
            return None;
        }
        let marker = b[at + 1];
        if marker == 0xff {
            at += 1;
            continue;
        }
        if marker == 0xd9 || marker == 0xda {
            return None;
        }
        if (0xd0..=0xd8).contains(&marker) || marker == 0x01 {
            at += 2;
            continue;
        }
        let length = usize::from(read_be_u16(b, at + 2)?);
        if length < 2 {
            return None;
        }
        if marker == 0xe1 {
            let seg_end = b.len().min(at.saturating_add(2).saturating_add(length));
            orientation = exif_orientation(b, at + 4, seg_end);
        }
        let is_frame = (0xc0..=0xcf).contains(&marker) && !matches!(marker, 0xc4 | 0xc8 | 0xcc);
        if is_frame {
            if at + 9 > b.len() {
                return None;
            }
            let height = u32::from(read_be_u16(b, at + 5)?);
            let width = u32::from(read_be_u16(b, at + 7)?);
            if width == 0 || height == 0 {
                return None;
            }
            return if (5..=8).contains(&orientation) {
                Some((height, width))
            } else {
                Some((width, height))
            };
        }
        at = at.checked_add(2)?.checked_add(length)?;
    }
    None
}

fn webp_pixel_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 30 {
        return None;
    }
    let chunk = &b[12..16];
    let (w, h) = if chunk == b"VP8 " {
        (
            u32::from(read_le_u16(b, 26)? & 0x3fff),
            u32::from(read_le_u16(b, 28)? & 0x3fff),
        )
    } else if chunk == b"VP8L" && b[20] == 0x2f {
        let bits = read_le_u32(b, 21)?;
        ((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)
    } else if chunk == b"VP8X" {
        let w = 1 + (b[24] as u32 | ((b[25] as u32) << 8) | ((b[26] as u32) << 16));
        let h = 1 + (b[27] as u32 | ((b[28] as u32) << 8) | ((b[29] as u32) << 16));
        (w, h)
    } else {
        return None;
    };
    (w > 0 && h > 0).then_some((w, h))
}

/// Exact parity with `pixelSize` in `src/agent-host/media.ts`.
fn pixel_size(mime: &str, b: &[u8]) -> Option<(u32, u32)> {
    let (w, h) = match mime {
        "image/png" => (read_be_u32(b, 16)?, read_be_u32(b, 20)?),
        "image/gif" => (u32::from(read_le_u16(b, 6)?), u32::from(read_le_u16(b, 8)?)),
        "image/bmp" => (
            read_le_i32(b, 18)?.unsigned_abs(),
            read_le_i32(b, 22)?.unsigned_abs(),
        ),
        "image/webp" => webp_pixel_size(b)?,
        "image/jpeg" => jpeg_pixel_size(b)?,
        _ => return None,
    };
    (w > 0 && h > 0).then_some((w, h))
}

fn dims_within_limit(width: u32, height: u32) -> bool {
    width >= 1
        && height >= 1
        && width <= MAX_IMAGE_DIMENSION
        && height <= MAX_IMAGE_DIMENSION
        && (width as u64) * (height as u64) <= MAX_IMAGE_PIXELS
}

enum InspectedImage {
    Ok {
        width: u32,
        height: u32,
    },
    TooLarge {
        width: u32,
        height: u32,
    },
    Animated {
        width: Option<u32>,
        height: Option<u32>,
    },
    Unsupported,
}

fn inspect_png(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 33 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return InspectedImage::Unsupported;
    }
    if read_be_u32(bytes, 8) != Some(13) || bytes.get(12..16) != Some(b"IHDR".as_slice()) {
        return InspectedImage::Unsupported;
    }
    let Some(width) = read_be_u32(bytes, 16) else {
        return InspectedImage::Unsupported;
    };
    let Some(height) = read_be_u32(bytes, 20) else {
        return InspectedImage::Unsupported;
    };
    if width == 0 || height == 0 {
        return InspectedImage::Unsupported;
    }
    let mut pos = 8usize;
    let mut chunks = 0usize;
    while pos + 12 <= bytes.len() && chunks < MAX_INSPECT_CHUNKS {
        chunks += 1;
        let Some(chunk_len) = read_be_u32(bytes, pos) else {
            return InspectedImage::Unsupported;
        };
        let Some(chunk_type) = bytes.get(pos + 4..pos + 8) else {
            return InspectedImage::Unsupported;
        };
        let Some(next) = pos
            .checked_add(12)
            .and_then(|v| v.checked_add(chunk_len as usize))
        else {
            return InspectedImage::Unsupported;
        };
        if next > bytes.len() || next <= pos {
            return InspectedImage::Unsupported;
        }
        if chunk_type == b"acTL" {
            return InspectedImage::Animated {
                width: Some(width),
                height: Some(height),
            };
        }
        if chunk_type == b"IDAT" || chunk_type == b"IEND" {
            break;
        }
        pos = next;
    }
    if dims_within_limit(width, height) {
        InspectedImage::Ok { width, height }
    } else {
        InspectedImage::TooLarge { width, height }
    }
}

fn inspect_jpeg(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 || bytes[2] != 0xff {
        return InspectedImage::Unsupported;
    }
    let mut pos = 2usize;
    let mut chunks = 0usize;
    while pos + 1 < bytes.len() && chunks < MAX_INSPECT_CHUNKS * 4 {
        chunks += 1;
        if bytes[pos] != 0xff {
            pos += 1;
            continue;
        }
        while pos < bytes.len() && bytes[pos] == 0xff {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if (0xd0..=0xd7).contains(&marker) || marker == 0x01 {
            continue;
        }
        let Some(seg_len) = read_be_u16(bytes, pos).map(usize::from) else {
            break;
        };
        if seg_len < 2 || pos.saturating_add(seg_len) > bytes.len() {
            break;
        }
        let is_sof = matches!(
            marker,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
        );
        if is_sof && seg_len >= 7 {
            let Some(height) = read_be_u16(bytes, pos + 3).map(u32::from) else {
                return InspectedImage::Unsupported;
            };
            let Some(width) = read_be_u16(bytes, pos + 5).map(u32::from) else {
                return InspectedImage::Unsupported;
            };
            if width == 0 || height == 0 {
                return InspectedImage::Unsupported;
            }
            return if dims_within_limit(width, height) {
                InspectedImage::Ok { width, height }
            } else {
                InspectedImage::TooLarge { width, height }
            };
        }
        pos += seg_len;
    }
    InspectedImage::Unsupported
}

fn skip_gif_sub_blocks(bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        let len = bytes[pos] as usize;
        pos += 1;
        if len == 0 {
            return Some(pos);
        }
        pos = pos.checked_add(len)?;
        if pos > bytes.len() {
            return None;
        }
    }
    None
}

fn inspect_gif(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 14 || (&bytes[..6] != b"GIF87a" && &bytes[..6] != b"GIF89a") {
        return InspectedImage::Unsupported;
    }
    let Some(width) = read_le_u16(bytes, 6).map(u32::from) else {
        return InspectedImage::Unsupported;
    };
    let Some(height) = read_le_u16(bytes, 8).map(u32::from) else {
        return InspectedImage::Unsupported;
    };
    if width == 0 || height == 0 {
        return InspectedImage::Unsupported;
    }
    let packed = bytes[10];
    let mut pos = 13usize;
    if (packed & 0x80) != 0 {
        pos += 3 * (1usize << ((packed & 0x07) + 1));
        if pos > bytes.len() {
            return InspectedImage::Unsupported;
        }
    }
    let mut frames = 0usize;
    let mut max_w = width;
    let mut max_h = height;
    let mut blocks = 0usize;
    while pos < bytes.len() && blocks < MAX_INSPECT_CHUNKS * 4 {
        blocks += 1;
        let introducer = bytes[pos];
        pos += 1;
        if introducer == 0x3b {
            break;
        }
        if introducer == 0x21 {
            if pos >= bytes.len() {
                return InspectedImage::Unsupported;
            }
            pos += 1;
            let Some(next) = skip_gif_sub_blocks(bytes, pos) else {
                return InspectedImage::Unsupported;
            };
            pos = next;
        } else if introducer == 0x2c {
            if pos + 9 > bytes.len() {
                return InspectedImage::Unsupported;
            }
            let Some(img_w) = read_le_u16(bytes, pos + 4).map(u32::from) else {
                return InspectedImage::Unsupported;
            };
            let Some(img_h) = read_le_u16(bytes, pos + 6).map(u32::from) else {
                return InspectedImage::Unsupported;
            };
            let img_packed = bytes[pos + 8];
            pos += 9;
            if img_w == 0 || img_h == 0 {
                return InspectedImage::Unsupported;
            }
            max_w = max_w.max(img_w);
            max_h = max_h.max(img_h);
            frames += 1;
            if frames > 1 {
                return InspectedImage::Animated {
                    width: Some(max_w),
                    height: Some(max_h),
                };
            }
            if (img_packed & 0x80) != 0 {
                pos += 3 * (1usize << ((img_packed & 0x07) + 1));
                if pos > bytes.len() {
                    return InspectedImage::Unsupported;
                }
            }
            if pos >= bytes.len() {
                return InspectedImage::Unsupported;
            }
            pos += 1;
            let Some(next) = skip_gif_sub_blocks(bytes, pos) else {
                return InspectedImage::Unsupported;
            };
            pos = next;
        } else {
            return InspectedImage::Unsupported;
        }
    }
    if frames != 1 {
        return InspectedImage::Unsupported;
    }
    if dims_within_limit(max_w, max_h) {
        InspectedImage::Ok {
            width: max_w,
            height: max_h,
        }
    } else {
        InspectedImage::TooLarge {
            width: max_w,
            height: max_h,
        }
    }
}

fn inspect_webp(bytes: &[u8]) -> InspectedImage {
    if bytes.len() < 20 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return InspectedImage::Unsupported;
    }
    let mut pos = 12usize;
    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;
    let mut chunks = 0usize;
    while pos + 8 <= bytes.len() && chunks < MAX_INSPECT_CHUNKS {
        chunks += 1;
        let fourcc = &bytes[pos..pos + 4];
        let Some(chunk_len) = read_le_u32(bytes, pos + 4).map(|n| n as usize) else {
            return InspectedImage::Unsupported;
        };
        let payload = pos + 8;
        let padded = chunk_len.saturating_add(chunk_len & 1);
        let Some(chunk_end) = payload.checked_add(chunk_len) else {
            return InspectedImage::Unsupported;
        };
        let Some(next) = payload.checked_add(padded) else {
            return InspectedImage::Unsupported;
        };
        if chunk_end > bytes.len() || next < payload {
            return InspectedImage::Unsupported;
        }
        if fourcc == b"ANIM" || fourcc == b"ANMF" {
            return InspectedImage::Animated { width, height };
        }
        if fourcc == b"VP8X" {
            if chunk_len < 10 {
                return InspectedImage::Unsupported;
            }
            let flags = bytes[payload];
            let w = 1
                + (bytes[payload + 4] as u32
                    | ((bytes[payload + 5] as u32) << 8)
                    | ((bytes[payload + 6] as u32) << 16));
            let h = 1
                + (bytes[payload + 7] as u32
                    | ((bytes[payload + 8] as u32) << 8)
                    | ((bytes[payload + 9] as u32) << 16));
            width = Some(w);
            height = Some(h);
            if (flags & 0x02) != 0 {
                return InspectedImage::Animated { width, height };
            }
        } else if fourcc == b"VP8L" && width.is_none() {
            if chunk_len < 5 || bytes[payload] != 0x2f {
                return InspectedImage::Unsupported;
            }
            let Some(bits) = read_le_u32(bytes, payload + 1) else {
                return InspectedImage::Unsupported;
            };
            width = Some((bits & 0x3fff) + 1);
            height = Some(((bits >> 14) & 0x3fff) + 1);
        } else if fourcc == b"VP8 " && width.is_none() {
            if chunk_len < 10
                || (bytes[payload] & 0x01) != 0
                || bytes[payload + 3] != 0x9d
                || bytes[payload + 4] != 0x01
                || bytes[payload + 5] != 0x2a
            {
                return InspectedImage::Unsupported;
            }
            let Some(w) = read_le_u16(bytes, payload + 6).map(|v| u32::from(v & 0x3fff)) else {
                return InspectedImage::Unsupported;
            };
            let Some(h) = read_le_u16(bytes, payload + 8).map(|v| u32::from(v & 0x3fff)) else {
                return InspectedImage::Unsupported;
            };
            width = Some(w);
            height = Some(h);
        }
        pos = next;
    }
    let (Some(w), Some(h)) = (width, height) else {
        return InspectedImage::Unsupported;
    };
    if w == 0 || h == 0 {
        return InspectedImage::Unsupported;
    }
    if dims_within_limit(w, h) {
        InspectedImage::Ok {
            width: w,
            height: h,
        }
    } else {
        InspectedImage::TooLarge {
            width: w,
            height: h,
        }
    }
}

fn inspect_image_bytes(mime: &str, bytes: &[u8]) -> InspectedImage {
    match mime {
        "image/png" => inspect_png(bytes),
        "image/jpeg" => inspect_jpeg(bytes),
        "image/gif" => inspect_gif(bytes),
        "image/webp" => inspect_webp(bytes),
        _ => InspectedImage::Unsupported,
    }
}

fn media_fallback(
    media_kind: MediaKind,
    mime: &str,
    size: u64,
    dims: Option<(u32, u32)>,
    too_large: bool,
    limit: Option<u64>,
    reason: &str,
) -> Value {
    let mut out = Map::new();
    out.insert("kind".to_owned(), json!("media"));
    out.insert("mediaKind".to_owned(), json!(media_kind.as_str()));
    out.insert("mimeType".to_owned(), json!(mime));
    out.insert("size".to_owned(), json!(size));
    if let Some((w, h)) = dims {
        out.insert("width".to_owned(), json!(w));
        out.insert("height".to_owned(), json!(h));
    }
    out.insert("tooLarge".to_owned(), json!(too_large));
    if let Some(lim) = limit {
        out.insert("limit".to_owned(), json!(lim));
    }
    out.insert("reason".to_owned(), json!(reason));
    Value::Object(out)
}

enum StrictBytes {
    Bytes(Vec<u8>),
    TooLarge(u64),
    Unavailable,
}

fn read_strict_preview_bytes(
    canonical_root: &CanonicalRoot,
    rel: &str,
    limit: u64,
    expected_size: u64,
) -> Result<StrictBytes, &'static str> {
    let strict = resolve_strict(canonical_root, rel, false, true)?;
    let (mut file, meta) = match open_verified_regular_file(&strict.canonical) {
        Ok(pair) => pair,
        Err("is_directory") => return Err("invalid_request"),
        Err(code) => return Err(code),
    };
    let actual_size = meta.len();
    if actual_size == 0 {
        return Ok(StrictBytes::Unavailable);
    }
    if actual_size > limit {
        return Ok(StrictBytes::TooLarge(actual_size));
    }
    if actual_size != expected_size {
        return Ok(StrictBytes::Unavailable);
    }
    let (bytes, exceeded) = read_bounded(&mut file, limit)?;
    if exceeded {
        let size = file
            .metadata()
            .map(|m| m.len())
            .unwrap_or(bytes.len() as u64)
            .max(bytes.len() as u64);
        return Ok(StrictBytes::TooLarge(size));
    }
    if bytes.is_empty() || (bytes.len() as u64) != expected_size {
        return Ok(StrictBytes::Unavailable);
    }
    Ok(StrictBytes::Bytes(bytes))
}

fn preview_image(
    canonical_root: &CanonicalRoot,
    rel: &str,
    mime: &str,
    size: u64,
    grant_dims: Option<(u32, u32)>,
) -> Result<Value, &'static str> {
    let is_inline = matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    );
    if !is_inline {
        return Ok(media_fallback(
            MediaKind::Image,
            mime,
            size,
            grant_dims,
            false,
            None,
            "unsupported",
        ));
    }
    if size > IMAGE_PREVIEW_LIMIT || grant_dims.is_some_and(|(w, h)| !dims_within_limit(w, h)) {
        return Ok(media_fallback(
            MediaKind::Image,
            mime,
            size,
            grant_dims,
            true,
            Some(IMAGE_PREVIEW_LIMIT),
            "too-large",
        ));
    }

    match read_strict_preview_bytes(canonical_root, rel, IMAGE_PREVIEW_LIMIT, size)? {
        StrictBytes::TooLarge(actual) => Ok(media_fallback(
            MediaKind::Image,
            mime,
            actual,
            grant_dims,
            true,
            Some(IMAGE_PREVIEW_LIMIT),
            "too-large",
        )),
        StrictBytes::Unavailable => Ok(media_fallback(
            MediaKind::Image,
            mime,
            size,
            grant_dims,
            false,
            None,
            "unsupported",
        )),
        StrictBytes::Bytes(bytes) => inline_image(mime, &bytes, grant_dims),
    }
}

pub(in crate::desktop) fn inline_image(
    mime: &str,
    bytes: &[u8],
    grant_dims: Option<(u32, u32)>,
) -> Result<Value, &'static str> {
    let size = bytes.len() as u64;
    if detect_image_mime(bytes) != Some(mime) {
        return Ok(media_fallback(
            MediaKind::Image,
            mime,
            size,
            grant_dims,
            false,
            None,
            "unsupported",
        ));
    }
    match inspect_image_bytes(mime, bytes) {
        InspectedImage::Ok { width, height } => Ok(json!({
            "kind": "image",
            "mimeType": mime,
            "size": bytes.len(),
            "width": width,
            "height": height,
            "data": BASE64_STANDARD.encode(bytes),
        })),
        InspectedImage::TooLarge { width, height } => Ok(media_fallback(
            MediaKind::Image,
            mime,
            bytes.len() as u64,
            Some((width, height)),
            true,
            Some(IMAGE_PREVIEW_LIMIT),
            "too-large",
        )),
        InspectedImage::Animated { width, height } => Ok(media_fallback(
            MediaKind::Image,
            mime,
            bytes.len() as u64,
            width.zip(height),
            false,
            None,
            "animated",
        )),
        InspectedImage::Unsupported => Ok(media_fallback(
            MediaKind::Image,
            mime,
            size,
            grant_dims,
            false,
            None,
            "unsupported",
        )),
    }
}

// ---------------------------------------------------------------------------
// Audio preview (exact parity with `live-files-media.ts`)
// ---------------------------------------------------------------------------

fn is_playable_audio_type(mime: &str) -> bool {
    matches!(
        mime,
        "audio/mpeg" | "audio/wav" | "audio/mp4" | "audio/aac" | "audio/ogg" | "audio/flac"
    )
}

fn is_supported_audio_bytes(mime: &str, bytes: &[u8]) -> bool {
    if !is_playable_audio_type(mime) || bytes.len() < 12 {
        return false;
    }
    if &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return true;
    }
    if &bytes[..4] == b"fLaC" || &bytes[..4] == b"OggS" {
        return true;
    }
    if &bytes[..3] == b"ID3" {
        return true;
    }
    if bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0 {
        return true;
    }
    if &bytes[4..8] == b"ftyp" {
        return true;
    }
    false
}

fn preview_audio(
    canonical_root: &CanonicalRoot,
    rel: &str,
    mime: &str,
    size: u64,
) -> Result<Value, &'static str> {
    if !is_playable_audio_type(mime) {
        return Ok(media_fallback(
            MediaKind::Audio,
            mime,
            size,
            None,
            false,
            None,
            "unsupported",
        ));
    }
    if size > AUDIO_PREVIEW_LIMIT {
        return Ok(media_fallback(
            MediaKind::Audio,
            mime,
            size,
            None,
            true,
            Some(AUDIO_PREVIEW_LIMIT),
            "too-large",
        ));
    }
    match read_strict_preview_bytes(canonical_root, rel, AUDIO_PREVIEW_LIMIT, size)? {
        StrictBytes::TooLarge(actual) => Ok(media_fallback(
            MediaKind::Audio,
            mime,
            actual,
            None,
            true,
            Some(AUDIO_PREVIEW_LIMIT),
            "too-large",
        )),
        StrictBytes::Bytes(bytes) if is_supported_audio_bytes(mime, &bytes) => Ok(json!({
            "kind": "audio",
            "mimeType": mime,
            "size": bytes.len(),
            "data": BASE64_STANDARD.encode(&bytes),
        })),
        _ => Ok(media_fallback(
            MediaKind::Audio,
            mime,
            size,
            None,
            false,
            None,
            "unsupported",
        )),
    }
}

// ---------------------------------------------------------------------------
// Video metadata preview (exact parity with `inspectVideoMetadata`)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct VideoMeta {
    width: Option<u32>,
    height: Option<u32>,
    duration_ms: Option<u64>,
    video_codec: Option<&'static str>,
    audio_codec: Option<&'static str>,
}

fn friendly_codec_name(code: &str) -> Option<&'static str> {
    match code {
        "avc1" | "avc3" | "V_MPEG4/ISO/AVC" => Some("H.264"),
        "hvc1" | "hev1" | "V_MPEGH/ISO/HEVC" => Some("HEVC"),
        "vp09" | "V_VP9" => Some("VP9"),
        "vp08" | "V_VP8" => Some("VP8"),
        "av01" | "V_AV1" => Some("AV1"),
        "mp4v" => Some("MPEG-4"),
        "mp4a" | "A_AAC" => Some("AAC"),
        "Opus" | "A_OPUS" => Some("Opus"),
        "A_VORBIS" => Some("Vorbis"),
        "ac-3" | "A_AC3" => Some("AC-3"),
        "ec-3" => Some("E-AC-3"),
        "fLaC" | "A_FLAC" => Some("FLAC"),
        _ => None,
    }
}

fn scan_mp4_boxes(buf: &[u8], start: usize, end: usize, out: &mut VideoMeta, depth: usize) {
    if depth > 8 {
        return;
    }
    let mut pos = start;
    let mut guard = 0usize;
    while pos + 8 <= end && guard < 256 {
        guard += 1;
        let Some(raw_size) = read_be_u32(buf, pos) else {
            break;
        };
        let box_type = &buf[pos + 4..pos + 8];
        let (size, header_size) = if raw_size == 1 {
            if pos + 16 > end {
                break;
            }
            let Some(big) = read_be_u64(buf, pos + 8) else {
                break;
            };
            let Ok(sz) = usize::try_from(big) else {
                break;
            };
            if sz < 16 {
                break;
            }
            (sz, 16usize)
        } else if raw_size == 0 {
            (end - pos, 8usize)
        } else {
            (raw_size as usize, 8usize)
        };
        if size < header_size || pos.saturating_add(size) > end {
            break;
        }
        let body_start = pos + header_size;
        let box_end = pos + size;

        if box_type == b"mvhd" && body_start < box_end {
            let version = buf[body_start];
            if version == 0 && body_start + 20 <= box_end {
                if let (Some(timescale), Some(duration)) = (
                    read_be_u32(buf, body_start + 12),
                    read_be_u32(buf, body_start + 16),
                ) && timescale > 0
                    && duration > 0
                {
                    out.duration_ms = Some(
                        ((f64::from(duration) / f64::from(timescale)) * 1000.0).round() as u64,
                    );
                }
            } else if version == 1
                && body_start + 32 <= box_end
                && let (Some(timescale), Some(duration)) = (
                    read_be_u32(buf, body_start + 20),
                    read_be_u64(buf, body_start + 24),
                )
                && timescale > 0
                && duration > 0
            {
                out.duration_ms =
                    Some((((duration as f64) / f64::from(timescale)) * 1000.0).round() as u64);
            }
        } else if box_type == b"tkhd" && body_start < box_end {
            let version = buf[body_start];
            let offset = if version == 1 {
                body_start + 88
            } else {
                body_start + 76
            };
            if offset + 8 <= box_end
                && let (Some(raw_w), Some(raw_h)) =
                    (read_be_u32(buf, offset), read_be_u32(buf, offset + 4))
            {
                let w = raw_w >> 16;
                let h = raw_h >> 16;
                if w > 0
                    && h > 0
                    && (out.width.is_none()
                        || u64::from(w) * u64::from(h)
                            > u64::from(out.width.unwrap_or(0))
                                * u64::from(out.height.unwrap_or(0)))
                {
                    out.width = Some(w);
                    out.height = Some(h);
                }
            }
        } else if box_type == b"stsd" && body_start + 16 <= box_end {
            if let Ok(entry_type) = std::str::from_utf8(&buf[body_start + 12..body_start + 16]) {
                if matches!(
                    entry_type,
                    "avc1" | "avc3" | "hvc1" | "hev1" | "vp09" | "vp08" | "av01" | "mp4v"
                ) {
                    out.video_codec = out.video_codec.or_else(|| friendly_codec_name(entry_type));
                } else if matches!(entry_type, "mp4a" | "Opus" | "ac-3" | "ec-3" | "fLaC") {
                    out.audio_codec = out.audio_codec.or_else(|| friendly_codec_name(entry_type));
                }
            }
        } else if matches!(box_type, b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl") {
            scan_mp4_boxes(buf, body_start, box_end, out, depth + 1);
        }

        pos = box_end;
    }
}

fn inspect_mp4_like(head: &[u8], tail: &[u8]) -> VideoMeta {
    let mut out = VideoMeta::default();
    scan_mp4_boxes(head, 0, head.len(), &mut out, 0);
    if (out.duration_ms.is_none() || out.width.is_none())
        && let Some(idx) = memmem::find(tail, b"moov")
        && idx >= 4
    {
        scan_mp4_boxes(tail, idx - 4, tail.len(), &mut out, 0);
    }
    out
}

fn inspect_webm_like(head: &[u8]) -> VideoMeta {
    let mut out = VideoMeta::default();
    for codec in [
        "V_VP9",
        "V_VP8",
        "V_AV1",
        "V_MPEG4/ISO/AVC",
        "V_MPEGH/ISO/HEVC",
    ] {
        if memmem::find(head, codec.as_bytes()).is_some() {
            out.video_codec = friendly_codec_name(codec);
            break;
        }
    }
    for codec in ["A_OPUS", "A_VORBIS", "A_AAC", "A_FLAC", "A_AC3"] {
        if memmem::find(head, codec.as_bytes()).is_some() {
            out.audio_codec = friendly_codec_name(codec);
            break;
        }
    }
    let mut i = 0usize;
    while i + 4 < head.len() {
        if head[i] == 0xb0 && matches!(head[i + 1], 0x81 | 0x82) {
            let len = usize::from(head[i + 1] & 0x7f);
            if i + 2 + len <= head.len() {
                let val = if len == 2 {
                    u32::from(u16::from_be_bytes([head[i + 2], head[i + 3]]))
                } else {
                    u32::from(head[i + 2])
                };
                if (16..=16_384).contains(&val) && out.width.is_none() {
                    out.width = Some(val);
                }
            }
        } else if head[i] == 0xba && matches!(head[i + 1], 0x81 | 0x82) {
            let len = usize::from(head[i + 1] & 0x7f);
            if i + 2 + len <= head.len() {
                let val = if len == 2 {
                    u32::from(u16::from_be_bytes([head[i + 2], head[i + 3]]))
                } else {
                    u32::from(head[i + 2])
                };
                if (16..=16_384).contains(&val) && out.height.is_none() {
                    out.height = Some(val);
                }
            }
        }
        i += 1;
    }
    out
}

fn read_strict_head_tail(
    canonical_root: &CanonicalRoot,
    rel: &str,
    expected_size: u64,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let strict = resolve_strict(canonical_root, rel, false, true).ok()?;
    let (file, meta) = open_verified_regular_file(&strict.canonical).ok()?;
    let actual_size = meta.len();
    if actual_size == 0 || actual_size != expected_size {
        return None;
    }
    let head_len = (actual_size.min(VIDEO_PROBE_CHUNK_BYTES as u64)) as usize;
    let head = read_bytes_at(&file, 0, head_len).ok()?;
    if actual_size <= VIDEO_PROBE_CHUNK_BYTES as u64 {
        let tail = head.clone();
        return Some((head, tail));
    }
    let tail_len = (actual_size.min(VIDEO_PROBE_CHUNK_BYTES as u64)) as usize;
    let tail_start = actual_size - tail_len as u64;
    let tail = read_bytes_at(&file, tail_start, tail_len).ok()?;
    Some((head, tail))
}

fn preview_video(
    canonical_root: &CanonicalRoot,
    rel: &str,
    mime: &str,
    size: u64,
    grant_dims: Option<(u32, u32)>,
) -> Result<Value, &'static str> {
    let container = match mime {
        "video/quicktime" => "MOV",
        "video/webm" => "WebM",
        "video/x-matroska" => "MKV",
        _ => "MP4",
    };
    let (head, tail) = read_strict_head_tail(canonical_root, rel, size).unwrap_or_default();
    let meta = if matches!(mime, "video/webm" | "video/x-matroska") {
        inspect_webm_like(&head)
    } else {
        inspect_mp4_like(&head, &tail)
    };
    let width = meta.width.or(grant_dims.map(|(w, _)| w));
    let height = meta.height.or(grant_dims.map(|(_, h)| h));

    let mut out = Map::new();
    out.insert("kind".to_owned(), json!("video"));
    out.insert("mimeType".to_owned(), json!(mime));
    out.insert("size".to_owned(), json!(size));
    if let (Some(w), Some(h)) = (width, height) {
        out.insert("width".to_owned(), json!(w));
        out.insert("height".to_owned(), json!(h));
    }
    if let Some(duration) = meta.duration_ms {
        out.insert("durationMs".to_owned(), json!(duration));
    }
    if let Some(vc) = meta.video_codec {
        out.insert("videoCodec".to_owned(), json!(vc));
    }
    if let Some(ac) = meta.audio_codec {
        out.insert("audioCodec".to_owned(), json!(ac));
    }
    out.insert("container".to_owned(), json!(container));
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// Text cleaning & XML helpers (parity with `live-files-media.ts`)
// ---------------------------------------------------------------------------

fn clean_text(raw: &str, max_chars: usize) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut cleaned = String::with_capacity(normalized.len());
    for ch in normalized.chars() {
        if is_bidi_control(ch) {
            continue;
        }
        if ch.is_control() && ch != '\n' && ch != '\t' {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    // Trim trailing spaces/tabs before newlines and collapse 3+ newlines to 2.
    let mut lines_buf = String::with_capacity(cleaned.len());
    let mut first = true;
    for line in cleaned.split('\n') {
        if !first {
            lines_buf.push('\n');
        }
        first = false;
        lines_buf.push_str(line.trim_end_matches([' ', '\t']));
    }
    let mut collapsed = String::with_capacity(lines_buf.len());
    let mut newline_run = 0usize;
    for ch in lines_buf.chars() {
        if ch == '\n' {
            newline_run += 1;
            if newline_run <= 2 {
                collapsed.push('\n');
            }
        } else {
            newline_run = 0;
            collapsed.push(ch);
        }
    }
    let trimmed = collapsed.trim();
    let redacted = redact_log_text(trimmed);
    if redacted.encode_utf16().count() <= max_chars {
        return redacted;
    }
    let mut out = String::new();
    for ch in redacted.chars().take(max_chars) {
        out.push(ch);
    }
    out.push_str(ELLIPSIS);
    out
}

fn decode_xml_entities(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(semi_rel) = memchr(b';', &bytes[i + 1..bytes.len().min(i + 16)])
        {
            let entity = &xml[i + 1..i + 1 + semi_rel];
            let decoded: Option<Cow<'static, str>> = match entity {
                "lt" => Some(Cow::Borrowed("<")),
                "gt" => Some(Cow::Borrowed(">")),
                "quot" => Some(Cow::Borrowed("\"")),
                "apos" => Some(Cow::Borrowed("'")),
                "amp" => Some(Cow::Borrowed("&")),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .filter(|&cp| cp > 0 && cp <= 0x10ffff)
                        .and_then(char::from_u32)
                        .map(|c| Cow::Owned(c.to_string()))
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .filter(|&cp| cp > 0 && cp <= 0x10ffff)
                    .and_then(char::from_u32)
                    .map(|c| Cow::Owned(c.to_string())),
                _ => None,
            };
            if let Some(rep) = decoded {
                out.push_str(&rep);
                i += semi_rel + 2;
                continue;
            }
        }
        let ch = xml[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// ---------------------------------------------------------------------------
// Document preview dispatch (PDF + Office)
// ---------------------------------------------------------------------------

fn preview_document(
    canonical_root: &CanonicalRoot,
    rel: &str,
    mime: &str,
    size: u64,
) -> Result<Value, &'static str> {
    if mime == "application/pdf" {
        if size > PDF_PREVIEW_LIMIT {
            return Ok(media_fallback(
                MediaKind::Document,
                mime,
                size,
                None,
                true,
                Some(PDF_PREVIEW_LIMIT),
                "too-large",
            ));
        }
        return match read_strict_preview_bytes(canonical_root, rel, PDF_PREVIEW_LIMIT, size)? {
            StrictBytes::TooLarge(actual) => Ok(media_fallback(
                MediaKind::Document,
                mime,
                actual,
                None,
                true,
                Some(PDF_PREVIEW_LIMIT),
                "too-large",
            )),
            StrictBytes::Bytes(bytes) => {
                if let Some(pdf) = extract_pdf_preview(&bytes) {
                    Ok(pdf)
                } else {
                    Ok(media_fallback(
                        MediaKind::Document,
                        mime,
                        size,
                        None,
                        false,
                        None,
                        "unsupported",
                    ))
                }
            }
            StrictBytes::Unavailable => Ok(media_fallback(
                MediaKind::Document,
                mime,
                size,
                None,
                false,
                None,
                "unsupported",
            )),
        };
    }

    if matches!(mime, DOCX_TYPE | XLSX_TYPE | PPTX_TYPE) {
        if size > OFFICE_PREVIEW_LIMIT {
            return Ok(media_fallback(
                MediaKind::Document,
                mime,
                size,
                None,
                true,
                Some(OFFICE_PREVIEW_LIMIT),
                "too-large",
            ));
        }
        return match read_strict_preview_bytes(canonical_root, rel, OFFICE_PREVIEW_LIMIT, size)? {
            StrictBytes::TooLarge(actual) => Ok(media_fallback(
                MediaKind::Document,
                mime,
                actual,
                None,
                true,
                Some(OFFICE_PREVIEW_LIMIT),
                "too-large",
            )),
            StrictBytes::Bytes(bytes) => match extract_office_preview(mime, &bytes)? {
                Some(office) => Ok(office),
                None => Ok(media_fallback(
                    MediaKind::Document,
                    mime,
                    size,
                    None,
                    false,
                    None,
                    "unsupported",
                )),
            },
            StrictBytes::Unavailable => Ok(media_fallback(
                MediaKind::Document,
                mime,
                size,
                None,
                false,
                None,
                "unsupported",
            )),
        };
    }

    // Legacy `.xls` or any other document type.
    Ok(media_fallback(
        MediaKind::Document,
        mime,
        size,
        None,
        false,
        None,
        "unsupported",
    ))
}

// ---------------------------------------------------------------------------
// Bounded pure-Rust PDF extractor (parity with `native/host-kernel/src/pdf_preview/`)
// ---------------------------------------------------------------------------

fn pdf_space(byte: u8) -> bool {
    matches!(byte, b'\t'..=b'\r' | b' ' | 0xa0)
}

fn pdf_skip_space(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.iter().take_while(|&&b| pdf_space(b)).count()..]
}

fn pdf_word(bytes: &[u8], name: &[u8]) -> bool {
    bytes.strip_prefix(name).is_some_and(|rest| {
        rest.first()
            .is_none_or(|&b| !b.is_ascii_alphanumeric() && b != b'_')
    })
}

fn pdf_version(bytes: &[u8]) -> Option<String> {
    let head = bytes[..bytes.len().min(32)].strip_prefix(b"%PDF-")?;
    let major = head.iter().take_while(|b| b.is_ascii_digit()).count();
    let after_dot = head[major..].strip_prefix(b".")?;
    let minor = after_dot.iter().take_while(|b| b.is_ascii_digit()).count();
    if major == 0 || minor == 0 {
        return None;
    }
    Some(
        std::str::from_utf8(&head[..major + 1 + minor])
            .ok()?
            .to_owned(),
    )
}

fn pdf_count_value(after_count: &[u8]) -> Option<u32> {
    let digits = pdf_skip_space(after_count);
    if digits.len() == after_count.len() || !digits.first()?.is_ascii_digit() {
        return None;
    }
    let mut value = 0u32;
    for &byte in digits.iter().take_while(|b| b.is_ascii_digit()) {
        value = value * 10 + u32::from(byte - b'0');
        if value > PDF_MAX_PAGE_COUNT {
            break;
        }
    }
    Some(value)
}

struct PdfHeader {
    version: String,
    encrypted: bool,
    page_count: u32,
}

fn pdf_header(bytes: &[u8]) -> Option<PdfHeader> {
    let version = pdf_version(bytes)?;
    let mut encrypted = false;
    let mut page_count = 0u32;
    let mut pages = 0u32;
    let mut count_until = None;
    for i in memchr_iter(b'/', bytes) {
        let name = &bytes[i + 1..];
        if let Some(rest) = name.strip_prefix(b"Type") {
            let kind = pdf_skip_space(rest);
            if pdf_word(kind, b"/Pages") {
                count_until =
                    Some(bytes.len() - kind.len() + b"/Pages".len() + PDF_COUNT_LOOKAHEAD);
            } else if pdf_word(kind, b"/Page") {
                pages = pages.saturating_add(1);
            }
        } else if pdf_word(name, b"Encrypt") {
            encrypted = true;
        } else if count_until.is_some_and(|until| i <= until)
            && let Some(rest) = name.strip_prefix(b"Count")
            && let Some(n) = pdf_count_value(rest)
        {
            count_until = None;
            if n <= PDF_MAX_PAGE_COUNT {
                page_count = page_count.max(n);
            }
        }
    }
    Some(PdfHeader {
        version,
        encrypted,
        page_count: if page_count == 0 { pages } else { page_count },
    })
}

struct PdfStream<'a> {
    dict: &'a [u8],
    raw: &'a [u8],
}

fn pdf_streams(mut bytes: &[u8]) -> impl Iterator<Item = PdfStream<'_>> {
    let start = memmem::Finder::new(b"stream");
    let end = memmem::Finder::new(b"endstream");
    std::iter::from_fn(move || {
        let mut lower = 0;
        for at in start.find_iter(bytes) {
            let tail = &bytes[at + b"stream".len()..];
            let Some(body) = tail
                .strip_prefix(b"\n")
                .or_else(|| tail.strip_prefix(b"\r\n"))
            else {
                continue;
            };
            let prefix = &bytes[lower..at];
            let padding = prefix.iter().rev().take_while(|&&b| pdf_space(b)).count();
            let Some(before_close) = prefix[..prefix.len() - padding].strip_suffix(b">>") else {
                continue;
            };
            let window = &before_close[before_close.len().saturating_sub(PDF_MAX_DICT_BODY + 2)..];
            let Some(open) = memmem::find(window, b"<<") else {
                lower = at;
                continue;
            };
            let stop = end.find(body)?;
            let raw = &body[..stop];
            let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
            let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
            bytes = &body[stop + b"endstream".len()..];
            return Some(PdfStream {
                dict: &window[open + 2..],
                raw,
            });
        }
        None
    })
    .fuse()
}

fn pdf_inflate(raw: &[u8]) -> Result<Vec<u8>, ()> {
    let mut decoder = Decompress::new(true);
    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let offset = decoder.total_in() as usize;
        let step = (MAX_PDF_STREAM_BYTES + 1 - out.len()).min(chunk.len());
        let status = decoder
            .decompress(&raw[offset..], &mut chunk[..step], FlushDecompress::None)
            .map_err(|_| ())?;
        let written = decoder.total_out() as usize - out.len();
        if out.len() + written > MAX_PDF_STREAM_BYTES {
            return Err(());
        }
        out.extend_from_slice(&chunk[..written]);
        if status == Status::StreamEnd {
            return Ok(out);
        }
        if written == 0 && offset == decoder.total_in() as usize {
            return Err(());
        }
    }
}

impl<'a> PdfStream<'a> {
    fn decode(&self) -> Result<Option<Cow<'a, [u8]>>, ()> {
        if self.raw.is_empty() || self.raw.len() > MAX_PDF_STREAM_BYTES {
            return Ok(None);
        }
        let mut filtered = false;
        let mut flate = false;
        for i in memchr_iter(b'/', self.dict) {
            let name = &self.dict[i + 1..];
            if let Some(rest) = name.strip_prefix(b"Subtype") {
                let kind = pdf_skip_space(rest);
                if pdf_word(kind, b"/Image") || pdf_word(kind, b"/Type1C") {
                    return Ok(None);
                }
            } else if pdf_word(name, b"Filter") {
                filtered = true;
                let value = pdf_skip_space(&name[b"Filter".len()..]);
                let first = value.strip_prefix(b"[").map_or(value, pdf_skip_space);
                flate |= pdf_word(first, b"/FlateDecode");
            }
        }
        if flate {
            let output = pdf_inflate(self.raw)?;
            Ok((!output.is_empty()).then_some(Cow::Owned(output)))
        } else if filtered {
            Ok(None)
        } else {
            Ok(Some(Cow::Borrowed(self.raw)))
        }
    }
}

fn pdf_is_word_byte(byte: &u8) -> bool {
    byte.is_ascii_alphanumeric() || *byte == b'_'
}

fn pdf_token(bytes: &[u8], marker: &[u8; 2]) -> Option<usize> {
    memchr_iter(marker[0], bytes).find(|&i| {
        bytes.get(i + 1) == Some(&marker[1])
            && (i == 0 || !pdf_is_word_byte(&bytes[i - 1]))
            && !bytes.get(i + 2).is_some_and(pdf_is_word_byte)
    })
}

fn pdf_literal_end(bytes: &[u8], metadata: bool) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                i += 1;
                if metadata && matches!(bytes.get(i), Some(b'\r' | b'\n')) {
                    return None;
                }
            }
            b'(' if metadata => return None,
            b'(' => depth += 1,
            b')' if depth == 0 => return Some(i),
            b')' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

fn pdf_literal(raw: &[u8], out: &mut String) {
    let mut bytes = raw.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(char::from(byte));
            continue;
        }
        let Some(escape) = bytes.next() else { break };
        match escape {
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'b' => out.push('\x08'),
            b'f' => out.push('\x0c'),
            b'\r' => {
                bytes.next_if_eq(&b'\n');
            }
            b'\n' => {}
            b'0'..=b'7' => {
                let mut value = escape - b'0';
                for _ in 0..2 {
                    let Some(digit) = bytes.next_if(|d| (b'0'..=b'7').contains(d)) else {
                        break;
                    };
                    value = (value << 3) | (digit - b'0');
                }
                out.push(char::from(value));
            }
            _ => out.push(char::from(escape)),
        }
    }
}

fn pdf_hex(raw: &[u8], out: &mut String) {
    let mut digits = raw.iter().copied().filter(|&b| !pdf_space(b));
    let mut bytes = std::iter::from_fn(|| {
        let high = char::from(digits.next()?).to_digit(16)?;
        let low = char::from(digits.next().unwrap_or(b'0')).to_digit(16)?;
        Some(((high << 4) | low) as u8)
    })
    .fuse();
    let prefix = [bytes.next(), bytes.next()];
    if prefix == [Some(0xfe), Some(0xff)] {
        let units = std::iter::from_fn(|| Some(u16::from_be_bytes([bytes.next()?, bytes.next()?])));
        out.extend(char::decode_utf16(units).map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER)));
    } else {
        out.extend(prefix.into_iter().flatten().chain(bytes).map(char::from));
    }
}

fn pdf_info_candidates(bytes: &[u8], key: &[u8]) -> Vec<String> {
    let needle = [b"/".as_slice(), key].concat();
    let mut text = None;
    let mut encoded = None;
    for offset in memmem::find_iter(bytes, &needle) {
        let field = pdf_skip_space(&bytes[offset + needle.len()..]);
        let Some((&opening, raw)) = field.split_first() else {
            break;
        };
        let raw = &raw[..raw.len().min(PDF_MAX_INFO_BYTES + 1)];
        match opening {
            b'(' if text.is_none() => {
                if let Some(end) = pdf_literal_end(raw, true) {
                    pdf_literal(&raw[..end], text.insert(String::new()));
                }
            }
            b'<' if encoded.is_none() => {
                if let Some(end) = raw
                    .iter()
                    .position(|&b| !b.is_ascii_hexdigit() && !pdf_space(b))
                    && end > 0
                    && raw[end] == b'>'
                {
                    pdf_hex(&raw[..end], encoded.insert(String::new()));
                }
            }
            _ => {}
        }
        if text.is_some() && encoded.is_some() {
            break;
        }
    }
    text.into_iter().chain(encoded).collect()
}

fn pdf_kerning_gap(after_minus: &[u8]) -> bool {
    let mut magnitude = 0u16;
    for &b in after_minus.iter().take(15) {
        if !b.is_ascii_digit() {
            break;
        }
        magnitude = magnitude * 10 + u16::from(b - b'0');
        if magnitude >= 180 {
            return true;
        }
    }
    false
}

fn pdf_line(mut block: &[u8]) -> String {
    let mut out = String::new();
    let mut array = String::new();
    let mut array_start = None;
    let mut has_parts = false;
    let mut hex_possible = true;
    while let Some((&ch, rest)) = block.split_first() {
        block = rest;
        match ch {
            b'[' if array_start.is_none() => {
                array_start = Some(out.len());
                array.clear();
                has_parts = false;
            }
            b']' => {
                let Some(start) = array_start.take() else {
                    continue;
                };
                out.truncate(start);
                let tail = pdf_skip_space(&rest[..rest.len().min(15)]);
                if has_parts
                    && tail.starts_with(b"TJ")
                    && !tail.get(2).is_some_and(pdf_is_word_byte)
                {
                    out.push_str(&array);
                    out.push(' ');
                }
            }
            b'-' if array_start.is_some() && has_parts && pdf_kerning_gap(rest) => array.push(' '),
            b'<' if rest.first() == Some(&b'<') => {}
            b'(' | b'<' => {
                let (end, lookahead) = if ch == b'(' {
                    let Some(end) = pdf_literal_end(rest, false) else {
                        break;
                    };
                    (end, 16)
                } else {
                    let Some(end) = hex_possible.then(|| memchr(b'>', rest)).flatten() else {
                        hex_possible = false;
                        array_start = None;
                        continue;
                    };
                    (end, 15)
                };
                block = &rest[end + 1..];
                let tail = pdf_skip_space(&block[..block.len().min(lookahead)]);
                let show = tail.starts_with(b"Tj") || matches!(tail.first(), Some(b'\'' | b'"'));
                let decode = |out: &mut String| {
                    if ch == b'(' {
                        pdf_literal(&rest[..end], out);
                    } else {
                        pdf_hex(&rest[..end], out);
                    }
                };
                if array_start.is_some() {
                    let start = array.len();
                    decode(&mut array);
                    has_parts = true;
                    if show {
                        out.push_str(&array[start..]);
                        out.push(' ');
                    }
                } else if show {
                    decode(&mut out);
                    out.push(' ');
                }
            }
            _ => {}
        }
    }
    out.pop();
    out
}

fn pdf_blank_line(line: &str) -> bool {
    line.chars()
        .all(|ch| is_js_whitespace(ch) || ch.is_control() || is_bidi_control(ch))
}

fn pdf_visit_lines(content: &[u8], mut visit: impl FnMut(String) -> bool) -> bool {
    let mut rest = content;
    while let Some(start) = pdf_token(rest, b"BT") {
        let block = &rest[start + 2..];
        let Some(end) = pdf_token(block, b"ET") else {
            break;
        };
        let text = pdf_line(&block[..end]);
        if !text.is_empty() && !visit(text) {
            return false;
        }
        rest = &block[end + 2..];
    }
    true
}

fn extract_pdf_preview(bytes: &[u8]) -> Option<Value> {
    if bytes.len() < 8 || (bytes.len() as u64) > PDF_PREVIEW_LIMIT {
        return None;
    }
    let header = pdf_header(bytes)?;
    let mut raw_pages: Vec<Vec<String>> = Vec::new();
    let mut truncated = header.page_count > MAX_PDF_PAGES as u32;
    let (title_cands, author_cands) = if header.encrypted {
        (Vec::new(), Vec::new())
    } else {
        let mut decode_left = PDF_DECODE_BUDGET;
        let mut text_left = PDF_TEXT_BUDGET;
        for (index, stream) in pdf_streams(bytes).enumerate() {
            if raw_pages.len() >= MAX_PDF_PAGES || decode_left == 0 || index >= MAX_PDF_STREAMS {
                truncated = true;
                break;
            }
            let decoded = match stream.decode() {
                Ok(None) => continue,
                Ok(Some(decoded)) => decoded,
                Err(()) => {
                    decode_left = decode_left.saturating_sub(MAX_PDF_STREAM_BYTES);
                    continue;
                }
            };
            let Some(left) = decode_left.checked_sub(decoded.len()) else {
                truncated = true;
                break;
            };
            decode_left = left;
            let mut lines = Vec::new();
            let complete = pdf_visit_lines(&decoded, |line| {
                if pdf_blank_line(&line) {
                    return true;
                }
                let Some(left) = text_left.checked_sub(line.len() + PDF_LINE_OVERHEAD) else {
                    return false;
                };
                text_left = left;
                lines.push(line);
                true
            });
            if !lines.is_empty() {
                raw_pages.push(lines);
            }
            if !complete {
                truncated = true;
                break;
            }
        }
        (
            pdf_info_candidates(bytes, b"Title"),
            pdf_info_candidates(bytes, b"Author"),
        )
    };

    let mut pages: Vec<Value> = Vec::new();
    let mut remaining_bytes = MAX_PDF_TEXT_BYTES;
    for blocks in raw_pages {
        let mut lines = Vec::new();
        for block in blocks {
            let cleaned = clean_text(&block, 4000);
            if !cleaned.is_empty() {
                lines.push(cleaned);
            }
        }
        let text = clean_text(&lines.join("\n"), 12_000);
        if text.is_empty() {
            continue;
        }
        let cost = text.len() + 16;
        if cost > remaining_bytes {
            truncated = true;
            break;
        }
        remaining_bytes -= cost;
        pages.push(json!({
            "number": pages.len() + 1,
            "text": text,
        }));
    }

    let pick_info = |cands: Vec<String>| -> Option<String> {
        for cand in cands {
            let val = clean_text(&cand, 256);
            if !val.is_empty() {
                return Some(val);
            }
        }
        None
    };

    let page_count = (header.page_count as usize).max(pages.len());
    Some(json!({
        "kind": "pdf",
        "mimeType": "application/pdf",
        "size": bytes.len(),
        "version": header.version,
        "title": pick_info(title_cands),
        "author": pick_info(author_cands),
        "pageCount": page_count,
        "pages": pages,
        "encrypted": header.encrypted,
        "truncated": truncated,
    }))
}

// ---------------------------------------------------------------------------
// Bounded pure-Rust ZIP reader & Office (DOCX/XLSX/PPTX) extractors
// ---------------------------------------------------------------------------

struct ZipEntryMeta {
    name: String,
    compression: u16,
    compressed_size: usize,
    local_header_offset: usize,
}

fn find_zip_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < 22 {
        return None;
    }
    let mut pos = tail.len() - 22;
    loop {
        if &tail[pos..pos + 4] == b"PK\x05\x06" {
            let comment_len = usize::from(read_le_u16(tail, pos + 20)?);
            if pos + 22 + comment_len == tail.len() {
                return Some(pos);
            }
        }
        if pos == 0 {
            return None;
        }
        pos -= 1;
    }
}

fn parse_zip_directory(directory: &[u8], count: usize) -> Option<Vec<ZipEntryMeta>> {
    let mut entries = Vec::with_capacity(count.min(1024));
    let mut at = 0usize;
    for _ in 0..count {
        if at + 46 > directory.len() || &directory[at..at + 4] != b"PK\x01\x02" {
            return None;
        }
        let compression = read_le_u16(directory, at + 10)?;
        let compressed_size = read_le_u32(directory, at + 20)? as usize;
        let name_len = usize::from(read_le_u16(directory, at + 28)?);
        let extra_len = usize::from(read_le_u16(directory, at + 30)?);
        let comment_len = usize::from(read_le_u16(directory, at + 32)?);
        let local_header_offset = read_le_u32(directory, at + 42)? as usize;
        let next = at
            .checked_add(46)?
            .checked_add(name_len)?
            .checked_add(extra_len)?
            .checked_add(comment_len)?;
        if next > directory.len() {
            return None;
        }
        let name = String::from_utf8_lossy(&directory[at + 46..at + 46 + name_len]).into_owned();
        entries.push(ZipEntryMeta {
            name,
            compression,
            compressed_size,
            local_header_offset,
        });
        at = next;
    }
    Some(entries)
}

fn zip_has_entry_from_handle(file: &File, size: u64, required: &str) -> bool {
    let tail_len = size.min(ZIP_END_SEARCH_BYTES as u64) as usize;
    let Ok(tail) = read_bytes_at(file, size - tail_len as u64, tail_len) else {
        return false;
    };
    let Some(eocd) = find_zip_eocd(&tail) else {
        return false;
    };
    let Some(count) = read_le_u16(&tail, eocd + 10) else {
        return false;
    };
    let Some(dir_len) = read_le_u32(&tail, eocd + 12) else {
        return false;
    };
    let Some(dir_off) = read_le_u32(&tail, eocd + 16) else {
        return false;
    };
    if count == 0xffff || dir_len == 0xffff_ffff || dir_off == 0xffff_ffff {
        return false;
    }
    if (dir_len as usize) > ZIP_DIRECTORY_MAX_BYTES
        || u64::from(dir_off) + u64::from(dir_len) > size
    {
        return false;
    }
    let Ok(dir_bytes) = read_bytes_at(file, u64::from(dir_off), dir_len as usize) else {
        return false;
    };
    let Some(entries) = parse_zip_directory(&dir_bytes, usize::from(count)) else {
        return false;
    };
    entries.iter().any(|e| e.name == required)
}

struct ZipArchive<'a> {
    bytes: &'a [u8],
    entries: Vec<ZipEntryMeta>,
}

impl<'a> ZipArchive<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < 22 || &bytes[..4] != b"PK\x03\x04" {
            return None;
        }
        let tail_start = bytes.len().saturating_sub(ZIP_END_SEARCH_BYTES);
        let tail = &bytes[tail_start..];
        let eocd = find_zip_eocd(tail)?;
        let count = read_le_u16(tail, eocd + 10)?;
        let dir_len = read_le_u32(tail, eocd + 12)?;
        let dir_off = read_le_u32(tail, eocd + 16)?;
        if count == 0xffff || dir_len == 0xffff_ffff || dir_off == 0xffff_ffff {
            return None;
        }
        let dir_off = dir_off as usize;
        let dir_len = dir_len as usize;
        if dir_len > ZIP_DIRECTORY_MAX_BYTES || dir_off.checked_add(dir_len)? > bytes.len() {
            return None;
        }
        let entries = parse_zip_directory(&bytes[dir_off..dir_off + dir_len], usize::from(count))?;
        Some(Self { bytes, entries })
    }

    fn read_xml(&self, name: &str) -> Result<Option<String>, &'static str> {
        let Some(entry) = self
            .entries
            .iter()
            .find(|e| e.name == name || e.name.eq_ignore_ascii_case(name))
        else {
            return Ok(None);
        };
        let off = entry.local_header_offset;
        if off + 30 > self.bytes.len() || &self.bytes[off..off + 4] != b"PK\x03\x04" {
            return Ok(None);
        }
        let Some(name_len) = read_le_u16(self.bytes, off + 26).map(usize::from) else {
            return Ok(None);
        };
        let Some(extra_len) = read_le_u16(self.bytes, off + 28).map(usize::from) else {
            return Ok(None);
        };
        let Some(data_start) = off
            .checked_add(30)
            .and_then(|v| v.checked_add(name_len))
            .and_then(|v| v.checked_add(extra_len))
        else {
            return Ok(None);
        };
        let Some(data_end) = data_start.checked_add(entry.compressed_size) else {
            return Ok(None);
        };
        if data_end > self.bytes.len() {
            return Ok(None);
        }
        let raw = &self.bytes[data_start..data_end];
        let inflated = match entry.compression {
            0 => raw[..raw.len().min(MAX_XML_ENTRY_BYTES)].to_vec(),
            8 => {
                let mut decoder = DeflateDecoder::new(raw);
                let mut out = Vec::new();
                let mut limited = (&mut decoder).take(MAX_XML_ENTRY_BYTES as u64);
                if limited.read_to_end(&mut out).is_err() {
                    return Ok(None);
                }
                out
            }
            93 => {
                let Ok(mut decoder) = zstd::stream::read::Decoder::new(raw) else {
                    return Ok(None);
                };
                let mut out = Vec::new();
                let mut limited = (&mut decoder).take(MAX_XML_ENTRY_BYTES as u64);
                if limited.read_to_end(&mut out).is_err() {
                    return Ok(None);
                }
                out
            }
            _ => return Ok(None),
        };
        Ok(Some(String::from_utf8_lossy(&inflated).into_owned()))
    }
}

/// Finds non-overlapping `<tag ...>...</tag>` blocks (handles simple non-nested XML tags).
fn find_xml_elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = xml[pos..].find(&open_prefix) {
        let start = pos + rel;
        let after = start + open_prefix.len();
        let next_byte = xml.as_bytes().get(after).copied();
        if !matches!(next_byte, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/')) {
            pos = after;
            continue;
        }
        let Some(tag_end_rel) = xml[after..].find('>') else {
            break;
        };
        let tag_end = after + tag_end_rel;
        if tag_end > start && xml.as_bytes()[tag_end - 1] == b'/' {
            pos = tag_end + 1;
            continue;
        }
        let Some(close_rel) = xml[tag_end + 1..].find(&close_tag) else {
            break;
        };
        let end = tag_end + 1 + close_rel + close_tag.len();
        out.push(&xml[start..end]);
        pos = end;
    }
    out
}

fn xml_inner_of<'a>(element: &'a str, tag: &str) -> &'a str {
    let close_tag = format!("</{tag}>");
    let Some(open_end) = element.find('>') else {
        return "";
    };
    let rest = &element[open_end + 1..];
    rest.strip_suffix(&close_tag).unwrap_or(rest)
}

fn xml_attr_value<'a>(tag_text: &'a str, attr: &str) -> Option<&'a str> {
    let needle_dq = format!("{attr}=\"");
    if let Some(pos) = tag_text.find(&needle_dq) {
        let start = pos + needle_dq.len();
        let end = tag_text[start..].find('"')?;
        return Some(&tag_text[start..start + end]);
    }
    let needle_sq = format!("{attr}='");
    if let Some(pos) = tag_text.find(&needle_sq) {
        let start = pos + needle_sq.len();
        let end = tag_text[start..].find('\'')?;
        return Some(&tag_text[start..start + end]);
    }
    None
}

fn extract_word_runs(fragment: &str) -> String {
    let mut parts = String::new();
    let mut pos = 0usize;
    let bytes = fragment.as_bytes();
    while pos < bytes.len() {
        let Some(rel) = memchr(b'<', &bytes[pos..]) else {
            break;
        };
        let start = pos + rel;
        let rest = &fragment[start..];
        if rest.starts_with("<w:t")
            && matches!(
                rest.as_bytes().get(4),
                Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')
            )
            && let Some(gt) = rest.find('>')
        {
            if gt > 0 && rest.as_bytes()[gt - 1] == b'/' {
                pos = start + gt + 1;
                continue;
            }
            if let Some(close) = rest[gt + 1..].find("</w:t>") {
                parts.push_str(&decode_xml_entities(&rest[gt + 1..gt + 1 + close]));
                pos = start + gt + 1 + close + 6;
                continue;
            }
        } else if rest.starts_with("<w:tab")
            && matches!(rest.as_bytes().get(6), Some(b'/' | b' ' | b'>'))
            && let Some(gt) = rest.find('>')
        {
            parts.push('\t');
            pos = start + gt + 1;
            continue;
        } else if (rest.starts_with("<w:br") || rest.starts_with("<w:cr"))
            && matches!(rest.as_bytes().get(5), Some(b'/' | b' ' | b'>'))
            && let Some(gt) = rest.find('>')
        {
            parts.push('\n');
            pos = start + gt + 1;
            continue;
        }
        pos = start + 1;
    }
    parts
}

fn heading_level_of_style(p_xml: &str) -> u32 {
    let Some(pos) = p_xml.find("<w:pStyle") else {
        return 0;
    };
    let Some(end) = p_xml[pos..].find('>') else {
        return 0;
    };
    let tag = &p_xml[pos..pos + end + 1];
    let Some(val) = xml_attr_value(tag, "w:val").map(str::trim) else {
        return 0;
    };
    if val.eq_ignore_ascii_case("title") {
        return 1;
    }
    if val.eq_ignore_ascii_case("subtitle") {
        return 2;
    }
    let lower = val.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("heading")
        .or_else(|| val.strip_prefix("标题"));
    if let Some(r) = rest {
        let trimmed = r.trim();
        if trimmed.len() == 1
            && let Some(d) = trimmed.chars().next().and_then(|c| c.to_digit(10))
            && (1..=6).contains(&d)
        {
            return d;
        }
    }
    0
}

fn extract_docx_preview(bytes: &[u8]) -> Result<Option<Value>, &'static str> {
    if bytes.len() < 4 || &bytes[..2] != b"PK" {
        return Ok(None);
    }
    let Some(zip) = ZipArchive::parse(bytes) else {
        return Ok(None);
    };
    let doc_xml = zip.read_xml("word/document.xml")?;
    let mut blocks: Vec<Value> = Vec::new();
    let mut tables: Vec<Vec<Vec<String>>> = Vec::new();
    let mut headings = 0usize;
    let mut table_count = 0usize;
    let mut remaining_bytes = MAX_OFFICE_TEXT_BYTES as isize;
    let mut truncated = false;

    if let Some(xml) = doc_xml.as_deref() {
        let body = find_xml_elements(xml, "w:body")
            .into_iter()
            .next()
            .map(|el| xml_inner_of(el, "w:body"))
            .unwrap_or(xml);

        // Extract top-level tables and build a body string without tables.
        let mut without_tables = String::with_capacity(body.len());
        let mut cursor = 0usize;
        for tbl_xml in find_xml_elements(body, "w:tbl") {
            let offset = (tbl_xml.as_ptr() as usize) - (body.as_ptr() as usize);
            without_tables.push_str(&body[cursor..offset]);
            cursor = offset + tbl_xml.len();

            table_count += 1;
            if tables.len() < MAX_DOCX_TABLES && remaining_bytes > 0 {
                let mut rows: Vec<Vec<String>> = Vec::new();
                for tr_xml in find_xml_elements(tbl_xml, "w:tr") {
                    if rows.len() >= MAX_DOCX_TABLE_ROWS {
                        truncated = true;
                        break;
                    }
                    let mut cells: Vec<String> = Vec::new();
                    for tc_xml in find_xml_elements(tr_xml, "w:tc") {
                        if cells.len() >= MAX_DOCX_TABLE_COLS {
                            truncated = true;
                            break;
                        }
                        let cell_text = clean_text(&extract_word_runs(tc_xml), 400);
                        remaining_bytes -= (cell_text.len() + 4) as isize;
                        cells.push(cell_text);
                        if remaining_bytes <= 0 {
                            truncated = true;
                            break;
                        }
                    }
                    if !cells.is_empty() {
                        rows.push(cells);
                    }
                    if remaining_bytes <= 0 {
                        break;
                    }
                }
                if !rows.is_empty() {
                    tables.push(rows);
                }
            } else {
                truncated = true;
            }
        }
        without_tables.push_str(&body[cursor..]);

        for p_xml in find_xml_elements(&without_tables, "w:p") {
            let text = clean_text(&extract_word_runs(p_xml), 4000);
            if text.is_empty() {
                continue;
            }
            let cost = (text.len() + 16) as isize;
            if blocks.len() >= MAX_DOCX_BLOCKS || cost > remaining_bytes {
                truncated = true;
                break;
            }
            remaining_bytes -= cost;
            let heading = heading_level_of_style(p_xml);
            if heading > 0 {
                headings += 1;
            }
            blocks.push(json!({ "heading": heading, "text": text }));
        }
    }

    if blocks.is_empty()
        && tables.is_empty()
        && let Some(ref doc_xml) = doc_xml
    {
        // Fallback scan for raw `<w:t>` text runs when paragraphs are nested in non-standard containers.
        let raw_text = extract_word_runs(doc_xml);
        for line in raw_text.split('\n') {
            let text = clean_text(line, 4000);
            if text.is_empty() {
                continue;
            }
            let cost = (text.len() + 16) as isize;
            if blocks.len() >= MAX_DOCX_BLOCKS || cost > remaining_bytes {
                truncated = true;
                break;
            }
            remaining_bytes -= cost;
            blocks.push(json!({ "heading": 0, "text": text }));
        }
    }

    Ok(Some(json!({
        "kind": "office",
        "format": "docx",
        "mimeType": DOCX_TYPE,
        "size": bytes.len(),
        "blocks": blocks,
        "tables": tables,
        "headings": headings,
        "tableCount": table_count,
        "truncated": truncated,
    })))
}

fn extract_drawing_text_blocks(xml: &str) -> (Option<String>, Vec<String>) {
    let mut title: Option<String> = None;
    let mut blocks: Vec<String> = Vec::new();
    for shape in find_xml_elements(xml, "p:sp") {
        let is_title = shape.find("<p:ph").is_some_and(|p| {
            shape[p..].find('>').is_some_and(|e| {
                xml_attr_value(&shape[p..p + e + 1], "type").is_some_and(|t| {
                    t.eq_ignore_ascii_case("title") || t.eq_ignore_ascii_case("ctrTitle")
                })
            })
        });
        let mut paragraphs: Vec<String> = Vec::new();
        for p_xml in find_xml_elements(shape, "a:p") {
            let mut runs = String::new();
            for t_xml in find_xml_elements(p_xml, "a:t") {
                runs.push_str(&decode_xml_entities(xml_inner_of(t_xml, "a:t")));
            }
            let line = clean_text(&runs, 2000);
            if !line.is_empty() {
                paragraphs.push(line);
            }
        }
        if paragraphs.is_empty() {
            continue;
        }
        if is_title && title.is_none() {
            title = Some(paragraphs.join(" "));
        } else {
            for p in paragraphs {
                if blocks.len() >= MAX_PPTX_BLOCKS_PER_SLIDE {
                    break;
                }
                blocks.push(p);
            }
        }
    }
    if title.is_none() && blocks.is_empty() {
        for t_xml in find_xml_elements(xml, "a:t") {
            let t = clean_text(&decode_xml_entities(xml_inner_of(t_xml, "a:t")), 1000);
            if !t.is_empty() {
                blocks.push(t);
            }
            if blocks.len() >= MAX_PPTX_BLOCKS_PER_SLIDE {
                break;
            }
        }
    }
    (title, blocks)
}

fn parse_slide_number(path: &str) -> Option<u32> {
    let lower = path.to_ascii_lowercase();
    let rest = lower.strip_prefix("ppt/slides/slide")?;
    let num_str = rest.strip_suffix(".xml")?;
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    num_str.parse::<u32>().ok()
}

fn extract_pptx_preview(bytes: &[u8]) -> Result<Option<Value>, &'static str> {
    if bytes.len() < 4 || &bytes[..2] != b"PK" {
        return Ok(None);
    }
    let Some(zip) = ZipArchive::parse(bytes) else {
        return Ok(None);
    };
    let mut slide_entries: Vec<(u32, String)> = zip
        .entries
        .iter()
        .filter_map(|e| parse_slide_number(&e.name).map(|num| (num, e.name.clone())))
        .collect();
    slide_entries.sort_by_key(|(num, _)| *num);

    let total_slides = slide_entries.len();
    let mut slides: Vec<Value> = Vec::new();
    let mut remaining_bytes = MAX_OFFICE_TEXT_BYTES as isize;
    let mut truncated = total_slides > MAX_PPTX_SLIDES;

    for (num, slide_path) in slide_entries.into_iter().take(MAX_PPTX_SLIDES) {
        let Some(xml) = zip.read_xml(&slide_path)? else {
            continue;
        };
        let (title, blocks) = extract_drawing_text_blocks(&xml);
        let mut notes: Option<String> = None;
        let rels_path = format!("ppt/slides/_rels/slide{num}.xml.rels");
        if let Some(rels_xml) = zip.read_xml(&rels_path)?
            && let Some(pos) = rels_xml.find("../notesSlides/notesSlide")
        {
            let tail = &rels_xml[pos + "../notesSlides/".len()..];
            if let Some(end) = tail.find('"').or_else(|| tail.find('\'')) {
                let target_name = &tail[..end];
                if target_name.ends_with(".xml")
                    && !target_name.contains(['/', '\\'])
                    && let Some(note_xml) =
                        zip.read_xml(&format!("ppt/notesSlides/{target_name}"))?
                {
                    let (note_title, note_blocks) = extract_drawing_text_blocks(&note_xml);
                    let num_str = num.to_string();
                    let note_lines: Vec<String> = note_title
                        .into_iter()
                        .chain(note_blocks)
                        .filter(|line| line != &num_str)
                        .collect();
                    let joined = clean_text(&note_lines.join("\n"), 2000);
                    if !joined.is_empty() {
                        notes = Some(joined);
                    }
                }
            }
        }
        let cost = (title.as_ref().map_or(0, String::len)
            + blocks.iter().map(|b| b.len() + 8).sum::<usize>()
            + notes.as_ref().map_or(0, String::len)) as isize;
        if cost > remaining_bytes && !slides.is_empty() {
            truncated = true;
            break;
        }
        remaining_bytes -= cost;
        slides.push(json!({
            "index": slides.len() + 1,
            "title": title,
            "blocks": blocks,
            "notes": notes,
        }));
    }

    Ok(Some(json!({
        "kind": "office",
        "format": "pptx",
        "mimeType": PPTX_TYPE,
        "size": bytes.len(),
        "slides": slides,
        "totalSlides": total_slides,
        "truncated": truncated,
    })))
}

fn parse_cell_col_index(cell_ref: &str) -> Option<usize> {
    let mut col = 0usize;
    let mut saw_letter = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            saw_letter = true;
            let val = usize::from(b.to_ascii_uppercase() - b'A') + 1;
            col = col.checked_mul(26)?.checked_add(val)?;
        } else {
            break;
        }
    }
    saw_letter.then_some(col)
}

fn parse_xlsx_shared_strings(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    for si in find_xml_elements(xml, "si") {
        let mut text = String::new();
        for t in find_xml_elements(si, "t") {
            text.push_str(&decode_xml_entities(xml_inner_of(t, "t")));
        }
        out.push(text);
    }
    out
}

fn parse_xlsx_rels(xml: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut pos = 0usize;
    while let Some(rel) = xml[pos..].find("<Relationship") {
        let start = pos + rel;
        let Some(gt) = xml[start..].find('>') else {
            break;
        };
        let tag = &xml[start..start + gt + 1];
        if let (Some(id), Some(target)) = (xml_attr_value(tag, "Id"), xml_attr_value(tag, "Target"))
        {
            let clean_target = target.trim_start_matches('/').to_owned();
            let resolved = if clean_target.starts_with("xl/") {
                clean_target
            } else {
                format!("xl/{clean_target}")
            };
            map.insert(id.to_owned(), resolved);
        }
        pos = start + gt + 1;
    }
    map
}

fn parse_xlsx_workbook_sheets(xml: &str, rels: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut idx = 0usize;
    while let Some(rel) = xml[pos..].find("<sheet") {
        let start = pos + rel;
        let after = start + 6;
        if !matches!(
            xml.as_bytes().get(after),
            Some(b' ' | b'\t' | b'\r' | b'\n')
        ) {
            pos = after;
            continue;
        }
        let Some(gt) = xml[start..].find('>') else {
            break;
        };
        let tag = &xml[start..start + gt + 1];
        idx += 1;
        let name = xml_attr_value(tag, "name")
            .map(decode_xml_entities)
            .unwrap_or_else(|| format!("Sheet {idx}"));
        let target = xml_attr_value(tag, "r:id")
            .and_then(|rid| rels.get(rid).cloned())
            .unwrap_or_else(|| format!("xl/worksheets/sheet{idx}.xml"));
        out.push((name, target));
        pos = start + gt + 1;
    }
    out
}

fn extract_xlsx_cell_value(cell_xml: &str, shared_strings: &[String]) -> String {
    let open_end = cell_xml.find('>').unwrap_or(cell_xml.len());
    let open_tag = &cell_xml[..open_end];
    let cell_type = xml_attr_value(open_tag, "t").unwrap_or("");

    let v_text = find_xml_elements(cell_xml, "v")
        .into_iter()
        .next()
        .map(|el| decode_xml_entities(xml_inner_of(el, "v")));

    match cell_type {
        "s" => v_text
            .as_deref()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .and_then(|idx| shared_strings.get(idx))
            .map(|s| clean_text(s, 300))
            .unwrap_or_default(),
        "inlineStr" => {
            let mut text = String::new();
            for t in find_xml_elements(cell_xml, "t") {
                text.push_str(&decode_xml_entities(xml_inner_of(t, "t")));
            }
            clean_text(&text, 300)
        }
        "b" => match v_text.as_deref().map(str::trim) {
            Some("1") => "true".to_owned(),
            Some("0") => "false".to_owned(),
            _ => String::new(),
        },
        "e" => v_text
            .as_deref()
            .map(|s| clean_text(s, 64))
            .unwrap_or_default(),
        "str" => v_text
            .as_deref()
            .map(|s| clean_text(s, 300))
            .unwrap_or_default(),
        _ => {
            if let Some(val) = v_text {
                return clean_text(&val, 300);
            }
            if let Some(f_el) = find_xml_elements(cell_xml, "f").into_iter().next() {
                let formula = decode_xml_entities(xml_inner_of(f_el, "f"));
                if !formula.is_empty() {
                    return clean_text(&format!("={formula}"), 300);
                }
            }
            String::new()
        }
    }
}

fn extract_xlsx_preview(bytes: &[u8]) -> Result<Option<Value>, &'static str> {
    if bytes.len() < 4 || &bytes[..2] != b"PK" {
        return Ok(None);
    }
    let Some(zip) = ZipArchive::parse(bytes) else {
        return Ok(None);
    };
    let Some(workbook_xml) = zip.read_xml("xl/workbook.xml")? else {
        return Ok(None);
    };
    let rels = zip
        .read_xml("xl/_rels/workbook.xml.rels")?
        .map(|xml| parse_xlsx_rels(&xml))
        .unwrap_or_default();
    let shared_strings = zip
        .read_xml("xl/sharedStrings.xml")?
        .map(|xml| parse_xlsx_shared_strings(&xml))
        .unwrap_or_default();

    let sheet_defs = parse_xlsx_workbook_sheets(&workbook_xml, &rels);
    if sheet_defs.is_empty() {
        return Ok(None);
    }

    let mut sheets: Vec<Value> = Vec::new();
    let mut remaining_bytes = MAX_OFFICE_TEXT_BYTES as isize;
    let mut truncated = sheet_defs.len() > MAX_XLSX_SHEETS;

    for (raw_name, target_path) in sheet_defs.into_iter().take(MAX_XLSX_SHEETS) {
        let Some(sheet_xml) = zip.read_xml(&target_path)? else {
            continue;
        };
        let mut parsed_rows: HashMap<usize, HashMap<usize, String>> = HashMap::new();
        let mut total_rows = 0usize;
        let mut total_cols = 0usize;
        let mut row_seq = 0usize;

        for row_xml in find_xml_elements(&sheet_xml, "row") {
            let open_end = row_xml.find('>').unwrap_or(row_xml.len());
            row_seq = xml_attr_value(&row_xml[..open_end], "r")
                .and_then(|r| r.parse::<usize>().ok())
                .unwrap_or(row_seq + 1);
            total_rows = total_rows.max(row_seq);
            let mut col_seq = 0usize;
            for cell_xml in find_xml_elements(row_xml, "c") {
                let c_open_end = cell_xml.find('>').unwrap_or(cell_xml.len());
                col_seq = xml_attr_value(&cell_xml[..c_open_end], "r")
                    .and_then(parse_cell_col_index)
                    .unwrap_or(col_seq + 1);
                total_cols = total_cols.max(col_seq);
                if row_seq <= MAX_XLSX_ROWS && col_seq <= MAX_XLSX_COLS {
                    let text = extract_xlsx_cell_value(cell_xml, &shared_strings);
                    if !text.is_empty() {
                        parsed_rows
                            .entry(row_seq)
                            .or_default()
                            .insert(col_seq, text);
                    }
                }
            }
        }

        let max_r = total_rows.min(MAX_XLSX_ROWS);
        let max_c = total_cols.min(MAX_XLSX_COLS);
        let mut sheet_truncated = total_rows > MAX_XLSX_ROWS || total_cols > MAX_XLSX_COLS;
        let mut rows: Vec<Vec<String>> = Vec::new();
        for r in 1..=max_r {
            let row_map = parsed_rows.get(&r);
            let mut cells = Vec::with_capacity(max_c);
            let mut has_value = false;
            for c in 1..=max_c {
                let text = row_map.and_then(|m| m.get(&c)).cloned().unwrap_or_default();
                if !text.is_empty() {
                    has_value = true;
                }
                remaining_bytes -= (text.len() + 2) as isize;
                cells.push(text);
            }
            if has_value || !rows.is_empty() {
                rows.push(cells);
            }
            if remaining_bytes <= 0 {
                sheet_truncated = true;
                truncated = true;
                break;
            }
        }
        while rows
            .last()
            .is_some_and(|row| row.iter().all(String::is_empty))
        {
            rows.pop();
        }
        let clean_name = clean_text(&raw_name, 120);
        let name = if clean_name.is_empty() {
            format!("Sheet {}", sheets.len() + 1)
        } else {
            clean_name
        };
        sheets.push(json!({
            "name": name,
            "rows": rows,
            "totalRows": total_rows,
            "totalCols": total_cols,
            "truncated": sheet_truncated,
        }));
        if remaining_bytes <= 0 {
            break;
        }
    }

    Ok(Some(json!({
        "kind": "office",
        "format": "xlsx",
        "mimeType": XLSX_TYPE,
        "size": bytes.len(),
        "sheets": sheets,
        "truncated": truncated,
    })))
}

fn extract_office_preview(mime: &str, bytes: &[u8]) -> Result<Option<Value>, &'static str> {
    if (bytes.len() as u64) > OFFICE_PREVIEW_LIMIT {
        return Ok(None);
    }
    match mime {
        DOCX_TYPE => extract_docx_preview(bytes),
        XLSX_TYPE => extract_xlsx_preview(bytes),
        PPTX_TYPE => extract_pptx_preview(bytes),
        _ => Ok(None),
    }
}

/// Inspects a verified regular file for `mediaOpen` (image, audio, or video; documents are not
/// granted by thread media references). Returns `Ok(None)` when the file is not recognized media,
/// or `Ok(Some((grant, optional_inline_preview)))` matching `live-files.ts::case 'mediaOpen'`.
pub(super) fn inspect_media_open_file(
    real: &Path,
    file_name: &str,
    can_load_inline: bool,
) -> Result<Option<(Value, Option<Value>)>, &'static str> {
    let Some(nominated) = nominate_media_kind(file_name) else {
        return Ok(None);
    };
    // `media.open` passes `documents = false` (documents are Files-pane-only).
    if nominated == MediaKind::Document {
        return Ok(None);
    }
    let (mut file, meta) = match open_verified_regular_file(real) {
        Ok(pair) => pair,
        Err("is_directory") => return Ok(None),
        Err(code) => return Err(code),
    };
    let size = meta.len();
    let head_len = size.min(MEDIA_HEAD_BYTES as u64);
    let (head, _) = read_bounded(&mut file, head_len)?;
    let Some(media) = detect_media(&file, size, &head, file_name, nominated) else {
        return Ok(None);
    };
    let grant_dims = if media.kind == MediaKind::Image {
        pixel_size(media.mime_type, &head)
    } else {
        None
    };

    let mut grant = Map::new();
    grant.insert("kind".to_owned(), json!(media.kind.as_str()));
    grant.insert("mimeType".to_owned(), json!(media.mime_type));
    grant.insert("size".to_owned(), json!(size));
    if let (Some(w), Some(h)) = grant_dims
        .map(|(w, h)| (Some(w), Some(h)))
        .unwrap_or((None, None))
    {
        grant.insert("width".to_owned(), json!(w));
        grant.insert("height".to_owned(), json!(h));
    }
    grant.insert("tooLarge".to_owned(), json!(false));

    let preview = if can_load_inline {
        build_media_open_inline_preview(real, media, size, grant_dims)
    } else {
        None
    };

    Ok(Some((Value::Object(grant), preview)))
}

fn build_media_open_inline_preview(
    real: &Path,
    media: DetectedMedia,
    size: u64,
    grant_dims: Option<(u32, u32)>,
) -> Option<Value> {
    match media.kind {
        MediaKind::Image => {
            let is_inline = matches!(
                media.mime_type,
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            );
            if !is_inline || size > IMAGE_PREVIEW_LIMIT {
                return None;
            }
            let (mut file, meta) = open_verified_regular_file(real).ok()?;
            if meta.len() > IMAGE_PREVIEW_LIMIT {
                return None;
            }
            let (bytes, exceeded) = read_bounded(&mut file, IMAGE_PREVIEW_LIMIT).ok()?;
            if exceeded {
                return None;
            }
            if detect_image_mime(&bytes) != Some(media.mime_type) {
                return None;
            }
            match inspect_image_bytes(media.mime_type, &bytes) {
                InspectedImage::Ok { width, height } => Some(json!({
                    "kind": "image",
                    "mimeType": media.mime_type,
                    "size": bytes.len(),
                    "width": width,
                    "height": height,
                    "data": BASE64_STANDARD.encode(&bytes),
                })),
                _ => None,
            }
        }
        MediaKind::Audio => {
            if !is_playable_audio_type(media.mime_type) || size > AUDIO_PREVIEW_LIMIT {
                return None;
            }
            let (mut file, meta) = open_verified_regular_file(real).ok()?;
            if meta.len() > AUDIO_PREVIEW_LIMIT {
                return None;
            }
            let (bytes, exceeded) = read_bounded(&mut file, AUDIO_PREVIEW_LIMIT).ok()?;
            if exceeded {
                return None;
            }
            Some(json!({
                "kind": "audio",
                "mimeType": media.mime_type,
                "size": bytes.len(),
                "data": BASE64_STANDARD.encode(&bytes),
            }))
        }
        MediaKind::Video => {
            let container = match media.mime_type {
                "video/quicktime" => "MOV",
                "video/webm" => "WebM",
                "video/x-matroska" => "MKV",
                _ => "MP4",
            };
            let (head, tail) = read_verified_head_tail(real, size).unwrap_or_default();
            let meta = if matches!(media.mime_type, "video/webm" | "video/x-matroska") {
                inspect_webm_like(&head)
            } else {
                inspect_mp4_like(&head, &tail)
            };
            let width = meta.width.or(grant_dims.map(|(w, _)| w));
            let height = meta.height.or(grant_dims.map(|(_, h)| h));
            let mut out = Map::new();
            out.insert("kind".to_owned(), json!("video"));
            out.insert("mimeType".to_owned(), json!(media.mime_type));
            out.insert("size".to_owned(), json!(size));
            if let (Some(w), Some(h)) = (width, height) {
                out.insert("width".to_owned(), json!(w));
                out.insert("height".to_owned(), json!(h));
            }
            if let Some(duration) = meta.duration_ms {
                out.insert("durationMs".to_owned(), json!(duration));
            }
            if let Some(vc) = meta.video_codec {
                out.insert("videoCodec".to_owned(), json!(vc));
            }
            if let Some(ac) = meta.audio_codec {
                out.insert("audioCodec".to_owned(), json!(ac));
            }
            out.insert("container".to_owned(), json!(container));
            Some(Value::Object(out))
        }
        MediaKind::Document => None,
    }
}

fn read_verified_head_tail(real: &Path, size: u64) -> Option<(Vec<u8>, Vec<u8>)> {
    let (file, meta) = open_verified_regular_file(real).ok()?;
    let actual_size = meta.len().min(size);
    let head_len = (actual_size as usize).min(VIDEO_PROBE_CHUNK_BYTES);
    let head = read_bytes_at(&file, 0, head_len).ok()?;
    let tail = if actual_size > VIDEO_PROBE_CHUNK_BYTES as u64 {
        let tail_start = actual_size - VIDEO_PROBE_CHUNK_BYTES as u64;
        read_bytes_at(&file, tail_start, VIDEO_PROBE_CHUNK_BYTES).ok()?
    } else {
        Vec::new()
    };
    Some((head, tail))
}
