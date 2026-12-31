//! Stateful local `files.viewerPart` streaming transfer for `desktop::files`.
//!
//! Mirrors `FilesService::viewerPart` / `readProjectPreviewBytes` in
//! `native/desktop/preview/live-files.ts`, media signature detection in
//! `src/agent-host/media.ts`, and the GPUI transfer validator in
//! `native/desktop/src/files_live/viewer.rs`.
//!
//! At most one in-memory viewer stream is active at a time, bound strictly to
//! `(row_id, session, project, target_root, path, stream_uuid, offset)` with a
//! 30-second sliding TTL. All file reads enforce segment-by-segment symlink and
//! reparse-point rejection, sensitive-file denial, magic-byte sniffing, size
//! ceilings (25 MB PDF / 128 MiB audio & video), and TOCTOU size/mtime checks.

use std::fs::{File, Metadata, OpenOptions};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Map, Value, json};

use super::roots;
use super::{
    MEDIA_HEAD_BYTES, check_optional_fields, is_gone_error, is_sensitive_file,
    is_symlink_or_reparse, path_key, require_safe_path, resolve_strict, validate_root,
};

// One reply must fit the 1 MiB web surface message after base64 encoding.
const VIEWER_PART_BYTES: usize = 512 * 1024;
const PDF_PREVIEW_LIMIT: u64 = 25_000_000;
const PLAYER_LIMIT: u64 = 128 * 1024 * 1024;
const PDF_SIGNATURE_BYTES: usize = 1024;
const VIEWER_TTL: Duration = Duration::from_secs(30);

#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

struct ActiveViewer {
    row_id: usize,
    session: Option<String>,
    project: String,
    root: String,
    project_key: String,
    root_key: String,
    path: String,
    stream: String,
    mime_type: &'static str,
    bytes: Vec<u8>,
    offset: u64,
    expires_at: Instant,
}

/// Ephemeral single-slot state for `files.viewerPart` streaming transfers.
#[derive(Default)]
pub(super) struct ViewerStore {
    active: Option<ActiveViewer>,
}

impl ViewerStore {
    pub(super) fn detach(&mut self, row_id: usize) {
        if self.active.as_ref().is_some_and(|v| v.row_id == row_id) {
            self.active = None;
        }
    }

    pub(super) fn clear(&mut self) {
        self.active = None;
    }

    pub(super) fn take_resume(&mut self, now: Instant, unix_ms: u64) -> Option<Value> {
        let active = self.active.take()?;
        let remaining = active.expires_at.checked_duration_since(now)?.as_millis() as u64;
        if remaining == 0 {
            return None;
        }
        // Pass no media bytes or OS handles. The recipient must authorize a
        // fresh read of the same content before it can continue the stream.
        Some(json!({
            "id":active.row_id, "session":active.session, "project":active.project,
            "root":active.root, "path":active.path, "stream":active.stream,
            "mimeType":active.mime_type, "size":active.bytes.len(), "offset":active.offset,
            "sha256":super::sha256_hex(&active.bytes), "expiresAt":unix_ms.saturating_add(remaining),
        }))
    }

    pub(super) fn deadline(&mut self, now: Instant) -> Option<Instant> {
        let expires = self.active.as_ref()?.expires_at;
        if now >= expires {
            self.clear();
            return None;
        }
        Some(expires)
    }

    #[cfg(test)]
    pub(super) fn is_active(&self) -> bool {
        self.active.is_some()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NominatedKind {
    Pdf,
    Audio,
    Video,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ViewerMedia {
    mime_type: &'static str,
    limit: u64,
}

fn nominate_viewer_media(file_name: &str) -> Option<NominatedKind> {
    let dot = file_name.rfind('.')?;
    let stem = &file_name[..dot];
    let ext = file_name[dot + 1..].to_ascii_lowercase();
    if ext == "pdf" {
        return Some(NominatedKind::Pdf);
    }
    // `MEDIA_AUDIO_NAME` and `MEDIA_VIDEO_NAME` require a non-empty stem before `.`.
    if stem.is_empty() {
        return None;
    }
    match ext.as_str() {
        "mp3" | "wav" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "flac" | "weba" => {
            Some(NominatedKind::Audio)
        }
        "mp4" | "m4v" | "webm" | "mov" | "mkv" => Some(NominatedKind::Video),
        _ => None,
    }
}

/// EBML variable-length integer decoder matching `vint` in `src/agent-host/media.ts`.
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

/// Magic-byte audio/video detector matching `avType` in `src/agent-host/media.ts`.
fn detect_av_mime(head: &[u8], file_name: &str, nominated: NominatedKind) -> Option<&'static str> {
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let brand = &head[8..12];
        if matches!(
            brand,
            b"avif" | b"avis" | b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1"
        ) {
            return None;
        }
        if brand == b"qt  " {
            return Some("video/quicktime");
        }
        let is_m4_audio_brand =
            &brand[0..2] == b"M4" && matches!(brand[2], b'A' | b'B' | b'P') && brand[3] == b' ';
        if is_m4_audio_brand || nominated == NominatedKind::Audio {
            return Some("audio/mp4");
        }
        return Some("video/mp4");
    }
    if head.len() >= 4 && &head[0..4] == &[0x1a, 0x45, 0xdf, 0xa3] {
        return match ebml_doc_type(head) {
            Some(b"webm") => Some(if nominated == NominatedKind::Audio {
                "audio/webm"
            } else {
                "video/webm"
            }),
            Some(b"matroska") => Some("video/x-matroska"),
            _ => None,
        };
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        return Some("audio/wav");
    }
    if head.len() >= 4 && &head[0..4] == b"OggS" {
        return Some("audio/ogg");
    }
    if head.len() >= 4 && &head[0..4] == b"fLaC" {
        return Some("audio/flac");
    }
    if head.len() >= 3 && &head[0..3] == b"ID3" {
        let is_aac = file_name.len() >= 4
            && file_name.as_bytes()[file_name.len() - 4..].eq_ignore_ascii_case(b".aac");
        return Some(if is_aac { "audio/aac" } else { "audio/mpeg" });
    }
    if head.len() >= 3 && head[0] == 0xff {
        if (head[1] & 0xf6) == 0xf0 {
            return Some("audio/aac");
        }
        let is_mpeg_frame = (head[1] & 0xe0) == 0xe0
            && ((head[1] >> 3) & 3) != 1
            && ((head[1] >> 1) & 3) != 0
            && (head[2] >> 4) != 15;
        if is_mpeg_frame {
            return Some("audio/mpeg");
        }
    }
    None
}

fn detect_viewer_media(head: &[u8], file_name: &str) -> Option<ViewerMedia> {
    let nominated = nominate_viewer_media(file_name)?;
    match nominated {
        NominatedKind::Pdf => {
            let window = &head[..head.len().min(PDF_SIGNATURE_BYTES)];
            window
                .windows(5)
                .any(|w| w == b"%PDF-")
                .then_some(ViewerMedia {
                    mime_type: "application/pdf",
                    limit: PDF_PREVIEW_LIMIT,
                })
        }
        NominatedKind::Audio | NominatedKind::Video => {
            let mime_type = detect_av_mime(head, file_name, nominated)?;
            Some(ViewerMedia {
                mime_type,
                limit: PLAYER_LIMIT,
            })
        }
    }
}

fn generate_uuid_v4() -> Result<String, &'static str> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| "request_failed")?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    ))
}

fn open_strict_viewer_file(
    canonical: &Path,
    expected_pre: &Metadata,
) -> Result<(File, Metadata), &'static str> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(canonical).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "operation_restricted"
        }
    })?;
    let post = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&post) || !post.is_file() {
        return Err("operation_restricted");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if post.dev() != expected_pre.dev() || post.ino() != expected_pre.ino() {
            return Err("conflict");
        }
    }
    #[cfg(not(unix))]
    let _ = expected_pre;
    Ok((file, post))
}

fn mtimes_match(a: Option<SystemTime>, b: Option<SystemTime>) -> bool {
    match (a, b) {
        (Some(ta), Some(tb)) => {
            let diff = ta
                .duration_since(tb)
                .or_else(|_| tb.duration_since(ta))
                .unwrap_or(Duration::MAX);
            diff <= Duration::from_millis(1)
        }
        (None, None) => true,
        _ => false,
    }
}

fn load_viewer_file(
    target_root: &Path,
    rel_path: &str,
) -> Result<(&'static str, Vec<u8>), &'static str> {
    let canonical_root = validate_root(target_root)?;
    let strict = resolve_strict(&canonical_root, rel_path, false, true)?;
    let (mut file, post) = open_strict_viewer_file(&strict.canonical, &strict.meta)?;

    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let reported_size = post.len();
    let initial_mtime = post.modified().ok();

    let mut head = Vec::with_capacity((reported_size as usize).min(MEDIA_HEAD_BYTES));
    (&mut file)
        .take(MEDIA_HEAD_BYTES as u64)
        .read_to_end(&mut head)
        .map_err(|_| "request_failed")?;

    let media = detect_viewer_media(&head, file_name).ok_or("operation_restricted")?;
    if reported_size > media.limit {
        return Err("text_too_long");
    }
    if reported_size == 0 {
        return Err("request_failed");
    }

    let mut bytes = head;
    if (bytes.len() as u64) < reported_size || (bytes.len() as u64) == MEDIA_HEAD_BYTES as u64 {
        let remaining_cap = media
            .limit
            .saturating_add(1)
            .saturating_sub(bytes.len() as u64);
        if remaining_cap > 0 {
            let extra_hint = reported_size
                .saturating_sub(bytes.len() as u64)
                .min(4 * 1024 * 1024) as usize;
            bytes.reserve(extra_hint);
            (&mut file)
                .take(remaining_cap)
                .read_to_end(&mut bytes)
                .map_err(|_| "request_failed")?;
        }
    }

    if (bytes.len() as u64) > media.limit {
        return Err("text_too_long");
    }
    if (bytes.len() as u64) != reported_size {
        return Err("conflict");
    }

    let after_meta = file.metadata().map_err(|_| "conflict")?;
    if after_meta.len() != reported_size || !mtimes_match(initial_mtime, after_meta.modified().ok())
    {
        return Err("conflict");
    }

    Ok((media.mime_type, bytes))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_viewer_part(
    store: &mut ViewerStore,
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    row_id: usize,
    session: Option<&str>,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    handle_viewer_part_at(
        store,
        profile,
        base,
        workspace_root,
        project,
        row_id,
        session,
        body,
        Instant::now(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_viewer_part_at(
    store: &mut ViewerStore,
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    row_id: usize,
    session: Option<&str>,
    body: &Map<String, Value>,
    now: Instant,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path", "offset", "stream"], &["root"])?;
    let rel_path = require_safe_path(body, "path")?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    if is_sensitive_file(rel_path) {
        return Err("operation_restricted");
    }

    let req_offset = body.get("offset").and_then(Value::as_u64);
    let req_stream = match body.get("stream") {
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.as_str())),
        _ => None,
    };

    let project_key = roots::normalize_root_for_compare(project);
    let root_key = target_root
        .to_str()
        .map(roots::normalize_root_for_compare)
        .unwrap_or_else(|| path_key(&target_root));

    store.deadline(now);

    if req_offset == Some(0) && req_stream == Some(None) {
        store.clear();
        let (mime_type, bytes) = load_viewer_file(&target_root, rel_path)?;
        let stream = generate_uuid_v4()?;
        store.active = Some(ActiveViewer {
            row_id,
            session: session.map(str::to_owned),
            project: project.into(),
            root: body
                .get("root")
                .and_then(Value::as_str)
                .unwrap_or(project)
                .into(),
            project_key: project_key.clone(),
            root_key: root_key.clone(),
            path: rel_path.to_owned(),
            stream,
            mime_type,
            bytes,
            offset: 0,
            expires_at: now + VIEWER_TTL,
        });
    }

    let Some(current) = store.active.as_mut() else {
        return Err("operation_restricted");
    };
    let stream_matches = if current.offset == 0 {
        req_stream == Some(None)
    } else {
        req_stream == Some(Some(current.stream.as_str()))
    };
    if current.row_id != row_id
        || current.session.as_deref() != session
        || current.project_key != project_key
        || current.root_key != root_key
        || current.path != rel_path
        || req_offset != Some(current.offset)
        || !stream_matches
    {
        return Err("operation_restricted");
    }

    let total = current.bytes.len();
    let offset = current.offset as usize;
    let end = (offset + VIEWER_PART_BYTES).min(total);
    let data = BASE64_STANDARD.encode(&current.bytes[offset..end]);
    let stream = current.stream.clone();
    let mime_type = current.mime_type;

    current.offset = end as u64;
    if end == total {
        store.clear();
    } else {
        current.expires_at = now + VIEWER_TTL;
    }

    Ok(json!({
        "stream": stream,
        "offset": offset,
        "size": total,
        "mimeType": mime_type,
        "data": data,
        "end": end,
    }))
}
