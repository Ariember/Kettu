//! Native desktop implementation of local `files` service actions.
//!
//! Mirrors the request validation, wire shapes, path restrictions, secret redaction,
//! disk version checks, multi-root/worktree scoping, and size limits of
//! `native/desktop/preview/live-files.ts` and `src/agent-host/files.ts`.
//! All filesystem work runs synchronously on a dedicated non-UI host thread.
//! Unsupported or host-dependent actions return `Err("needs_host")` strictly before any
//! side effects; mutating failures always return a terminal `SafeErrorCode` and are never retried.

mod agent_files;
mod diff;
mod git_list;
mod git_read;
mod mutate;
mod outside;
mod platform;
mod roots;
mod viewer;
mod write;

#[cfg(test)]
#[path = "files/tests.rs"]
mod native_tests;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

const FILE_LIST_LIMIT: usize = 50_000;
const FOLDER_LIMIT: usize = 5_000;
const MAX_WALK_DEPTH: usize = 20;
const LISTING_WIRE_MAX_U16: usize = 4 * 1024 * 1024;

const FILE_READ_LIMIT: u64 = 1024 * 1024;
const HTML_PREVIEW_LIMIT: u64 = 10_000_000;
const BINARY_PROBE_BYTES: usize = 8_000;

const IMAGE_PREVIEW_LIMIT: u64 = 4 * 1024 * 1024;
const MAX_IMAGE_DIMENSION: u32 = 8_192;
const MAX_IMAGE_PIXELS: u64 = 16_777_216;
const MAX_INSPECT_CHUNKS: usize = 128;
const MEDIA_HEAD_BYTES: usize = 64 * 1024;

const FILE_SEARCH_LIMIT: usize = 500;
const FILE_MATCH_CHARS: usize = 300;
const FILE_MATCH_LEAD_CHARS: usize = 24;
const SEARCH_SCAN_FILES: usize = 5_000;
const SEARCH_SCAN_BYTES: u64 = 64 * 1024 * 1024;
const SEARCH_QUERY_MAX_CHARS: usize = 256;
const SEARCH_QUERY_MAX_BYTES: usize = 512;
const SEARCH_RESPONSE_MAX_BYTES: usize = 256 * 1024;

const ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;
const EMBED_BYTES: u64 = 256 * 1024;
const MEDIA_EMBED_BYTES: u64 = 10 * 1024 * 1024;

const MAX_PROJECT_LEN: usize = 32_768;
const MAX_ROOT_LEN: usize = 4_096;
const MAX_PATH_U16: usize = 4_096;
const MAX_SEGMENT_U16: usize = 255;
const MAX_DIGEST_LEN: usize = 128;
const MAX_GIT_ANCESTOR_STEPS: usize = 128;
const MAX_ARRAY_REDACT_DEPTH: usize = 16;

const REDACTED: &str = "<redacted>";
const ELLIPSIS: &str = "\u{2026}";

const DOCX_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const XLSX_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const PPTX_TYPE: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Stateful native desktop `files` service holder.
///
/// Retains ephemeral per-workspace state that cannot live in stateless calls — specifically the
/// single in-memory `viewerPart` streaming transfer bound to `(row_id, session, project, root,
/// path, stream, offset)` with a 30-second sliding TTL. Every other `files` action routes through
/// the exact same scoped dispatch logic.
#[derive(Default)]
pub struct Files {
    viewer: viewer::ViewerStore,
}

impl Files {
    /// Creates a new stateful `files` service instance with no active viewer transfer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears ephemeral `files` state (any active `viewerPart` stream) owned by `row_id`.
    /// Call from `Workspace::detach(id)` whenever a row detaches or rebinds sessions.
    pub fn detach(&mut self, row_id: usize) {
        self.viewer.detach(row_id);
    }

    /// Clears all ephemeral `files` state (for example when the workspace directory/catalog is
    /// invalidated or before handing off to the Node.js sidecar).
    pub fn clear(&mut self) {
        self.viewer.clear();
    }

    /// Move the open viewer's continuation metadata to a private sidecar handshake.
    pub fn take_viewer(&mut self, unix_ms: u64) -> Option<Value> {
        self.viewer.take_resume(std::time::Instant::now(), unix_ms)
    }

    /// Release abandoned preview bytes even when no new file request arrives.
    pub fn viewer_deadline(&mut self, now: std::time::Instant) -> Option<std::time::Instant> {
        self.viewer.deadline(now)
    }

    /// Dispatches local `files` service requests with full profile, base-project, active
    /// workspace/worktree scope, row id, and authoritative bound session id (`None` when the row
    /// has no active session binding).
    ///
    /// Supports stateful `viewerPart` chunked streaming in addition to all stateless `files`
    /// actions (including `diff`).
    pub fn handle_scoped_with_session(
        &mut self,
        profile: &Path,
        base: &Path,
        workspace_root: &Path,
        row_id: usize,
        session: Option<&str>,
        data: &Value,
    ) -> Result<Value, &'static str> {
        dispatch(
            Some(profile),
            base,
            workspace_root,
            agent_files::SessionScope::Bound(session),
            Some((row_id, &mut self.viewer)),
            data,
        )
    }
}

/// Dispatches local `files` service requests against an already-authorized `root`.
///
/// The caller must verify that `root` is an approved local project/worktree directory (or an
/// approved multi-root folder of `data["project"]` when `data["root"]` is supplied) before
/// calling this function. Returns wire-faithful service `DATA` on success, `Err("needs_host")`
/// to delegate unsupported or git/host-dependent cases before any side effects, or a static
/// `SafeErrorCode` string on validation/restriction/write failures. Never includes real
/// filesystem paths or secrets in errors.
pub fn files(root: &Path, data: &Value) -> Result<Value, &'static str> {
    dispatch(
        None,
        root,
        root,
        agent_files::SessionScope::Unknown,
        None,
        data,
    )
}

/// Dispatches local `files` service requests with full profile, base-project, and active
/// workspace/worktree scope so multi-root folders (`roots` and `data["root"]`), worktree
/// isolation, and persisted encoding overrides are enforced natively.
pub fn handle_scoped(
    profile: &Path,
    base: &Path,
    workspace_root: &Path,
    data: &Value,
) -> Result<Value, &'static str> {
    dispatch(
        Some(profile),
        base,
        workspace_root,
        agent_files::SessionScope::Unknown,
        None,
        data,
    )
}

/// Dispatches local `files` service requests with full profile, base-project, active
/// workspace/worktree scope, and the caller's authoritative bound session id (`None` when
/// the row has no active session binding).
///
/// Passing `session` explicitly allows `agentFolder` and `readAgentFile` to verify real
/// cold-state persisted session ownership without implicit authorization or waking Node.js.
pub fn handle_scoped_with_session(
    profile: &Path,
    base: &Path,
    workspace_root: &Path,
    session: Option<&str>,
    data: &Value,
) -> Result<Value, &'static str> {
    dispatch(
        Some(profile),
        base,
        workspace_root,
        agent_files::SessionScope::Bound(session),
        None,
        data,
    )
}

fn dispatch(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    session_scope: agent_files::SessionScope<'_>,
    // Only the local desktop dispatcher supplies a live row. Stateless
    // readers cannot own a media transfer or authorize a system trash call.
    local_row: Option<(usize, &mut viewer::ViewerStore)>,
    data: &Value,
) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or("invalid_request")?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    let project = body
        .get("project")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if project.is_empty()
        || project.len() > MAX_PROJECT_LEN
        || project.chars().any(char::is_control)
    {
        return Err("invalid_request");
    }
    if project.starts_with("kettu-host:") {
        return Err("needs_host");
    }
    if profile.is_some() {
        let ws_str = workspace_root.to_str().ok_or("operation_restricted")?;
        if !roots::same_workspace_root(project, ws_str) {
            return Err("operation_restricted");
        }
    }

    match action {
        "roots" => roots::handle_roots(profile, base, workspace_root, project, body),
        "list" => handle_list(profile, base, workspace_root, project, body),
        "folder" => handle_folder(profile, base, workspace_root, project, body),
        "stat" => handle_stat(profile, base, workspace_root, project, body),
        "statOutside" => outside::handle_stat_outside(body),
        "read" => handle_read(profile, base, workspace_root, project, body),
        "probe" => handle_probe(profile, base, workspace_root, project, body),
        "preview" => handle_preview(profile, base, workspace_root, project, body),
        "viewerPart" => match (local_row, session_scope) {
            (Some((row_id, store)), agent_files::SessionScope::Bound(session)) => {
                viewer::handle_viewer_part(
                    store,
                    profile,
                    base,
                    workspace_root,
                    project,
                    row_id,
                    session,
                    body,
                )
            }
            _ => Err("needs_host"),
        },
        "search" => handle_search(profile, base, workspace_root, project, body),
        "changes" => git_read::handle_changes(profile, base, workspace_root, project, body),
        "diff" => diff::handle_diff(profile, base, workspace_root, project, body),
        "launcher" => git_read::handle_launcher(workspace_root, body),
        "agentFolder" => {
            agent_files::handle_agent_folder(profile, base, workspace_root, session_scope, body)
        }
        "readAgentFile" => {
            agent_files::handle_read_agent_file(profile, base, workspace_root, session_scope, body)
        }
        "linkTarget" => handle_link_target(profile, base, workspace_root, project, body),
        "attachmentMeta" => handle_attachment_meta(profile, base, workspace_root, project, body),
        "write" => write::handle_write(profile, base, workspace_root, project, body),
        "saveCopy" => write::handle_save_copy(profile, base, workspace_root, project, body),
        "create" => write::handle_create(profile, base, workspace_root, project, body),
        "rename" => mutate::handle_rename(profile, base, workspace_root, project, body),
        "move" => mutate::handle_move(profile, base, workspace_root, project, body),
        "copy" => mutate::handle_copy(profile, base, workspace_root, project, body),
        "upload" => write::handle_upload(profile, base, workspace_root, project, body),
        "prepareDelete" => mutate::handle_prepare_delete(body),
        "delete" if local_row.is_some() => {
            mutate::handle_local_delete(profile, base, workspace_root, project, body, true)
        }
        "delete" => mutate::handle_delete(profile, base, workspace_root, project, body),
        _ => Err("needs_host"),
    }
}

// ---------------------------------------------------------------------------
// Request validation helpers
// ---------------------------------------------------------------------------

fn check_optional_fields(
    body: &Map<String, Value>,
    required: &[&str],
    optional: &[&str],
) -> Result<(), &'static str> {
    for key in ["action", "project"]
        .into_iter()
        .chain(required.iter().copied())
    {
        if !body.contains_key(key) {
            return Err("invalid_request");
        }
    }
    for key in body.keys() {
        let k = key.as_str();
        let ok = k == "action" || k == "project" || required.contains(&k) || optional.contains(&k);
        if !ok {
            return Err("invalid_request");
        }
    }
    Ok(())
}

fn parse_editor_flag(body: &Map<String, Value>) -> Result<bool, &'static str> {
    let Some(raw) = body.get("editor") else {
        return Ok(false);
    };
    raw.as_bool().ok_or("invalid_request")
}

fn require_safe_path<'a>(body: &'a Map<String, Value>, key: &str) -> Result<&'a str, &'static str> {
    let path = body
        .get(key)
        .and_then(Value::as_str)
        .ok_or("invalid_path")?;
    if !is_safe_path(path) {
        return Err("invalid_path");
    }
    Ok(path)
}

fn is_valid_digest(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_DIGEST_LEN
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

// ---------------------------------------------------------------------------
// Path, filename, and secret policy parity
// ---------------------------------------------------------------------------

fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}

fn cmp_utf16(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let min_len = ab.len().min(bb.len());
    let mut i = 0usize;
    while i < min_len && ab[i] == bb[i] {
        i += 1;
    }
    if i == min_len {
        return ab.len().cmp(&bb.len());
    }
    if ab[i] < 0x80 && bb[i] < 0x80 {
        return ab[i].cmp(&bb[i]);
    }
    while i > 0 && (ab[i] & 0xc0) == 0x80 {
        i -= 1;
    }
    a[i..].encode_utf16().cmp(b[i..].encode_utf16())
}

fn is_js_whitespace(ch: char) -> bool {
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

fn is_bidi_control(ch: char) -> bool {
    matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment
        .split_once('.')
        .map_or(segment, |(name, _)| name.trim_end_matches(' '));
    let prefix = stem.to_ascii_lowercase();
    if matches!(
        prefix.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) {
        return true;
    }
    if let Some(num) = prefix
        .strip_prefix("com")
        .or_else(|| prefix.strip_prefix("lpt"))
    {
        let mut iter = num.chars();
        if let (Some(d), None) = (iter.next(), iter.next()) {
            return matches!(d, '0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
        }
    }
    false
}

fn is_git_or_short_alias(segment: &str) -> bool {
    if segment.eq_ignore_ascii_case(".git") {
        return true;
    }
    if segment.len() > 4 && segment[..4].eq_ignore_ascii_case("git~") {
        return segment[4..].bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// Exact parity with `safePath` in `native/desktop/preview/live-files.ts` and
/// `workingPath` in `native/desktop/preview/working.ts`.
fn is_safe_path(value: &str) -> bool {
    if value.is_empty() || utf16_len(value) > MAX_PATH_U16 || value.contains('\\') {
        return false;
    }
    if value.chars().any(|c| {
        c.is_control() || is_bidi_control(c) || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
    }) {
        return false;
    }
    if value.contains(REDACTED) || redact_log_text(value) != value {
        return false;
    }
    for part in value.split('/') {
        if part.is_empty()
            || utf16_len(part) > MAX_SEGMENT_U16
            || part.ends_with('.')
            || part.ends_with(' ')
            || is_windows_device_name(part)
            || is_git_or_short_alias(part)
        {
            return false;
        }
    }
    true
}

/// Exact parity with `sensitiveFile` in `native/desktop/preview/live-files.ts`.
fn is_sensitive_file(rel_path: &str) -> bool {
    let segments: Vec<&str> = rel_path.split('/').collect();
    let Some(&last) = segments.last() else {
        return false;
    };
    let last_lower = last.to_ascii_lowercase();
    if last_lower == ".env"
        || last_lower.starts_with(".env.")
        || matches!(
            last_lower.as_str(),
            ".npmrc"
                | ".netrc"
                | ".pypirc"
                | ".git-credentials"
                | "id_rsa"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
                | "credentials.json"
        )
    {
        return true;
    }
    for ext in [".pem", ".key", ".p12", ".pfx"] {
        if last_lower.len() > ext.len() && last_lower.ends_with(ext) {
            return true;
        }
    }
    if segments.len() >= 2 {
        if segments[..segments.len() - 1]
            .iter()
            .any(|seg| seg.eq_ignore_ascii_case(".ssh"))
        {
            return true;
        }
        if segments[segments.len() - 2].eq_ignore_ascii_case(".aws") && last_lower == "credentials"
        {
            return true;
        }
    }
    false
}

fn is_html_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    let len = bytes.len();
    (len >= 5 && bytes[len - 5..].eq_ignore_ascii_case(b".html"))
        || (len >= 4 && bytes[len - 4..].eq_ignore_ascii_case(b".htm"))
}

fn file_read_limit(path: &str) -> u64 {
    if is_html_path(path) {
        HTML_PREVIEW_LIMIT
    } else {
        FILE_READ_LIMIT
    }
}

fn is_skipped_walk_dir(name: &str) -> bool {
    name == ".git" || name == "node_modules"
}

fn is_git_dir_name(name: &str) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        name.eq_ignore_ascii_case(".git")
    } else {
        name == ".git"
    }
}

// ---------------------------------------------------------------------------
// Platform path normalization & canonical root confinement
// ---------------------------------------------------------------------------

fn is_win_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

fn strip_windows_prefix(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 8 && &bytes[..4] == b"\\\\?\\" && bytes[4..8].eq_ignore_ascii_case(b"UNC\\") {
        return format!("\\\\{}", &value[8..]);
    }
    if let Some(rest) = value.strip_prefix("\\\\?\\") {
        return rest.to_string();
    }
    value.to_string()
}

fn win32_root_end(path: &str) -> usize {
    let bytes = path.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return 0;
    }
    if is_win_sep(bytes[0]) {
        if len >= 2 && is_win_sep(bytes[1]) {
            let mut i = 2;
            while i < len && !is_win_sep(bytes[i]) {
                i += 1;
            }
            if i == 2 {
                return 1;
            }
            let host_end = i;
            while i < len && is_win_sep(bytes[i]) {
                i += 1;
            }
            if i == host_end || i == len {
                return if host_end < len {
                    host_end + 1
                } else {
                    host_end
                };
            }
            while i < len && !is_win_sep(bytes[i]) {
                i += 1;
            }
            if i < len && is_win_sep(bytes[i]) {
                return i + 1;
            }
            return i;
        }
        return 1;
    }
    if len >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        if len >= 3 && is_win_sep(bytes[2]) {
            return 3;
        }
        return 2;
    }
    0
}

fn trim_trailing_separators(value: &str, is_windows: bool) -> String {
    let root_len = if is_windows {
        win32_root_end(value)
    } else if value.starts_with('/') {
        1
    } else {
        0
    };
    let bytes = value.as_bytes();
    let mut end = bytes.len();
    while end > root_len && (bytes[end - 1] == b'/' || (is_windows && bytes[end - 1] == b'\\')) {
        end -= 1;
    }
    value[..end].to_string()
}

fn path_key_for(value: &str, is_windows: bool) -> String {
    if is_windows {
        let stripped = strip_windows_prefix(value).replace('/', "\\");
        trim_trailing_separators(&stripped, true).to_lowercase()
    } else {
        trim_trailing_separators(value, false)
    }
}

fn within_key_for(outer_key: &str, inner_key: &str, is_windows: bool) -> bool {
    if inner_key == outer_key {
        return true;
    }
    let sep = if is_windows { b'\\' } else { b'/' };
    if outer_key.as_bytes().last() == Some(&sep) {
        inner_key.starts_with(outer_key)
    } else {
        inner_key.len() > outer_key.len()
            && inner_key.starts_with(outer_key)
            && inner_key.as_bytes()[outer_key.len()] == sep
    }
}

fn path_key(path: &Path) -> String {
    path_key_for(&path.to_string_lossy(), cfg!(windows))
}

fn within_key(outer_key: &str, inner_key: &str) -> bool {
    within_key_for(outer_key, inner_key, cfg!(windows))
}

fn is_symlink_file_type(ft: &fs::FileType) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        ft.is_symlink() || ft.is_symlink_dir() || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        ft.is_symlink()
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    is_symlink_file_type(&meta.file_type())
}

fn is_gone_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) {
        return true;
    }
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return matches!(raw as u32, 2 | 3 | 15 | 267);
    }
    false
}

fn is_loop_error(err: &io::Error) -> bool {
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return raw as u32 == 1921;
    }
    #[cfg(unix)]
    if let Some(raw) = err.raw_os_error() {
        // ELOOP is 40 on Linux and 62 on macOS/BSD.
        #[cfg(target_os = "linux")]
        if raw == 40 {
            return true;
        }
        #[cfg(target_os = "macos")]
        if raw == 62 {
            return true;
        }
        let _ = raw;
    }
    err.to_string().to_ascii_lowercase().contains("too many")
}

fn is_absolute_root_path(root: &Path) -> bool {
    let Some(raw) = root.to_str() else {
        return false;
    };
    if raw.is_empty() || raw.contains('\0') {
        return false;
    }
    if cfg!(windows) {
        if raw.starts_with(r"\\.\") || raw.starts_with(r"\??\") {
            return false;
        }
        let stripped = strip_windows_prefix(raw);
        let bytes = stripped.as_bytes();
        // Reject device/pipe paths after stripping \\?\.
        if stripped.len() >= 5 && stripped[..5].eq_ignore_ascii_case("pipe\\") {
            return false;
        }
        let is_drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && is_win_sep(bytes[2]);
        let is_unc = bytes.len() >= 3
            && is_win_sep(bytes[0])
            && is_win_sep(bytes[1])
            && !is_win_sep(bytes[2]);
        is_drive || is_unc
    } else {
        raw.starts_with('/')
    }
}

struct CanonicalRoot {
    path: PathBuf,
    key: String,
    #[cfg(unix)]
    dev: u64,
}

fn validate_root(root: &Path) -> Result<CanonicalRoot, &'static str> {
    if !is_absolute_root_path(root) {
        return Err("operation_restricted");
    }
    let canonical = fs::canonicalize(root).map_err(|err| {
        if is_gone_error(&err) {
            "project_unavailable"
        } else {
            "operation_restricted"
        }
    })?;
    let meta = fs::symlink_metadata(&canonical).map_err(|err| {
        if is_gone_error(&err) {
            "project_unavailable"
        } else {
            "operation_restricted"
        }
    })?;
    if !meta.is_dir() || is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    let key = path_key(&canonical);
    #[cfg(unix)]
    let dev = {
        use std::os::unix::fs::MetadataExt;
        meta.dev()
    };
    Ok(CanonicalRoot {
        path: canonical,
        key,
        #[cfg(unix)]
        dev,
    })
}

fn has_git_context(canonical_root: &Path) -> bool {
    let mut cur: Option<&Path> = Some(canonical_root);
    let mut steps = 0usize;
    while let Some(dir) = cur {
        if steps >= MAX_GIT_ANCESTOR_STEPS {
            return true;
        }
        steps += 1;
        if fs::symlink_metadata(dir.join(".git")).is_ok() {
            return true;
        }
        cur = dir.parent();
    }
    false
}

fn relative_from_canonical(root: &Path, target: &Path) -> Option<String> {
    let rel_components: Vec<&str> = if let Ok(rel) = target.strip_prefix(root) {
        let mut out = Vec::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(os) => out.push(os.to_str()?),
                _ => return None,
            }
        }
        out
    } else {
        let root_count = root.components().count();
        let mut out = Vec::new();
        for comp in target.components().skip(root_count) {
            match comp {
                Component::Normal(os) => out.push(os.to_str()?),
                _ => return None,
            }
        }
        out
    };
    if rel_components.is_empty() {
        return None;
    }
    Some(rel_components.join("/"))
}

fn join_safe_segments(base: &Path, rel: &str) -> Result<PathBuf, &'static str> {
    if !is_safe_path(rel) {
        return Err("invalid_path");
    }
    let mut out = base.to_path_buf();
    for seg in rel.split('/') {
        out.push(seg);
    }
    Ok(out)
}

/// Resolves a validated project-relative path strictly inside `root`, matching
/// `resolve_confined` in `native/host-kernel/src/file_io.rs`.
/// Follows in-project symlinks only when their canonical target stays strictly inside
/// `root`, never enters `.git` / `git~N`, and respects `block_sensitive`.
fn resolve_confined(
    root: &CanonicalRoot,
    rel: &str,
    block_sensitive: bool,
) -> Result<PathBuf, &'static str> {
    let joined = join_safe_segments(&root.path, rel)?;
    let canonical = fs::canonicalize(&joined).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "operation_restricted"
        }
    })?;
    let real_key = path_key(&canonical);
    if real_key == root.key || !within_key(&root.key, &real_key) {
        return Err("operation_restricted");
    }
    let Some(real_rel) = relative_from_canonical(&root.path, &canonical) else {
        return Err("operation_restricted");
    };
    if real_rel.split('/').any(is_git_or_short_alias) {
        return Err("operation_restricted");
    }
    if block_sensitive && is_sensitive_file(&real_rel) {
        return Err("operation_restricted");
    }
    Ok(canonical)
}

struct StrictEntry {
    canonical: PathBuf,
    meta: fs::Metadata,
    is_dir: bool,
}

/// Strict segment-by-segment resolution matching `resolveProjectEntry` in
/// `native/desktop/preview/live-files.ts`: rejects every symlink, junction/reparse point,
/// cross-device mount, `.git` alias, and (optionally) sensitive path.
fn resolve_strict(
    root: &CanonicalRoot,
    rel: &str,
    allow_dir: bool,
    block_sensitive: bool,
) -> Result<StrictEntry, &'static str> {
    if !is_safe_path(rel) {
        return Err("invalid_path");
    }
    let segments: Vec<&str> = rel.split('/').collect();
    let mut current = root.path.clone();
    let mut current_meta = fs::symlink_metadata(&current).map_err(|_| "operation_restricted")?;
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty() || *seg == "." || *seg == ".." || is_git_or_short_alias(seg) {
            return Err("operation_restricted");
        }
        if !current_meta.is_dir() || is_symlink_or_reparse(&current_meta) {
            return Err("operation_restricted");
        }
        current.push(seg);
        current_meta = fs::symlink_metadata(&current).map_err(|err| {
            if is_gone_error(&err) {
                "not_found"
            } else {
                "operation_restricted"
            }
        })?;
        if is_symlink_or_reparse(&current_meta) {
            return Err("operation_restricted");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if current_meta.dev() != root.dev {
                return Err("operation_restricted");
            }
        }
        let is_last = idx + 1 == segments.len();
        if is_last {
            if allow_dir {
                if !current_meta.is_file() && !current_meta.is_dir() {
                    return Err("operation_restricted");
                }
            } else if !current_meta.is_file() {
                return Err("operation_restricted");
            }
        } else if !current_meta.is_dir() {
            return Err("operation_restricted");
        }
    }
    let current_key = path_key(&current);
    if current_key == root.key || !within_key(&root.key, &current_key) {
        return Err("operation_restricted");
    }
    let canonical = fs::canonicalize(&current).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "operation_restricted"
        }
    })?;
    let canonical_key = path_key(&canonical);
    if canonical_key != current_key || !within_key(&root.key, &canonical_key) {
        return Err("operation_restricted");
    }
    let Some(real_rel) = relative_from_canonical(&root.path, &canonical) else {
        return Err("operation_restricted");
    };
    if !is_safe_path(&real_rel) || (block_sensitive && is_sensitive_file(&real_rel)) {
        return Err("operation_restricted");
    }
    let is_dir = current_meta.is_dir();
    Ok(StrictEntry {
        canonical,
        meta: current_meta,
        is_dir,
    })
}

fn open_verified_regular_file(canonical: &Path) -> Result<(File, fs::Metadata), &'static str> {
    // Stat before opening so a FIFO or special device cannot block on open().
    let pre = fs::symlink_metadata(canonical).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if is_symlink_or_reparse(&pre) {
        return Err("operation_restricted");
    }
    if pre.is_dir() {
        return Err("is_directory");
    }
    if !pre.is_file() {
        return Err("operation_restricted");
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(canonical).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    let post = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&post) {
        return Err("operation_restricted");
    }
    if post.is_dir() {
        return Err("is_directory");
    }
    if !post.is_file() {
        return Err("operation_restricted");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if post.dev() != pre.dev() || post.ino() != pre.ino() {
            return Err("operation_restricted");
        }
    }
    Ok((file, post))
}

fn read_bounded(file: &mut File, limit: u64) -> Result<(Vec<u8>, bool), &'static str> {
    let cap = usize::try_from(limit.saturating_add(1)).map_err(|_| "request_failed")?;
    let mut bytes = Vec::new();
    let mut limited = file.take(cap as u64);
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| "request_failed")?;
    let exceeded = (bytes.len() as u64) > limit;
    Ok((bytes, exceeded))
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn has_binary_nul(bytes: &[u8]) -> bool {
    let probe = bytes.len().min(BINARY_PROBE_BYTES);
    bytes[..probe].contains(&0)
}

fn has_utf16_bom(bytes: &[u8]) -> bool {
    bytes.len() >= 2
        && ((bytes[0] == 0xff && bytes[1] == 0xfe) || (bytes[0] == 0xfe && bytes[1] == 0xff))
}

// ---------------------------------------------------------------------------
// Action: stat
// ---------------------------------------------------------------------------

fn handle_stat(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &["root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    let canonical_root = validate_root(&target_root)?;

    let target = match resolve_confined(&canonical_root, rel, false) {
        Ok(found) => found,
        Err("not_found") => return Ok(Value::Null),
        Err(code) => return Err(code),
    };
    let meta = match fs::metadata(&target) {
        Ok(meta) => meta,
        Err(err) if is_gone_error(&err) => return Ok(Value::Null),
        Err(_) => return Err("request_failed"),
    };
    let kind = if meta.is_file() {
        "file"
    } else if meta.is_dir() {
        "folder"
    } else {
        return Ok(Value::Null);
    };
    Ok(json!({ "kind": kind, "path": rel }))
}

// ---------------------------------------------------------------------------
// Action: folder
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkKind {
    File,
    Folder,
    ExternalFolder,
}

fn classify_symlink(top_key: &str, link_path: &Path) -> Option<LinkKind> {
    let info = fs::metadata(link_path).ok()?;
    if info.is_file() {
        return Some(LinkKind::File);
    }
    if !info.is_dir() {
        return None;
    }
    let target = fs::canonicalize(link_path).ok()?;
    let target_key = path_key(&target);
    if within_key(top_key, &target_key) {
        Some(LinkKind::Folder)
    } else {
        Some(LinkKind::ExternalFolder)
    }
}

struct DirSnapshot {
    total_entries: usize,
    has_git: bool,
    skipped_invalid_name: bool,
    entries: Vec<(String, fs::FileType)>,
}

fn read_dir_snapshot(dir_path: &Path) -> io::Result<DirSnapshot> {
    let read_dir = fs::read_dir(dir_path)?;
    let mut total_entries = 0usize;
    let mut has_git = false;
    let mut skipped_invalid_name = false;
    let mut entries = Vec::new();
    for entry_res in read_dir {
        let Ok(entry) = entry_res else {
            continue;
        };
        total_entries += 1;
        let Ok(name) = entry.file_name().into_string() else {
            skipped_invalid_name = true;
            continue;
        };
        if is_git_dir_name(&name) {
            has_git = true;
        }
        if let Ok(ft) = entry.file_type() {
            entries.push((name, ft));
        }
    }
    Ok(DirSnapshot {
        total_entries,
        has_git,
        skipped_invalid_name,
        entries,
    })
}

fn is_dir_entry_symlink(dir_path: &Path, name: &str, ft: &fs::FileType) -> bool {
    if is_symlink_file_type(ft) {
        return true;
    }
    #[cfg(windows)]
    if ft.is_dir() {
        if let Ok(meta) = fs::symlink_metadata(dir_path.join(name)) {
            return is_symlink_or_reparse(&meta);
        }
    }
    let _ = (dir_path, name);
    false
}

fn project_listing_wire(
    paths: Vec<String>,
    folders: Vec<String>,
    ignored: Vec<String>,
    ignored_folders: Vec<String>,
    partial_folders: Option<Vec<String>>,
    external_symlinks: Vec<String>,
    mut truncated: bool,
    digest: Option<String>,
) -> Value {
    let mut remaining = LISTING_WIRE_MAX_U16;
    let mut keep = |items: Vec<String>| -> Vec<String> {
        items
            .into_iter()
            .filter(|item| {
                let len = utf16_len(item);
                if len > remaining || !is_safe_path(item) {
                    truncated = true;
                    return false;
                }
                remaining -= len;
                true
            })
            .collect()
    };

    let kept_paths = keep(paths);
    let kept_folders = keep(folders);
    let kept_ignored = keep(ignored);
    let kept_ignored_folders = keep(ignored_folders);
    let kept_partial = partial_folders.map(&mut keep);
    let kept_external = keep(external_symlinks);

    let mut out = Map::new();
    out.insert("paths".to_string(), json!(kept_paths));
    out.insert("folders".to_string(), json!(kept_folders));
    out.insert("ignored".to_string(), json!(kept_ignored));
    out.insert("ignoredFolders".to_string(), json!(kept_ignored_folders));
    if let Some(partial) = kept_partial {
        out.insert("partialFolders".to_string(), json!(partial));
    }
    out.insert("externalSymlinks".to_string(), json!(kept_external));
    out.insert("truncated".to_string(), json!(truncated));
    if let Some(d) = digest {
        if is_valid_digest(&d) {
            out.insert("digest".to_string(), json!(d));
        }
    }
    Value::Object(out)
}

fn handle_folder(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &["root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    let canonical_root = validate_root(&target_root)?;

    let target = resolve_confined(&canonical_root, rel, false)?;
    let meta = fs::metadata(&target).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if !meta.is_dir() {
        return Err("invalid_request");
    }

    let mut snapshot = read_dir_snapshot(&target).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    snapshot.entries.sort_by(|(a, _), (b, _)| cmp_utf16(a, b));

    let mut files = Vec::new();
    let mut folders = Vec::new();
    let mut external_symlinks = Vec::new();
    let mut truncated = snapshot.skipped_invalid_name;

    for (name, ft) in snapshot.entries {
        if is_git_dir_name(&name) {
            continue;
        }
        let kind = if is_dir_entry_symlink(&target, &name, &ft) {
            classify_symlink(&canonical_root.key, &target.join(&name))
        } else if ft.is_dir() {
            Some(LinkKind::Folder)
        } else if ft.is_file() {
            Some(LinkKind::File)
        } else {
            None
        };
        let Some(kind) = kind else {
            continue;
        };
        if files.len() + folders.len() + external_symlinks.len() >= FILE_LIST_LIMIT {
            truncated = true;
            break;
        }
        let entry_path = format!("{rel}/{name}");
        match kind {
            LinkKind::File => files.push(entry_path),
            LinkKind::Folder => folders.push(entry_path),
            LinkKind::ExternalFolder => external_symlinks.push(entry_path),
        }
    }

    Ok(project_listing_wire(
        files,
        folders,
        Vec::new(),
        Vec::new(),
        None,
        external_symlinks,
        truncated,
        None,
    ))
}

// ---------------------------------------------------------------------------
// Action: list (git ls-files & non-git bounded BFS walk with fair water-filling & digest)
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WalkFileList {
    paths: Vec<String>,
    folders: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ignored: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ignored_folders: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    partial_folders: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    external_symlinks: Option<Vec<String>>,
    truncated: bool,
}

fn sorted_unique(mut items: Vec<String>) -> Vec<String> {
    items.sort_by(|a, b| cmp_utf16(a, b));
    items.dedup();
    items
}

fn path_depth(relative: &str) -> usize {
    relative.as_bytes().iter().filter(|&&b| b == b'/').count()
}

fn by_depth_then_utf16(a: &str, b: &str) -> Ordering {
    path_depth(a)
        .cmp(&path_depth(b))
        .then_with(|| cmp_utf16(a, b))
}

fn directory_group_key(directory: &str) -> &str {
    if directory.is_empty() {
        ""
    } else {
        directory
            .find('/')
            .map_or(directory, |slash| &directory[..slash])
    }
}

fn current_cap(limit: usize, overflow_count: usize) -> usize {
    limit.div_ceil(overflow_count + 1) + 1
}

fn folder_of(relative: &str) -> &str {
    relative.rfind('/').map_or("", |slash| &relative[..slash])
}

struct FairSelection {
    paths: Vec<String>,
    dropped: Vec<String>,
    truncated: bool,
}

fn select_fair_paths(groups: Vec<Vec<String>>, limit: usize) -> FairSelection {
    let mut non_empty: Vec<Vec<String>> = Vec::new();
    let mut raw_total = 0usize;
    for group in groups {
        if group.is_empty() {
            continue;
        }
        let unique = sorted_unique(group);
        raw_total += unique.len();
        non_empty.push(unique);
    }
    if raw_total == 0 {
        return FairSelection {
            paths: Vec::new(),
            dropped: Vec::new(),
            truncated: false,
        };
    }
    if raw_total <= limit {
        let mut merged = Vec::with_capacity(raw_total);
        for group in non_empty {
            merged.extend(group);
        }
        return FairSelection {
            paths: sorted_unique(merged),
            dropped: Vec::new(),
            truncated: false,
        };
    }
    if limit == 0 {
        let mut merged = Vec::with_capacity(raw_total);
        for group in non_empty {
            merged.extend(group);
        }
        return FairSelection {
            paths: Vec::new(),
            dropped: sorted_unique(merged),
            truncated: true,
        };
    }

    let mut seen: HashSet<String> = HashSet::with_capacity(raw_total);
    let mut deduped: Vec<Vec<String>> = Vec::with_capacity(non_empty.len());
    let mut unique_total = 0usize;
    for group in non_empty {
        let mut clean = Vec::with_capacity(group.len());
        for file in group {
            if seen.insert(file.clone()) {
                clean.push(file);
            }
        }
        if !clean.is_empty() {
            unique_total += clean.len();
            deduped.push(clean);
        }
    }
    if unique_total <= limit {
        let mut merged = Vec::with_capacity(unique_total);
        for group in deduped {
            merged.extend(group);
        }
        return FairSelection {
            paths: sorted_unique(merged),
            dropped: Vec::new(),
            truncated: false,
        };
    }

    deduped.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| cmp_utf16(&a[0], &b[0])));

    let mut quotas = vec![0usize; deduped.len()];
    let mut remaining_budget = limit;
    let mut remaining_groups = deduped.len();
    for (i, group) in deduped.iter().enumerate() {
        let fair_share = remaining_budget / remaining_groups;
        if group.len() <= fair_share {
            quotas[i] = group.len();
            remaining_budget -= group.len();
            remaining_groups -= 1;
            continue;
        }
        let base = remaining_budget / remaining_groups;
        let extra = remaining_budget % remaining_groups;
        let mut rest: Vec<usize> = (i..deduped.len()).collect();
        rest.sort_by(|&a, &b| cmp_utf16(&deduped[a][0], &deduped[b][0]));
        for (j, idx) in rest.into_iter().enumerate() {
            quotas[idx] = base + usize::from(j < extra);
        }
        break;
    }

    let mut picked = Vec::with_capacity(limit);
    let mut dropped = Vec::with_capacity(unique_total.saturating_sub(limit));
    for (mut group, quota) in deduped.into_iter().zip(quotas) {
        if quota == 0 {
            dropped.extend(group);
            continue;
        }
        if quota >= group.len() {
            picked.extend(group);
        } else {
            group.select_nth_unstable_by(quota, |a, b| by_depth_then_utf16(a, b));
            let rest = group.split_off(quota);
            picked.extend(group);
            dropped.extend(rest);
        }
    }
    FairSelection {
        paths: sorted_unique(picked),
        dropped,
        truncated: true,
    }
}

fn has_ancestor_folder(folder: &str, set: &HashSet<String>) -> bool {
    let mut cur = folder_of(folder);
    while !cur.is_empty() {
        if set.contains(cur) {
            return true;
        }
        cur = folder_of(cur);
    }
    false
}

fn first_missing_folder_prefix<'a>(folder: &'a str, known_folders: &HashSet<String>) -> &'a str {
    for (idx, b) in folder.bytes().enumerate() {
        if b == b'/' && idx > 0 {
            let prefix = &folder[..idx];
            if !known_folders.contains(prefix) {
                return prefix;
            }
        }
    }
    folder
}

fn outermost_folders(candidates: HashSet<String>) -> HashSet<String> {
    let mut ordered: Vec<String> = candidates.into_iter().collect();
    ordered.sort_by(|a, b| by_depth_then_utf16(a, b));
    let mut minimal = HashSet::with_capacity(ordered.len());
    for folder in ordered {
        if !has_ancestor_folder(&folder, &minimal) {
            minimal.insert(folder);
        }
    }
    minimal
}

fn collect_partial_folders(
    kept_paths: &[String],
    kept_folders: &[String],
    dropped_paths: &[String],
    extra_partial: &[String],
    limit: usize,
) -> Vec<String> {
    if dropped_paths.is_empty() && extra_partial.is_empty() {
        return Vec::new();
    }
    let mut kept_known = HashSet::new();
    let mut add_ancestors = |folder: &str| {
        let mut cur = folder;
        while !cur.is_empty() && kept_known.insert(cur.to_string()) {
            cur = folder_of(cur);
        }
    };
    for file in kept_paths {
        add_ancestors(folder_of(file));
    }
    for folder in kept_folders {
        add_ancestors(folder);
    }

    let mut candidates = HashSet::new();
    for file in dropped_paths {
        let parent = folder_of(file);
        if !parent.is_empty() {
            candidates.insert(first_missing_folder_prefix(parent, &kept_known).to_string());
        }
    }
    for folder in extra_partial {
        if !folder.is_empty() {
            candidates.insert(first_missing_folder_prefix(folder, &kept_known).to_string());
        }
    }
    if candidates.is_empty() || limit == 0 {
        return Vec::new();
    }

    let mut minimal = outermost_folders(candidates);
    while minimal.len() > limit {
        let max_depth = minimal
            .iter()
            .map(String::as_str)
            .map(path_depth)
            .max()
            .unwrap_or(0);
        if max_depth == 0 {
            let mut sorted: Vec<String> = minimal.into_iter().collect();
            sorted.sort_by(|a, b| cmp_utf16(a, b));
            sorted.truncate(limit);
            return sorted;
        }
        let mut next = HashSet::with_capacity(minimal.len());
        for folder in minimal {
            if path_depth(&folder) == max_depth {
                let parent = folder_of(&folder);
                if !parent.is_empty() {
                    next.insert(parent.to_string());
                }
            } else {
                next.insert(folder);
            }
        }
        minimal = outermost_folders(next);
    }
    let mut sorted: Vec<String> = minimal.into_iter().collect();
    sorted.sort_by(|a, b| cmp_utf16(a, b));
    sorted
}

fn walk_non_git_project(
    canonical_root: &CanonicalRoot,
    limit: usize,
    folder_limit: usize,
    max_depth: usize,
) -> Result<WalkFileList, &'static str> {
    if has_git_context(&canonical_root.path) {
        return Err("needs_host");
    }

    let mut depth = 0usize;
    let mut level: Vec<String> = vec![String::new()];
    let mut dir_group_counts: HashMap<String, usize> = HashMap::new();
    let mut overflow_dir_groups: HashSet<String> = HashSet::new();
    let mut overflow_count = 0usize;
    let mut active_count = 0usize;
    let mut folder_count = 0usize;
    let mut external_symlink_count = 0usize;
    let mut truncated = false;

    let mut dir_order: Vec<String> = Vec::new();
    let mut dir_groups: HashMap<String, Vec<String>> = HashMap::new();
    let mut folders: Vec<String> = Vec::new();
    let mut external_symlinks: Vec<String> = Vec::new();
    let mut partial_folders: Vec<String> = Vec::new();

    while !level.is_empty() && depth <= max_depth {
        level.sort_by(|a, b| cmp_utf16(a, b));
        let current_level = std::mem::take(&mut level);
        let mut next: Vec<String> = Vec::new();

        for directory in &current_level {
            let group_key = directory_group_key(directory);
            if !directory.is_empty() {
                if overflow_dir_groups.contains(group_key) {
                    partial_folders.push(directory.clone());
                    continue;
                }
                let existing = dir_group_counts.get(group_key).copied().unwrap_or(0);
                if existing >= current_cap(limit, overflow_count) {
                    if overflow_dir_groups.insert(group_key.to_string()) {
                        truncated = true;
                        active_count = active_count.saturating_sub(existing);
                        overflow_count += 1;
                    }
                    partial_folders.push(directory.clone());
                    continue;
                }
            }

            let mut dir_path = canonical_root.path.clone();
            if !directory.is_empty() {
                for seg in directory.split('/') {
                    dir_path.push(seg);
                }
            }
            let mut snapshot = match read_dir_snapshot(&dir_path) {
                Ok(snap) => snap,
                Err(err) => {
                    if directory.is_empty() {
                        return Err(if is_gone_error(&err) {
                            "project_unavailable"
                        } else {
                            "request_failed"
                        });
                    }
                    continue;
                }
            };

            if snapshot.total_entries == 0 && !directory.is_empty() {
                if folder_count < folder_limit {
                    folders.push(directory.clone());
                    folder_count += 1;
                }
                continue;
            }

            if snapshot.skipped_invalid_name {
                truncated = true;
            }
            if !directory.is_empty() && snapshot.has_git {
                // Nested git repositories need git ls-files for exact ignore parity.
                return Err("needs_host");
            }

            snapshot.entries.sort_by(|(a, _), (b, _)| cmp_utf16(a, b));
            let cap = current_cap(limit, overflow_count);

            for (name, ft) in snapshot.entries {
                let relative = if directory.is_empty() {
                    name.clone()
                } else {
                    format!("{directory}/{name}")
                };

                if is_dir_entry_symlink(&dir_path, &name, &ft) {
                    if !directory.is_empty() && overflow_dir_groups.contains(group_key) {
                        partial_folders.push(directory.clone());
                        break;
                    }
                    let kind = classify_symlink(&canonical_root.key, &dir_path.join(&name));
                    if kind == Some(LinkKind::ExternalFolder) {
                        if external_symlink_count < folder_limit {
                            external_symlinks.push(relative);
                            external_symlink_count += 1;
                        }
                        continue;
                    }
                    if kind != Some(LinkKind::File) || overflow_dir_groups.contains(group_key) {
                        continue;
                    }
                } else if ft.is_dir() {
                    if !is_skipped_walk_dir(&name)
                        && (directory.is_empty() || !overflow_dir_groups.contains(group_key))
                    {
                        next.push(relative);
                    }
                    continue;
                } else {
                    if overflow_dir_groups.contains(group_key) {
                        if directory.is_empty() {
                            continue;
                        }
                        partial_folders.push(directory.clone());
                        break;
                    }
                    if !ft.is_file() {
                        continue;
                    }
                }

                let existing_count = dir_group_counts.get(group_key).copied().unwrap_or(0);
                if existing_count >= cap {
                    if overflow_dir_groups.insert(group_key.to_string()) {
                        truncated = true;
                        active_count = active_count.saturating_sub(existing_count);
                        overflow_count += 1;
                    }
                    if directory.is_empty() {
                        continue;
                    }
                    partial_folders.push(directory.clone());
                    break;
                }

                if let Some(bucket) = dir_groups.get_mut(group_key) {
                    bucket.push(relative);
                } else {
                    let owned_key = group_key.to_string();
                    dir_order.push(owned_key.clone());
                    dir_groups.insert(owned_key, vec![relative]);
                }
                *dir_group_counts.entry(group_key.to_string()).or_insert(0) += 1;
                active_count += 1;
            }
        }

        if depth >= 1 && active_count > limit {
            if !next.is_empty() {
                truncated = true;
                partial_folders.extend(next);
            }
            break;
        }
        level = next;
        depth += 1;
    }

    let mut groups = Vec::with_capacity(dir_order.len());
    for key in dir_order {
        if let Some(bucket) = dir_groups.remove(&key) {
            groups.push(bucket);
        }
    }
    let own_folders = sorted_unique(folders);
    let selected = select_fair_paths(groups, limit);
    let partial = collect_partial_folders(
        &selected.paths,
        &own_folders,
        &selected.dropped,
        &partial_folders,
        folder_limit,
    );
    let partial_opt = (!partial.is_empty()).then_some(partial);
    let ext_opt = if !external_symlinks.is_empty() {
        let mut sorted = sorted_unique(external_symlinks);
        sorted.truncate(folder_limit);
        (!sorted.is_empty()).then_some(sorted)
    } else {
        None
    };

    Ok(WalkFileList {
        paths: selected.paths,
        folders: own_folders,
        ignored: None,
        ignored_folders: None,
        partial_folders: partial_opt,
        external_symlinks: ext_opt,
        truncated: truncated || selected.truncated,
    })
}

fn list_project_tree(
    canonical_root: &CanonicalRoot,
    limit: usize,
    folder_limit: usize,
    max_depth: usize,
) -> Result<WalkFileList, &'static str> {
    if has_git_context(&canonical_root.path) {
        git_list::list_git_project(canonical_root, limit, folder_limit, max_depth)
    } else {
        walk_non_git_project(canonical_root, limit, folder_limit, max_depth)
    }
}

fn handle_list(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &[], &["known", "root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let known = match body.get("known") {
        None => None,
        Some(v) => {
            let s = v.as_str().ok_or("invalid_request")?;
            if !is_valid_digest(s) {
                return Err("invalid_request");
            }
            Some(s)
        }
    };

    let canonical_root = validate_root(&target_root)?;
    let list = list_project_tree(
        &canonical_root,
        FILE_LIST_LIMIT,
        FOLDER_LIMIT,
        MAX_WALK_DEPTH,
    )?;
    let serialized = serde_json::to_string(&list).map_err(|_| "request_failed")?;
    let digest = sha256_hex(serialized.as_bytes())[..32].to_string();

    if known == Some(digest.as_str()) {
        return Ok(json!({
            "paths": [],
            "folders": [],
            "ignored": [],
            "ignoredFolders": [],
            "externalSymlinks": [],
            "truncated": list.truncated,
            "unchanged": true,
            "digest": digest,
        }));
    }

    Ok(project_listing_wire(
        list.paths,
        list.folders,
        list.ignored.unwrap_or_default(),
        list.ignored_folders.unwrap_or_default(),
        list.partial_folders,
        list.external_symlinks.unwrap_or_default(),
        list.truncated,
        Some(digest),
    ))
}

// ---------------------------------------------------------------------------
// Actions: read and probe
// ---------------------------------------------------------------------------

enum ReadOutcome {
    Text {
        size: u64,
        encoding: &'static str,
        text: String,
        redacted: bool,
        version: Option<String>,
    },
    Binary {
        size: u64,
        version: String,
    },
    TooLarge {
        size: u64,
        limit: u64,
    },
    Directory,
}

fn read_non_media_file(
    canonical_root: &CanonicalRoot,
    rel: &str,
    editor: bool,
) -> Result<ReadOutcome, &'static str> {
    if !editor && is_sensitive_file(rel) {
        return Err("operation_restricted");
    }
    let target = resolve_confined(canonical_root, rel, !editor)?;
    let (mut file, meta) = match open_verified_regular_file(&target) {
        Ok(pair) => pair,
        Err("is_directory") => return Ok(ReadOutcome::Directory),
        Err(code) => return Err(code),
    };

    let limit = file_read_limit(rel);
    let reported_size = meta.len();
    if reported_size > limit {
        return Ok(ReadOutcome::TooLarge {
            size: reported_size,
            limit,
        });
    }

    let (bytes, exceeded) = read_bounded(&mut file, limit)?;
    if exceeded {
        let size = file
            .metadata()
            .map(|m| m.len())
            .unwrap_or(bytes.len() as u64)
            .max(bytes.len() as u64);
        return Ok(ReadOutcome::TooLarge { size, limit });
    }

    let size = bytes.len() as u64;
    let (raw_text, encoding, version) = if has_utf16_bom(&bytes) {
        // A BOM determines the byte order. Saves always write UTF-8, so never
        // grant an editable version for UTF-16, even in the raw editor.
        let (decoder, name) = if bytes[0] == 0xff {
            (encoding_rs::UTF_16LE, "utf-16le")
        } else {
            (encoding_rs::UTF_16BE, "utf-16be")
        };
        let text = decoder
            .decode_without_bom_handling_and_without_replacement(&bytes[2..])
            .filter(|s| !s.contains(['\0', '\u{fffe}', '\u{ffff}']))
            .ok_or("needs_host")?;
        (text.into_owned(), name, None)
    } else {
        let version = sha256_hex(&bytes);
        if has_binary_nul(&bytes) {
            return Ok(ReadOutcome::Binary { size, version });
        }
        let text = String::from_utf8(bytes).map_err(|_| "needs_host")?;
        (text, "utf-8", Some(version))
    };

    let (text, redacted) = if editor {
        (raw_text, false)
    } else {
        let safe_text = redact_log_text(&raw_text);
        let redacted = safe_text != raw_text || safe_text.contains(REDACTED);
        (safe_text, redacted)
    };
    Ok(ReadOutcome::Text {
        size,
        encoding,
        text,
        redacted,
        version: version.filter(|_| !redacted),
    })
}

fn handle_read(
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
    if !editor && is_sensitive_file(rel) {
        return Err("operation_restricted");
    }
    if roots::has_encoding_override(profile, base, &target_root, rel)? {
        return Err("needs_host");
    }
    let canonical_root = validate_root(&target_root)?;

    match read_non_media_file(&canonical_root, rel, editor)? {
        ReadOutcome::Directory => Err("invalid_request"),
        ReadOutcome::TooLarge { size, limit } => Ok(json!({
            "kind": "too-large",
            "size": size,
            "limit": limit,
        })),
        ReadOutcome::Binary { size, .. } => Ok(json!({
            "kind": "binary",
            "size": size,
            "encoding": { "used": null, "chosen": null },
        })),
        ReadOutcome::Text {
            size,
            encoding,
            text,
            redacted,
            version,
        } => Ok(json!({
            "kind": "text",
            "size": size,
            "text": text,
            "redacted": redacted,
            "version": version,
            "encoding": { "used": encoding, "chosen": null },
        })),
    }
}

fn handle_probe(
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
    if !editor && is_sensitive_file(rel) {
        return Err("operation_restricted");
    }
    if roots::has_encoding_override(profile, base, &target_root, rel)? {
        return Err("needs_host");
    }
    let canonical_root = validate_root(&target_root)?;

    match read_non_media_file(&canonical_root, rel, editor)? {
        ReadOutcome::Directory => Ok(json!({ "kind": "directory" })),
        ReadOutcome::TooLarge { size, limit } => Ok(json!({
            "kind": "too-large",
            "size": size,
            "limit": limit,
        })),
        ReadOutcome::Binary { size, version } => Ok(json!({
            "kind": "binary",
            "size": size,
            "version": version,
            "encoding": { "used": null, "chosen": null },
        })),
        ReadOutcome::Text {
            size,
            redacted,
            version,
            ..
        } => Ok(json!({
            "kind": "text",
            "size": size,
            "version": version,
            "redacted": redacted,
        })),
    }
}

// ---------------------------------------------------------------------------
// Action: preview (non-media + bounded static inline images)
// ---------------------------------------------------------------------------

enum MediaExtensionClass {
    None,
    InlineImage,
    OtherMediaOrDoc,
}

fn classify_media_extension(rel: &str) -> MediaExtensionClass {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    let Some((stem, ext)) = base.rsplit_once('.') else {
        return MediaExtensionClass::None;
    };
    let ext_lower = ext.to_ascii_lowercase();
    if matches!(ext_lower.as_str(), "pdf" | "docx" | "xlsx" | "xls" | "pptx") {
        return MediaExtensionClass::OtherMediaOrDoc;
    }
    if stem.is_empty() {
        return MediaExtensionClass::None;
    }
    match ext_lower.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => MediaExtensionClass::InlineImage,
        "avif" | "bmp" | "ico" | "svg" | "mp3" | "wav" | "m4a" | "aac" | "ogg" | "oga" | "opus"
        | "flac" | "weba" | "mp4" | "m4v" | "webm" | "mov" | "mkv" => {
            MediaExtensionClass::OtherMediaOrDoc
        }
        _ => MediaExtensionClass::None,
    }
}

fn detect_inline_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xff && bytes[1] == 0xd8 && bytes[2] == 0xff {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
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

fn media_image_fallback(
    mime: &str,
    size: u64,
    dims: Option<(u32, u32)>,
    too_large: bool,
    reason: &str,
) -> Value {
    let mut out = Map::new();
    out.insert("kind".to_string(), json!("media"));
    out.insert("mediaKind".to_string(), json!("image"));
    out.insert("mimeType".to_string(), json!(mime));
    out.insert("size".to_string(), json!(size));
    if let Some((w, h)) = dims {
        out.insert("width".to_string(), json!(w));
        out.insert("height".to_string(), json!(h));
    }
    out.insert("tooLarge".to_string(), json!(too_large));
    if too_large {
        out.insert("limit".to_string(), json!(IMAGE_PREVIEW_LIMIT));
    }
    out.insert("reason".to_string(), json!(reason));
    Value::Object(out)
}

fn handle_preview(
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

    match classify_media_extension(rel) {
        MediaExtensionClass::OtherMediaOrDoc => Err("needs_host"),
        MediaExtensionClass::None => {
            if roots::has_encoding_override(profile, base, &target_root, rel)? {
                return Err("needs_host");
            }
            // Check canonical target against sensitiveFile even when editor is true.
            let _ = resolve_confined(&canonical_root, rel, true)?;
            match read_non_media_file(&canonical_root, rel, editor)? {
                ReadOutcome::Directory => Err("invalid_request"),
                ReadOutcome::TooLarge { size, limit } => Ok(json!({
                    "kind": "too-large",
                    "size": size,
                    "limit": limit,
                })),
                ReadOutcome::Binary { size, .. } => Ok(json!({
                    "kind": "binary",
                    "size": size,
                    "encoding": { "used": null, "chosen": null },
                })),
                ReadOutcome::Text {
                    size,
                    encoding,
                    text,
                    redacted,
                    version,
                } => Ok(json!({
                    "kind": "text",
                    "size": size,
                    "text": text,
                    "redacted": redacted,
                    "version": version,
                    "encoding": { "used": encoding, "chosen": null },
                })),
            }
        }
        MediaExtensionClass::InlineImage => {
            // Delegate symlinked paths so host media grant fallback behavior matches exactly.
            let strict = match resolve_strict(&canonical_root, rel, false, true) {
                Ok(entry) => entry,
                Err("not_found") => return Err("not_found"),
                Err(_) => return Err("needs_host"),
            };
            let (mut file, meta) = match open_verified_regular_file(&strict.canonical) {
                Ok(pair) => pair,
                Err("is_directory") => return Err("invalid_request"),
                Err(code) => return Err(code),
            };
            let size = meta.len();
            if size == 0 {
                return Err("needs_host");
            }
            if size > IMAGE_PREVIEW_LIMIT {
                let (head, _) = read_bounded(&mut file, MEDIA_HEAD_BYTES as u64)?;
                let Some(mime) = detect_inline_image_mime(&head) else {
                    return Err("needs_host");
                };
                if mime == "image/jpeg" {
                    // Oversized JPEG header dimensions may depend on EXIF orientation.
                    return Err("needs_host");
                }
                let dims = match inspect_image_bytes(mime, &head) {
                    InspectedImage::Ok { width, height }
                    | InspectedImage::TooLarge { width, height } => Some((width, height)),
                    InspectedImage::Animated {
                        width: Some(w),
                        height: Some(h),
                    } => Some((w, h)),
                    _ => None,
                };
                return Ok(media_image_fallback(mime, size, dims, true, "too-large"));
            }

            let (bytes, exceeded) = read_bounded(&mut file, IMAGE_PREVIEW_LIMIT)?;
            if exceeded {
                let Some(mime) = detect_inline_image_mime(&bytes) else {
                    return Err("needs_host");
                };
                let actual = file
                    .metadata()
                    .map(|m| m.len())
                    .unwrap_or(bytes.len() as u64)
                    .max(bytes.len() as u64);
                return Ok(media_image_fallback(mime, actual, None, true, "too-large"));
            }
            let Some(mime) = detect_inline_image_mime(&bytes) else {
                // Extension claimed image, but bytes are not image; host falls back to non-media.
                return Err("needs_host");
            };
            match inspect_image_bytes(mime, &bytes) {
                InspectedImage::Ok { width, height } => Ok(json!({
                    "kind": "image",
                    "mimeType": mime,
                    "size": bytes.len(),
                    "width": width,
                    "height": height,
                    "data": BASE64_STANDARD.encode(&bytes),
                })),
                InspectedImage::TooLarge { width, height } => Ok(media_image_fallback(
                    mime,
                    bytes.len() as u64,
                    Some((width, height)),
                    true,
                    "too-large",
                )),
                InspectedImage::Animated { width, height } => Ok(media_image_fallback(
                    mime,
                    bytes.len() as u64,
                    width.zip(height),
                    false,
                    "animated",
                )),
                InspectedImage::Unsupported => Ok(media_image_fallback(
                    mime,
                    bytes.len() as u64,
                    None,
                    false,
                    "unsupported",
                )),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Action: search (non-git literal case-insensitive scan)
// ---------------------------------------------------------------------------

fn check_search_query(value: &Value) -> Result<String, &'static str> {
    let raw = value.as_str().ok_or("invalid_request")?;
    if raw.contains('\0') || raw.contains('\r') || raw.contains('\n') {
        return Err("invalid_request");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("invalid_request");
    }
    if trimmed.chars().count() > SEARCH_QUERY_MAX_CHARS || trimmed.len() > SEARCH_QUERY_MAX_BYTES {
        return Err("text_too_long");
    }
    Ok(trimmed.to_string())
}

fn find_ascii_ignore_case(haystack: &[u8], needle_lower: &[u8]) -> Option<usize> {
    let nlen = needle_lower.len();
    if nlen == 0 {
        return Some(0);
    }
    if nlen > haystack.len() {
        return None;
    }
    let first_lower = needle_lower[0];
    let first_upper = first_lower.to_ascii_uppercase();
    if nlen == 1 {
        return haystack
            .iter()
            .position(|&b| b == first_lower || b == first_upper);
    }
    let last_idx = nlen - 1;
    let last_lower = needle_lower[last_idx];
    let last_upper = last_lower.to_ascii_uppercase();
    let last_start = haystack.len() - nlen;
    for i in 0..=last_start {
        let first = haystack[i];
        if first == first_lower || first == first_upper {
            let last = haystack[i + last_idx];
            if (last == last_lower || last == last_upper)
                && haystack[i + 1..i + last_idx]
                    .iter()
                    .zip(&needle_lower[1..last_idx])
                    .all(|(&h, &n)| h.to_ascii_lowercase() == n)
            {
                return Some(i);
            }
        }
    }
    None
}

fn find_first_match_u16(
    text: &str,
    text_u16_len: usize,
    lower_query: &str,
) -> Option<(usize, usize)> {
    if lower_query.is_empty() {
        return None;
    }
    let lower_text = text.to_lowercase();
    let match_byte_at = lower_text.find(lower_query)?;
    let match_u16_at = lower_text[..match_byte_at].encode_utf16().count();
    let lower_query_u16_len = lower_query.encode_utf16().count();
    let lower_text_u16_len = match_u16_at + lower_text[match_byte_at..].encode_utf16().count();

    if lower_text_u16_len == text_u16_len {
        return Some((
            match_u16_at,
            text_u16_len.min(match_u16_at + lower_query_u16_len),
        ));
    }

    let match_end_in_lower = match_u16_at + lower_query_u16_len;
    let mut lower_offset = 0usize;
    let mut u16_pos = 0usize;
    let mut start: Option<usize> = None;
    let mut end = text_u16_len;
    for ch in text.chars() {
        let step = ch.len_utf16();
        let folded_len: usize = ch.to_lowercase().map(char::len_utf16).sum();
        let next_lower_offset = lower_offset + folded_len;
        if start.is_none() && next_lower_offset > match_u16_at {
            start = Some(u16_pos);
        }
        if start.is_some() && next_lower_offset >= match_end_in_lower {
            end = u16_pos + step;
            break;
        }
        lower_offset = next_lower_offset;
        u16_pos += step;
    }
    start.map(|s| (s, end))
}

fn format_match_preview(line: &str, lower_query: &str, max_chars: usize) -> String {
    let text = line.strip_suffix('\r').unwrap_or(line);
    if max_chars == 0 {
        return String::new();
    }
    let text_u16_len = utf16_len(text);
    if text_u16_len <= max_chars {
        return text.to_string();
    }
    if max_chars == 1 {
        return ELLIPSIS.to_string();
    }

    let mut u16_to_byte = Vec::with_capacity(text_u16_len + 1);
    for (byte_idx, ch) in text.char_indices() {
        u16_to_byte.push(Some(byte_idx));
        if ch.len_utf16() == 2 {
            u16_to_byte.push(None);
        }
    }
    u16_to_byte.push(Some(text.len()));

    let Some((match_start, match_end)) = find_first_match_u16(text, text_u16_len, lower_query)
    else {
        let mut end = max_chars - 1;
        if end > 0 && end < text_u16_len && u16_to_byte[end].is_none() {
            end -= 1;
        }
        let end_byte = u16_to_byte[end].unwrap_or(text.len());
        return format!("{}{ELLIPSIS}", &text[..end_byte]);
    };

    let match_len = match_end - match_start;
    let remaining_after = text_u16_len - match_end;
    let max_body_leading_only = max_chars - 1;
    let max_body_both = max_chars.saturating_sub(2);
    let balanced_lead = if match_len >= max_body_both {
        0
    } else {
        FILE_MATCH_LEAD_CHARS.min((max_body_both - match_len) / 2)
    };
    let tail_fits_lead = FILE_MATCH_LEAD_CHARS.min(
        max_body_leading_only
            .saturating_sub(match_len)
            .saturating_sub(remaining_after),
    );
    let lead = balanced_lead.max(tail_fits_lead);

    let mut start = if match_start <= lead + 1 && match_end < max_chars {
        0
    } else {
        match_start.saturating_sub(lead)
    };
    if start > 0 && start < text_u16_len && u16_to_byte[start].is_none() {
        start = if start < match_start {
            start + 1
        } else {
            start - 1
        };
    }
    if start > 0 {
        while start < match_start {
            let Some(start_byte) = u16_to_byte[start] else {
                break;
            };
            let Some(ch) = text[start_byte..].chars().next() else {
                break;
            };
            if is_js_whitespace(ch) {
                start += ch.len_utf16();
            } else {
                break;
            }
        }
    }

    let has_leading = start > 0;
    let available = max_chars - usize::from(has_leading);
    let mut has_trailing = text_u16_len - start > available;
    let mut body_limit = available;
    if has_trailing && available >= 2 {
        body_limit = available - 1;
    } else if has_trailing {
        has_trailing = false;
    }

    let mut end = text_u16_len.min(start + body_limit);
    if end > start && end < text_u16_len && u16_to_byte[end].is_none() {
        end -= 1;
    }
    if end == start && has_trailing {
        has_trailing = false;
        end = text_u16_len.min(start + available);
        if end > start && end < text_u16_len && u16_to_byte[end].is_none() {
            end -= 1;
        }
    }
    if has_trailing {
        let min_end = end.min(match_end);
        while end > min_end {
            let Some(end_byte) = u16_to_byte[end] else {
                break;
            };
            let Some(ch) = text[..end_byte].chars().next_back() else {
                break;
            };
            if is_js_whitespace(ch) {
                end -= ch.len_utf16();
            } else {
                break;
            }
        }
    }

    let start_byte = u16_to_byte[start].unwrap_or(0);
    let end_byte = u16_to_byte[end].unwrap_or(text.len());
    let mut out = String::new();
    if has_leading {
        out.push_str(ELLIPSIS);
    }
    out.push_str(&text[start_byte..end_byte]);
    if has_trailing {
        out.push_str(ELLIPSIS);
    }
    out
}

fn sanitize_match_text(value: &str) -> String {
    let mut cleaned = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\0' | '\r' | '\n') {
            cleaned.push(' ');
        } else if !is_bidi_control(ch) {
            cleaned.push(ch);
        }
    }
    let redacted = redact_log_text(&cleaned);
    if redacted.len() <= FILE_MATCH_CHARS {
        return redacted;
    }
    let mut count = 0usize;
    let mut cut = redacted.len();
    for (idx, _) in redacted.char_indices() {
        if count == FILE_MATCH_CHARS {
            cut = idx;
            break;
        }
        count += 1;
    }
    redacted[..cut].to_string()
}

fn handle_search(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["query"], &["root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let query = check_search_query(body.get("query").ok_or("invalid_request")?)?;
    let canonical_root = validate_root(&target_root)?;

    if has_git_context(&canonical_root.path) {
        return git_list::search_git_project(&canonical_root, &query);
    }

    let walked = walk_non_git_project(
        &canonical_root,
        SEARCH_SCAN_FILES,
        FOLDER_LIMIT,
        MAX_WALK_DEPTH,
    )?;
    let lower_query = query.to_lowercase();
    let lower_query_ascii = lower_query.is_ascii();
    let lower_query_bytes = lower_query.as_bytes();

    let mut matches: Vec<Value> = Vec::new();
    let mut seen: HashSet<(String, u64)> = HashSet::new();
    let mut truncated = walked.truncated;
    let mut remaining_scan_bytes = SEARCH_SCAN_BYTES;
    let mut remaining_wire_bytes = SEARCH_RESPONSE_MAX_BYTES;

    'files: for rel in &walked.paths {
        if matches.len() >= FILE_SEARCH_LIMIT && truncated {
            break;
        }
        if !is_safe_path(rel) || is_sensitive_file(rel) {
            continue;
        }
        let Ok(target) = resolve_confined(&canonical_root, rel, true) else {
            continue;
        };
        let Ok((mut file, meta)) = open_verified_regular_file(&target) else {
            continue;
        };
        let actual_size = meta.len();
        if actual_size == 0 {
            continue;
        }
        let limit = file_read_limit(rel);
        if actual_size > limit {
            if !truncated {
                let probe_len = actual_size.min(BINARY_PROBE_BYTES as u64);
                if let Ok((probe, _)) = read_bounded(&mut file, probe_len) {
                    if !has_binary_nul(&probe) {
                        truncated = true;
                    }
                }
            }
            continue;
        }
        if remaining_scan_bytes == 0 {
            let probe_len = actual_size.min(BINARY_PROBE_BYTES as u64);
            if let Ok((probe, _)) = read_bounded(&mut file, probe_len) {
                if !has_binary_nul(&probe) {
                    truncated = true;
                    break;
                }
            }
            continue;
        }
        let Ok((bytes, exceeded)) = read_bounded(&mut file, limit) else {
            continue;
        };
        if exceeded {
            if !has_binary_nul(&bytes) {
                truncated = true;
            }
            continue;
        }
        if has_binary_nul(&bytes) {
            continue;
        }
        if (bytes.len() as u64) > remaining_scan_bytes {
            truncated = true;
            break;
        }
        remaining_scan_bytes -= bytes.len() as u64;

        let text = String::from_utf8_lossy(&bytes);
        for (line_num, line) in (1u64..).zip(text.split('\n')) {
            if line.is_empty() {
                continue;
            }
            let matched = if lower_query_ascii && line.is_ascii() {
                find_ascii_ignore_case(line.as_bytes(), lower_query_bytes).is_some()
            } else {
                line.to_lowercase().contains(&lower_query)
            };
            if !matched {
                continue;
            }
            if !seen.insert((rel.clone(), line_num)) {
                continue;
            }
            if matches.len() >= FILE_SEARCH_LIMIT {
                truncated = true;
                break 'files;
            }
            let preview = format_match_preview(line, &lower_query, FILE_MATCH_CHARS);
            let sanitized = sanitize_match_text(&preview);
            let cost = rel.len() + sanitized.len() + 16;
            if cost > remaining_wire_bytes {
                truncated = true;
                break 'files;
            }
            remaining_wire_bytes -= cost;
            matches.push(json!({
                "path": rel,
                "line": line_num,
                "text": sanitized,
            }));
        }
    }

    Ok(json!({
        "matches": matches,
        "truncated": truncated,
    }))
}

// ---------------------------------------------------------------------------
// Action: linkTarget
// ---------------------------------------------------------------------------

fn handle_link_target(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &["root"])?;
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    let canonical_root = validate_root(&target_root)?;

    let mut current = canonical_root.path.clone();
    for seg in rel.split('/') {
        let next = current.join(seg);
        let real = match fs::canonicalize(&next) {
            Ok(p) => p,
            Err(err) if is_gone_error(&err) => return Ok(json!({ "kind": "missing" })),
            Err(err) if is_loop_error(&err) => return Ok(json!({ "kind": "loop" })),
            Err(_) => return Err("request_failed"),
        };
        let real_key = path_key(&real);
        if within_key(&canonical_root.key, &real_key) {
            current = real;
            continue;
        }
        let meta = match fs::metadata(&real) {
            Ok(m) => m,
            Err(err) if is_gone_error(&err) => return Ok(json!({ "kind": "missing" })),
            Err(err) if is_loop_error(&err) => return Ok(json!({ "kind": "loop" })),
            Err(_) => return Err("request_failed"),
        };
        if !meta.is_dir() {
            return Ok(json!({ "kind": "file" }));
        }
        // Outside folder requires project catalog lookup for `add` state.
        return Err("needs_host");
    }

    Ok(json!({ "kind": "inside" }))
}

// ---------------------------------------------------------------------------
// Action: attachmentMeta (in-project local metadata only)
// ---------------------------------------------------------------------------

fn guess_attachment_mime(file_path: &str) -> Option<&'static str> {
    let (_, ext) = file_path.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        "pdf" => Some("application/pdf"),
        "docx" => Some(DOCX_TYPE),
        "xlsx" => Some(XLSX_TYPE),
        "pptx" => Some(PPTX_TYPE),
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "m4a" => Some("audio/mp4"),
        "ogg" | "oga" | "opus" => Some("audio/ogg"),
        "flac" => Some("audio/flac"),
        "mp4" | "m4v" => Some("video/mp4"),
        "mov" => Some("video/quicktime"),
        "webm" => Some("video/webm"),
        "mkv" => Some("video/x-matroska"),
        "md" | "markdown" => Some("text/markdown"),
        "csv" => Some("text/csv"),
        "json" => Some("application/json"),
        "html" | "htm" => Some("text/html"),
        "txt" | "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "go" | "css" | "toml" | "yaml"
        | "yml" => Some("text/plain"),
        _ => None,
    }
}

fn attachment_embed_mode(is_directory: bool, mime_type: Option<&str>, size: u64) -> &'static str {
    if is_directory {
        return "link";
    }
    if let Some(mime) = mime_type {
        if (mime.starts_with("text/") || mime == "application/json" || mime == "image/svg+xml")
            && size <= EMBED_BYTES
        {
            return "inline-text";
        }
        if (mime.starts_with("image/")
            || mime.starts_with("audio/")
            || mime.starts_with("video/")
            || mime == "application/pdf")
            && size <= MEDIA_EMBED_BYTES
        {
            return "inline-media";
        }
    }
    "link"
}

fn is_model_image_type(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

fn handle_attachment_meta(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path"], &["outside", "root"])?;
    let outside = match body.get("outside") {
        None => false,
        Some(v) => v.as_bool().ok_or("invalid_request")?,
    };
    if outside {
        return Err("needs_host");
    }
    let target_root =
        roots::resolve_target_root(profile, base, workspace_root, project, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    if is_sensitive_file(rel) {
        return Err("operation_restricted");
    }
    let canonical_root = validate_root(&target_root)?;
    let resolved = resolve_strict(&canonical_root, rel, true, true)?;
    let size = if resolved.is_dir {
        0
    } else {
        resolved.meta.len()
    };
    let mime_type = if resolved.is_dir {
        None
    } else {
        guess_attachment_mime(rel)
    };
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let abs_display = if cfg!(windows) {
        strip_windows_prefix(&resolved.canonical.to_string_lossy())
    } else {
        resolved.canonical.to_string_lossy().into_owned()
    };
    let within_limit = match mime_type {
        Some(m) if is_model_image_type(m) => size <= ATTACHMENT_BYTES,
        _ => true,
    };

    Ok(json!({
        "path": rel,
        "absolutePath": abs_display,
        "name": name,
        "size": size,
        "isDirectory": resolved.is_dir,
        "mimeType": mime_type,
        "embedMode": attachment_embed_mode(resolved.is_dir, mime_type, size),
        "withinLimit": within_limit,
        "localOpenable": true,
    }))
}

// ---------------------------------------------------------------------------
// Secret & home-folder redaction parity with `src/shared/log/redact.ts`
// ---------------------------------------------------------------------------

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn is_word_boundary_before(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || !is_word_byte(bytes[idx - 1])
}

fn is_word_boundary_after(bytes: &[u8], idx: usize) -> bool {
    idx >= bytes.len() || !is_word_byte(bytes[idx])
}

fn is_word_or_camel_boundary(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = bytes[idx - 1];
    let prev_lower = prev.is_ascii_lowercase();
    let prev_upper = prev.is_ascii_uppercase();
    if !prev_lower && !prev_upper {
        return true;
    }
    let first = bytes[idx];
    let first_upper = first.is_ascii_uppercase();
    if prev_lower && first_upper {
        return true;
    }
    if prev_upper && first_upper {
        return bytes.get(idx + 1).is_some_and(u8::is_ascii_lowercase);
    }
    false
}

fn is_plain_value(inner: &str, mask_numbers: bool) -> bool {
    if inner.is_empty() {
        return true;
    }
    if inner.eq_ignore_ascii_case("true")
        || inner.eq_ignore_ascii_case("false")
        || inner.eq_ignore_ascii_case("null")
        || inner.eq_ignore_ascii_case("undefined")
        || inner.eq_ignore_ascii_case("none")
        || inner.eq_ignore_ascii_case(REDACTED)
        || inner.bytes().all(|b| b == b'*')
    {
        return true;
    }
    if !mask_numbers && is_unsigned_number(inner) {
        return true;
    }
    false
}

fn is_unsigned_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    let mut saw_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        saw_digit = true;
        i += 1;
    }
    if !saw_digit {
        return false;
    }
    if i == bytes.len() {
        return true;
    }
    if bytes[i] != b'.' || i + 1 >= bytes.len() {
        return false;
    }
    bytes[i + 1..].iter().all(u8::is_ascii_digit)
}

fn is_signed_number(s: &str) -> bool {
    let rest = s.strip_prefix('-').unwrap_or(s);
    is_unsigned_number(rest)
}

fn is_closing_delim(text: &str, mut idx: usize) -> bool {
    let bytes = text.as_bytes();
    while idx < bytes.len() && is_ascii_ws(bytes[idx]) {
        idx += 1;
    }
    idx >= bytes.len() || matches!(bytes[idx], b',' | b'}' | b']')
}

#[derive(Clone, Copy)]
enum UnquotedMode {
    Secret,
    Auth,
    CookieHeader,
}

struct ScannedValue<'a> {
    open: &'static str,
    inner: &'a str,
    close: &'static str,
    end: usize,
}

fn scan_value<'a>(
    text: &'a str,
    start: usize,
    key_quoted: bool,
    mode: UnquotedMode,
) -> Option<ScannedValue<'a>> {
    let bytes = text.as_bytes();
    if start >= bytes.len() {
        return None;
    }
    if bytes[start..].starts_with(b"\\\"") {
        if !key_quoted && is_closing_delim(text, start + 2) {
            return None;
        }
        let mut i = start + 2;
        while i < bytes.len() {
            let b = bytes[i];
            if matches!(b, b'\r' | b'\n' | b'"') {
                break;
            }
            if b == b'\\' {
                let next = bytes.get(i + 1).copied();
                if next == Some(b'"') {
                    return Some(ScannedValue {
                        open: "\\\"",
                        inner: &text[start + 2..i],
                        close: "\\\"",
                        end: i + 2,
                    });
                }
                if next == Some(b'\\') {
                    let third = bytes.get(i + 2).copied();
                    if third == Some(b'"') {
                        break;
                    }
                    if third == Some(b'\\')
                        && matches!(bytes.get(i + 3).copied(), Some(b'"' | b'\\'))
                    {
                        i += 4;
                        continue;
                    }
                    if third.is_some_and(|c| !matches!(c, b'\\' | b'\r' | b'\n')) {
                        i += 3;
                        continue;
                    }
                    i += 2;
                    continue;
                }
                if next.is_some_and(|c| !matches!(c, b'\r' | b'\n')) {
                    i += 2;
                    continue;
                }
                break;
            }
            i += 1;
        }
        return Some(ScannedValue {
            open: "\\\"",
            inner: &text[start + 2..i],
            close: "",
            end: i,
        });
    }

    if bytes[start] == b'"' {
        if !key_quoted && is_closing_delim(text, start + 1) {
            return None;
        }
        let mut i = start + 1;
        while i < bytes.len() {
            let b = bytes[i];
            if matches!(b, b'\r' | b'\n') {
                break;
            }
            if b == b'\\' {
                if bytes
                    .get(i + 1)
                    .is_some_and(|&c| !matches!(c, b'\r' | b'\n'))
                {
                    i += 2;
                    continue;
                }
                break;
            }
            if b == b'"' {
                return Some(ScannedValue {
                    open: "\"",
                    inner: &text[start + 1..i],
                    close: "\"",
                    end: i + 1,
                });
            }
            i += 1;
        }
        return Some(ScannedValue {
            open: "\"",
            inner: &text[start + 1..i],
            close: "",
            end: i,
        });
    }

    if bytes[start] == b'\'' {
        if !key_quoted && is_closing_delim(text, start + 1) {
            return None;
        }
        let mut i = start + 1;
        let mut first_double: Option<usize> = None;
        while i < bytes.len() {
            let b = bytes[i];
            if matches!(b, b'\r' | b'\n') {
                break;
            }
            if b == b'\\' {
                if bytes
                    .get(i + 1)
                    .is_some_and(|&c| !matches!(c, b'\r' | b'\n'))
                {
                    i += 2;
                    continue;
                }
                break;
            }
            if b == b'\'' {
                return Some(ScannedValue {
                    open: "'",
                    inner: &text[start + 1..i],
                    close: "'",
                    end: i + 1,
                });
            }
            if b == b'"' && first_double.is_none() {
                first_double = Some(i);
            }
            i += 1;
        }
        let end = first_double.unwrap_or(i);
        return Some(ScannedValue {
            open: "'",
            inner: &text[start + 1..end],
            close: "",
            end,
        });
    }

    let mut i = start;
    match mode {
        UnquotedMode::Secret => {
            while i < bytes.len()
                && !is_ascii_ws(bytes[i])
                && !matches!(
                    bytes[i],
                    b'"' | b'\'' | b'&' | b',' | b';' | b'{' | b'}' | b'[' | b']'
                )
            {
                i += 1;
            }
        }
        UnquotedMode::Auth => {
            while i < bytes.len()
                && !is_ascii_ws(bytes[i])
                && !matches!(
                    bytes[i],
                    b'"' | b'\'' | b',' | b';' | b'{' | b'}' | b'[' | b']'
                )
            {
                i += 1;
            }
        }
        UnquotedMode::CookieHeader => {
            while i < bytes.len() {
                let b = bytes[i];
                if matches!(b, b'\r' | b'\n' | b'"' | b'\'' | b'{' | b'}' | b'[' | b']') {
                    break;
                }
                if b == b'\\' {
                    if matches!(bytes.get(i + 1), Some(b'\\' | b'"' | b'\'')) {
                        break;
                    }
                    i += 1;
                    continue;
                }
                i += 1;
            }
        }
    }
    if i == start {
        return None;
    }
    Some(ScannedValue {
        open: "",
        inner: &text[start..i],
        close: "",
        end: i,
    })
}

fn split_bearer_scheme(inner: &str) -> Option<(&str, &str)> {
    let bytes = inner.as_bytes();
    let scheme_len = if bytes.len() > 6 && bytes[..6].eq_ignore_ascii_case(b"bearer") {
        6
    } else if bytes.len() > 5 && bytes[..5].eq_ignore_ascii_case(b"basic") {
        5
    } else {
        return None;
    };
    let mut ws_end = scheme_len;
    while ws_end < bytes.len() && is_ascii_ws(bytes[ws_end]) {
        ws_end += 1;
    }
    if ws_end == scheme_len || ws_end >= bytes.len() {
        return None;
    }
    Some((&inner[..scheme_len], &inner[scheme_len..ws_end]))
}

fn format_redacted_value(
    scanned: &ScannedValue<'_>,
    preserve_bearer_scheme: bool,
    mask_numbers: bool,
) -> Option<String> {
    if scanned.inner.is_empty() {
        return None;
    }
    if preserve_bearer_scheme {
        if scanned.open.is_empty() {
            let starts_scheme = (scanned.inner.len() >= 6
                && scanned.inner.as_bytes()[..6].eq_ignore_ascii_case(b"bearer")
                && is_word_boundary_after(scanned.inner.as_bytes(), 6))
                || (scanned.inner.len() >= 5
                    && scanned.inner.as_bytes()[..5].eq_ignore_ascii_case(b"basic")
                    && is_word_boundary_after(scanned.inner.as_bytes(), 5));
            return if !starts_scheme && !is_plain_value(scanned.inner, mask_numbers) {
                Some(REDACTED.to_string())
            } else {
                None
            };
        }
        if let Some((scheme, ws)) = split_bearer_scheme(scanned.inner) {
            return Some(format!("{scheme}{ws}{REDACTED}"));
        }
        return if is_plain_value(scanned.inner, mask_numbers) {
            None
        } else {
            Some(REDACTED.to_string())
        };
    }
    if is_plain_value(scanned.inner, mask_numbers) {
        None
    } else {
        Some(REDACTED.to_string())
    }
}

struct ArrayRedaction {
    replacement: String,
    end: usize,
    changed: bool,
    closed: bool,
}

fn scan_json_primitive(text: &str, start: usize) -> Option<&str> {
    let rest = &text[start..];
    for kw in ["true", "false", "null", "undefined"] {
        if let Some(after) = rest.strip_prefix(kw) {
            if is_primitive_boundary(after) {
                return Some(&rest[..kw.len()]);
            }
        }
    }
    let bytes = rest.as_bytes();
    let mut i = 0;
    if bytes.first() == Some(&b'-') {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits_start {
        return None;
    }
    if bytes.get(i) == Some(&b'.') {
        let frac_start = i + 1;
        let mut j = frac_start;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > frac_start {
            i = j;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    if is_primitive_boundary(&rest[i..]) {
        Some(&rest[..i])
    } else {
        None
    }
}

fn is_primitive_boundary(after: &str) -> bool {
    let bytes = after.as_bytes();
    bytes.is_empty()
        || is_ascii_ws(bytes[0])
        || matches!(bytes[0], b',' | b']')
        || (bytes[0] == b'\\' && matches!(bytes.get(1), Some(b'n' | b'r' | b't')))
}

fn redact_array(
    text: &str,
    start: usize,
    escaped: bool,
    preserve_bearer_scheme: bool,
    depth: usize,
    mask_numbers: bool,
) -> Option<ArrayRedaction> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'[') || depth >= MAX_ARRAY_REDACT_DEPTH {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::from("[");
    let mut changed = false;

    let skip_ws = |i: &mut usize, out: &mut String| {
        let ws_start = *i;
        while *i < bytes.len() {
            let b = bytes[*i];
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                *i += 1;
                continue;
            }
            if escaped && b == b'\\' && matches!(bytes.get(*i + 1), Some(b'n' | b'r' | b't')) {
                *i += 2;
                continue;
            }
            break;
        }
        if *i > ws_start {
            out.push_str(&text[ws_start..*i]);
        }
    };

    skip_ws(&mut i, &mut out);
    if bytes.get(i) == Some(&b']') {
        return Some(ArrayRedaction {
            replacement: String::new(),
            end: i + 1,
            changed: false,
            closed: true,
        });
    }

    while i < bytes.len() {
        if bytes[i] == b'[' {
            let Some(nested) = redact_array(
                text,
                i,
                escaped,
                preserve_bearer_scheme,
                depth + 1,
                mask_numbers,
            ) else {
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i,
                    changed,
                    closed: false,
                });
            };
            if nested.changed {
                out.push_str(&nested.replacement);
                changed = true;
            } else {
                out.push_str(&text[i..nested.end]);
            }
            i = nested.end;
            if !nested.closed {
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i,
                    changed,
                    closed: false,
                });
            }
        } else if bytes[i..].starts_with(b"\\\"") || matches!(bytes[i], b'"' | b'\'') {
            let Some(scanned) = scan_value(text, i, true, UnquotedMode::Secret) else {
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i,
                    changed,
                    closed: false,
                });
            };
            if let Some(masked) =
                format_redacted_value(&scanned, preserve_bearer_scheme, mask_numbers)
                && masked != scanned.inner
            {
                out.push_str(scanned.open);
                out.push_str(&masked);
                out.push_str(scanned.close);
                changed = true;
            } else {
                out.push_str(&text[i..scanned.end]);
            }
            i = scanned.end;
            if scanned.close.is_empty() {
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i,
                    changed,
                    closed: false,
                });
            }
        } else if let Some(prim) = scan_json_primitive(text, i) {
            if mask_numbers && is_signed_number(prim) {
                let quote = if escaped { "\\\"" } else { "\"" };
                out.push_str(quote);
                out.push_str(REDACTED);
                out.push_str(quote);
                changed = true;
            } else {
                out.push_str(prim);
            }
            i += prim.len();
        } else {
            return Some(ArrayRedaction {
                replacement: if changed { out } else { String::new() },
                end: i,
                changed,
                closed: false,
            });
        }

        skip_ws(&mut i, &mut out);
        if bytes.get(i) == Some(&b',') {
            out.push(',');
            i += 1;
            skip_ws(&mut i, &mut out);
            if bytes.get(i) == Some(&b']') {
                out.push(']');
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i + 1,
                    changed,
                    closed: true,
                });
            }
            continue;
        }
        if bytes.get(i) == Some(&b']') {
            out.push(']');
            return Some(ArrayRedaction {
                replacement: if changed { out } else { String::new() },
                end: i + 1,
                changed,
                closed: true,
            });
        }
        return Some(ArrayRedaction {
            replacement: if changed { out } else { String::new() },
            end: i,
            changed,
            closed: false,
        });
    }

    Some(ArrayRedaction {
        replacement: if changed { out } else { String::new() },
        end: i,
        changed,
        closed: false,
    })
}

fn apply_key_redaction(
    text: &str,
    key_end: usize,
    closing_quote: Option<&str>,
    mode: UnquotedMode,
    preserve_bearer_scheme: bool,
    mask_numbers: bool,
) -> Option<(Option<String>, usize)> {
    if text.as_bytes().get(key_end) == Some(&b'[') {
        let Some(arr) = redact_array(
            text,
            key_end,
            closing_quote == Some("\\\""),
            preserve_bearer_scheme,
            0,
            mask_numbers,
        ) else {
            return Some((None, key_end + 1));
        };
        return Some((arr.changed.then_some(arr.replacement), arr.end));
    }
    let scanned = scan_value(text, key_end, closing_quote.is_some(), mode)?;
    let masked = format_redacted_value(&scanned, preserve_bearer_scheme, mask_numbers);
    let Some(masked) = masked else {
        return Some((None, scanned.end));
    };
    if masked == scanned.inner {
        return Some((None, scanned.end));
    }
    if mask_numbers
        && scanned.open.is_empty()
        && let Some(q) = closing_quote
    {
        return Some((Some(format!("{q}{masked}{q}")), scanned.end));
    }
    Some((
        Some(format!("{}{masked}{}", scanned.open, scanned.close)),
        scanned.end,
    ))
}

fn redact_private_keys(text: &str) -> String {
    if !text.contains("-----BEGIN ") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find("-----BEGIN ") {
        let start = pos + rel;
        let label_start = start + 11;
        let Some(end_marker_rel) = text[label_start..].find("PRIVATE KEY-----") else {
            out.push_str(&text[pos..]);
            return out;
        };
        let label = &text[label_start..label_start + end_marker_rel];
        if !label
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ')
        {
            out.push_str(&text[pos..label_start]);
            pos = label_start;
            continue;
        }
        let body_start = label_start + end_marker_rel + 16;
        out.push_str(&text[pos..start]);
        out.push_str(REDACTED);
        let mut search = body_start;
        let mut ended = text.len();
        while let Some(end_rel) = text[search..].find("-----END ") {
            let e_start = search + end_rel;
            let e_label_start = e_start + 9;
            if let Some(e_tail) = text[e_label_start..].find("PRIVATE KEY-----") {
                let e_label = &text[e_label_start..e_label_start + e_tail];
                if e_label
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ')
                {
                    ended = e_label_start + e_tail + 16;
                    break;
                }
            }
            search = e_label_start;
        }
        pos = ended;
    }
    out.push_str(&text[pos..]);
    out
}

fn redact_bearer_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let scheme_len = if bytes[i..].starts_with(b"Bearer") {
            6
        } else if bytes[i..].starts_with(b"Basic") {
            5
        } else {
            i += 1;
            continue;
        };
        if !is_word_boundary_before(bytes, i) {
            i += 1;
            continue;
        }
        let mut ws = i + scheme_len;
        while ws < bytes.len() && is_ascii_ws(bytes[ws]) {
            ws += 1;
        }
        if ws == i + scheme_len {
            i += scheme_len;
            continue;
        }
        let tok_start = ws;
        while ws < bytes.len()
            && (bytes[ws].is_ascii_alphanumeric()
                || matches!(bytes[ws], b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-'))
        {
            ws += 1;
        }
        if ws - tok_start >= 8 {
            out.push_str(&text[cursor..i]);
            out.push_str(&text[i..i + scheme_len]);
            out.push(' ');
            out.push_str(REDACTED);
            cursor = ws;
            i = ws;
            continue;
        }
        i += scheme_len;
    }
    if cursor == 0 {
        return text.to_string();
    }
    out.push_str(&text[cursor..]);
    out
}

fn redact_inline_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_word_boundary_before(bytes, i) {
            i += 1;
            continue;
        }
        // sk-[A-Za-z0-9_-]{16,}
        if bytes[i..].starts_with(b"sk-") {
            let mut j = i + 3;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || matches!(bytes[j], b'_' | b'-'))
            {
                j += 1;
            }
            if j - (i + 3) >= 16 {
                out.push_str(&text[cursor..i]);
                out.push_str(REDACTED);
                cursor = j;
                i = j;
                continue;
            }
        }
        // gh[pousr]_[A-Za-z0-9]{20,} or github_pat_[A-Za-z0-9_]{20,}
        if bytes[i..].starts_with(b"gh")
            && bytes.len() >= i + 4
            && matches!(bytes[i + 2], b'p' | b'o' | b'u' | b's' | b'r')
            && bytes[i + 3] == b'_'
        {
            let mut j = i + 4;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            if j - (i + 4) >= 20 {
                out.push_str(&text[cursor..i]);
                out.push_str(REDACTED);
                cursor = j;
                i = j;
                continue;
            }
        }
        if bytes[i..].starts_with(b"github_pat_") {
            let mut j = i + 11;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j - (i + 11) >= 20 {
                out.push_str(&text[cursor..i]);
                out.push_str(REDACTED);
                cursor = j;
                i = j;
                continue;
            }
        }
        // (AKIA|ASIA)[0-9A-Z]{16}\b
        if (bytes[i..].starts_with(b"AKIA") || bytes[i..].starts_with(b"ASIA"))
            && i + 20 <= bytes.len()
            && bytes[i + 4..i + 20]
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && is_word_boundary_after(bytes, i + 20)
        {
            out.push_str(&text[cursor..i]);
            out.push_str(REDACTED);
            cursor = i + 20;
            i += 20;
            continue;
        }
        // JWT: eyJ[A-Za-z0-9_-]{8,2048}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}
        if bytes[i..].starts_with(b"eyJ") {
            let is_b64url = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
            let mut p1 = i + 3;
            while p1 < bytes.len() && is_b64url(bytes[p1]) && p1 - (i + 3) <= 2048 {
                p1 += 1;
            }
            let h_len = p1 - (i + 3);
            if (8..=2048).contains(&h_len) && bytes[p1..].starts_with(b".eyJ") {
                let mut p2 = p1 + 4;
                while p2 < bytes.len() && is_b64url(bytes[p2]) {
                    p2 += 1;
                }
                if p2 - (p1 + 4) >= 8 && bytes.get(p2) == Some(&b'.') {
                    let mut p3 = p2 + 1;
                    while p3 < bytes.len() && is_b64url(bytes[p3]) {
                        p3 += 1;
                    }
                    if p3 - (p2 + 1) >= 8 {
                        out.push_str(&text[cursor..i]);
                        out.push_str(REDACTED);
                        cursor = p3;
                        i = p3;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    if cursor == 0 {
        return text.to_string();
    }
    out.push_str(&text[cursor..]);
    out
}

fn redact_url_passwords(text: &str) -> String {
    if !text.contains("://") || !text.contains('@') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut search = 0usize;
    while let Some(rel) = text[search..].find("://") {
        let sep = search + rel;
        // Walk back to scheme start.
        let mut s_start = sep;
        while s_start > 0
            && (bytes[s_start - 1].is_ascii_alphanumeric()
                || matches!(bytes[s_start - 1], b'+' | b'.' | b'-'))
        {
            s_start -= 1;
        }
        let scheme_len = sep - s_start;
        if scheme_len >= 1
            && scheme_len <= 32
            && bytes[s_start].is_ascii_alphabetic()
            && is_word_boundary_before(bytes, s_start)
        {
            let user_start = sep + 3;
            let mut u = user_start;
            while u < bytes.len()
                && !is_ascii_ws(bytes[u])
                && !matches!(bytes[u], b':' | b'/' | b'@' | b'"' | b'\'')
            {
                u += 1;
            }
            if u > user_start && bytes.get(u) == Some(&b':') {
                let pass_start = u + 1;
                let mut p = pass_start;
                while p < bytes.len()
                    && !is_ascii_ws(bytes[p])
                    && !matches!(bytes[p], b'@' | b'/' | b'"' | b'\'')
                {
                    p += 1;
                }
                if p > pass_start && bytes.get(p) == Some(&b'@') {
                    out.push_str(&text[cursor..pass_start]);
                    out.push_str(REDACTED);
                    out.push('@');
                    cursor = p + 1;
                    search = p + 1;
                    continue;
                }
            }
        }
        search = sep + 3;
    }
    if cursor == 0 {
        return text.to_string();
    }
    out.push_str(&text[cursor..]);
    out
}

fn match_key_closing_quote(bytes: &[u8], i: usize) -> Option<(&'static str, usize)> {
    if bytes.get(i..).is_some_and(|s| s.starts_with(b"\\\"")) {
        Some(("\\\"", i + 2))
    } else if bytes.get(i) == Some(&b'"') {
        Some(("\"", i + 1))
    } else if bytes.get(i) == Some(&b'\'') {
        Some(("'", i + 1))
    } else {
        None
    }
}

fn redact_auth_headers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if !is_word_boundary_before(bytes, i) {
            i += 1;
            continue;
        }
        let mut at = i;
        if bytes.len() >= at + 6
            && bytes[at..at + 5].eq_ignore_ascii_case(b"proxy")
            && matches!(bytes[at + 5], b'_' | b' ' | b'-')
        {
            at += 6;
        } else if bytes.len() >= at + 5 && bytes[at..at + 5].eq_ignore_ascii_case(b"proxy") {
            at += 5;
        }
        if bytes.len() < at + 13 || !bytes[at..at + 13].eq_ignore_ascii_case(b"authorization") {
            i += 1;
            continue;
        }
        let mut pos = at + 13;
        if !is_word_boundary_after(bytes, pos) {
            i += 1;
            continue;
        }
        let mut closing_quote = None;
        if let Some((q, next)) = match_key_closing_quote(bytes, pos) {
            closing_quote = Some(q);
            pos = next;
        }
        while pos < bytes.len() && is_ascii_ws(bytes[pos]) {
            pos += 1;
        }
        if !matches!(bytes.get(pos), Some(b':' | b'=')) {
            i = pos;
            continue;
        }
        pos += 1;
        while pos < bytes.len() && is_ascii_ws(bytes[pos]) {
            pos += 1;
        }
        let key_end = pos;
        if let Some((replacement, end)) = apply_key_redaction(
            text,
            key_end,
            closing_quote,
            UnquotedMode::Auth,
            true,
            false,
        ) {
            if let Some(rep) = replacement {
                out.push_str(&text[cursor..key_end]);
                out.push_str(&rep);
                cursor = end;
            }
            i = end;
        } else {
            i = key_end;
        }
    }
    if cursor == 0 {
        return text.to_string();
    }
    out.push_str(&text[cursor..]);
    out
}

fn redact_cookie_headers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let mut pos = i;
        let matched = if bytes.len() >= pos + 10
            && bytes[pos..pos + 3].eq_ignore_ascii_case(b"set")
            && matches!(bytes[pos + 3], b'_' | b' ' | b'-')
            && bytes[pos + 4..pos + 10].eq_ignore_ascii_case(b"cookie")
        {
            pos += 10;
            true
        } else if bytes.len() >= pos + 9 && bytes[pos..pos + 9].eq_ignore_ascii_case(b"setcookie") {
            pos += 9;
            true
        } else if bytes.len() >= pos + 7 && bytes[pos..pos + 7].eq_ignore_ascii_case(b"cookies") {
            pos += 7;
            true
        } else if bytes.len() >= pos + 6 && bytes[pos..pos + 6].eq_ignore_ascii_case(b"cookie") {
            pos += 6;
            true
        } else {
            false
        };
        if !matched || !is_word_boundary_after(bytes, pos) {
            i += 1;
            continue;
        }
        let mut closing_quote = None;
        if let Some((q, next)) = match_key_closing_quote(bytes, pos) {
            closing_quote = Some(q);
            pos = next;
        }
        while pos < bytes.len() && is_ascii_ws(bytes[pos]) {
            pos += 1;
        }
        let Some(&sep) = bytes.get(pos) else {
            break;
        };
        if sep != b':' && sep != b'=' {
            i = pos;
            continue;
        }
        pos += 1;
        while pos < bytes.len() && is_ascii_ws(bytes[pos]) {
            pos += 1;
        }
        let key_end = pos;
        if bytes.get(key_end) == Some(&b'[') {
            if let Some(arr) = redact_array(
                text,
                key_end,
                closing_quote == Some("\\\""),
                false,
                0,
                false,
            ) {
                if arr.changed {
                    out.push_str(&text[cursor..key_end]);
                    out.push_str(&arr.replacement);
                    cursor = arr.end;
                }
                i = arr.end;
                continue;
            }
            i = key_end + 1;
            continue;
        }
        if closing_quote.is_none()
            && bytes[key_end..].starts_with(REDACTED.as_bytes())
            && bytes.get(key_end + REDACTED.len()).is_none_or(|&c| {
                is_ascii_ws(c) || matches!(c, b',' | b';' | b')' | b'}' | b']' | b'"' | b'\'')
            })
        {
            i = key_end + REDACTED.len();
            continue;
        }
        let mode = if sep == b':' {
            UnquotedMode::CookieHeader
        } else {
            UnquotedMode::Secret
        };
        if let Some(scanned) = scan_value(text, key_end, closing_quote.is_some(), mode) {
            if !scanned.inner.is_empty() && !is_plain_value(scanned.inner, false) {
                out.push_str(&text[cursor..key_end]);
                out.push_str(scanned.open);
                out.push_str(REDACTED);
                out.push_str(scanned.close);
                cursor = scanned.end;
            }
            i = scanned.end;
        } else {
            i = key_end;
        }
    }
    if cursor == 0 {
        return text.to_string();
    }
    out.push_str(&text[cursor..]);
    out
}

fn match_named_secret_word(bytes: &[u8], i: usize) -> Option<(usize, bool, bool)> {
    // Returns (word_len, is_signing, is_passphrase_or_code)
    let rem = &bytes[i..];
    let has_ci = |lit: &[u8]| rem.len() >= lit.len() && rem[..lit.len()].eq_ignore_ascii_case(lit);
    let opt_sep_ci = |p: &[u8], s: &[u8]| -> Option<usize> {
        if !has_ci(p) {
            return None;
        }
        let mut at = p.len();
        if rem
            .get(at)
            .is_some_and(|&b| matches!(b, b'_' | b' ' | b'-'))
        {
            at += 1;
        }
        if rem.len() >= at + s.len() && rem[at..at + s.len()].eq_ignore_ascii_case(s) {
            Some(at + s.len())
        } else {
            None
        }
    };

    if let Some(len) = opt_sep_ci(b"api", b"key") {
        return Some((len, false, false));
    }
    if has_ci(b"secret") {
        return Some((6, false, false));
    }
    if has_ci(b"token") {
        return Some((5, false, false));
    }
    if has_ci(b"password") {
        return Some((8, false, false));
    }
    if has_ci(b"passwd") {
        return Some((6, false, false));
    }
    if has_ci(b"pwd") {
        return Some((3, false, false));
    }
    if let Some(len) = opt_sep_ci(b"pass", b"phrase").or_else(|| opt_sep_ci(b"pass", b"code")) {
        return Some((len, false, true));
    }
    if has_ci(b"credential") {
        return Some((10, false, false));
    }
    for prefix in [
        b"private".as_slice(),
        b"access",
        b"session",
        b"signing",
        b"encryption",
        b"decryption",
        b"master",
        b"ssh",
    ] {
        if let Some(len) = opt_sep_ci(prefix, b"key") {
            return Some((len, prefix == b"signing", false));
        }
    }
    if has_ci(b"cookie") {
        return Some((6, false, false));
    }
    if has_ci(b"bearer") {
        return Some((6, false, false));
    }
    if let Some(len) = opt_sep_ci(b"auth", b"key").or_else(|| opt_sep_ci(b"auth", b"header")) {
        return Some((len, false, false));
    }
    None
}

fn is_non_secret_key_suffix(suffix: &str) -> bool {
    if suffix.is_empty() || suffix.len() > 20 {
        return false;
    }
    let trimmed = suffix
        .strip_prefix(|c| matches!(c, '_' | '.' | '-'))
        .unwrap_or(suffix);
    let lower = trimmed.to_ascii_lowercase();
    let base = lower
        .strip_prefix("file_")
        .or_else(|| lower.strip_prefix("file."))
        .or_else(|| lower.strip_prefix("file-"))
        .or_else(|| lower.strip_prefix("file"))
        .unwrap_or(&lower);
    if matches!(base, "path" | "paths" | "name" | "names") && lower != base {
        return true;
    }
    matches!(
        lower.as_str(),
        "path"
            | "paths"
            | "file"
            | "files"
            | "dir"
            | "dirs"
            | "directory"
            | "folder"
            | "folders"
            | "location"
            | "locations"
            | "fingerprint"
            | "fingerprints"
    )
}

fn redact_named_secret_values(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let Some((word_len, is_signing, is_pass_code)) = match_named_secret_word(bytes, i) else {
            i += 1;
            continue;
        };
        if is_signing && !is_word_or_camel_boundary(bytes, i) {
            i += 1;
            continue;
        }
        let match_end = i + word_len;
        let mut pos = match_end;
        while pos < bytes.len() && is_key_byte(bytes[pos]) {
            pos += 1;
        }
        let ident_end = pos;
        let mut closing_quote = None;
        if let Some((q, next)) = match_key_closing_quote(bytes, pos) {
            closing_quote = Some(q);
            pos = next;
        }
        while pos < bytes.len() && is_ascii_ws(bytes[pos]) {
            pos += 1;
        }
        if !matches!(bytes.get(pos), Some(b':' | b'=')) {
            i = if pos - ident_end > 1 {
                pos
            } else {
                match_end.max(ident_end.saturating_sub(10))
            };
            continue;
        }
        pos += 1;
        while pos < bytes.len() && is_ascii_ws(bytes[pos]) {
            pos += 1;
        }
        let key_end = pos;

        let suffix = &text[match_end..ident_end];
        if is_non_secret_key_suffix(suffix) {
            i = key_end;
            continue;
        }
        let mask_numbers = suffix.is_empty() && is_pass_code;
        if let Some((replacement, end)) = apply_key_redaction(
            text,
            key_end,
            closing_quote,
            UnquotedMode::Secret,
            false,
            mask_numbers,
        ) {
            if let Some(rep) = replacement {
                out.push_str(&text[cursor..key_end]);
                out.push_str(&rep);
                cursor = end;
            }
            i = end;
        } else {
            i = key_end;
        }
    }
    if cursor == 0 {
        return text.to_string();
    }
    out.push_str(&text[cursor..]);
    out
}

fn redact_bounded_key_word(
    text: &str,
    word: &[u8],
    prefixes: &[&[u8]],
    unquoted_mode: UnquotedMode,
    preserve_bearer_scheme: bool,
) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let mut matched_end: Option<(usize, Option<&'static str>)> = None;

        // Quoted form: ("|'|\\") [prefix (_| |-)] word <matching quote> \s* [:=] \s*
        if let Some((open_q, q_end)) = match_key_closing_quote(bytes, i) {
            let mut pos = q_end;
            if !prefixes.is_empty() {
                if let Some(after_prefix) = match_bounded_prefix(bytes, pos, prefixes, true) {
                    if bytes[after_prefix..].len() >= word.len()
                        && bytes[after_prefix..after_prefix + word.len()].eq_ignore_ascii_case(word)
                    {
                        pos = after_prefix;
                    }
                }
            }
            if bytes.len() >= pos + word.len()
                && bytes[pos..pos + word.len()].eq_ignore_ascii_case(word)
            {
                let after_word = pos + word.len();
                if bytes[after_word..].starts_with(open_q.as_bytes()) {
                    let mut p = after_word + open_q.len();
                    while p < bytes.len() && is_ascii_ws(bytes[p]) {
                        p += 1;
                    }
                    if matches!(bytes.get(p), Some(b':' | b'=')) {
                        p += 1;
                        while p < bytes.len() && is_ascii_ws(bytes[p]) {
                            p += 1;
                        }
                        matched_end = Some((p, Some(open_q)));
                    }
                }
            }
        }

        // Unquoted form: key=val (not preceded by identifier/path char) or line-start key: val
        if matched_end.is_none() {
            let line_start = is_line_start_with_ws(bytes, i);
            let before_ok = i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || matches!(bytes[i - 1], b'_' | b'.' | b'/' | b'-'));
            if before_ok {
                let mut pos = i;
                if !prefixes.is_empty() {
                    if let Some(after_prefix) = match_bounded_prefix(bytes, pos, prefixes, false) {
                        if bytes[after_prefix..].len() >= word.len()
                            && bytes[after_prefix..after_prefix + word.len()]
                                .eq_ignore_ascii_case(word)
                        {
                            pos = after_prefix;
                        }
                    }
                }
                if bytes.len() >= pos + word.len()
                    && bytes[pos..pos + word.len()].eq_ignore_ascii_case(word)
                {
                    let after_word = pos + word.len();
                    let next_ok = is_word_boundary_after(bytes, after_word)
                        && !matches!(bytes.get(after_word), Some(b'_' | b'.' | b'-'));
                    if next_ok {
                        let mut p = after_word;
                        while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                            p += 1;
                        }
                        let sep = bytes.get(p).copied();
                        if sep == Some(b'=') || (line_start && sep == Some(b':')) {
                            p += 1;
                            while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
                                p += 1;
                            }
                            matched_end = Some((p, None));
                        }
                    }
                }
            }
        }

        if let Some((key_end, closing_quote)) = matched_end {
            if let Some((replacement, end)) = apply_key_redaction(
                text,
                key_end,
                closing_quote,
                unquoted_mode,
                preserve_bearer_scheme,
                false,
            ) {
                if let Some(rep) = replacement {
                    out.push_str(&text[cursor..key_end]);
                    out.push_str(&rep);
                    cursor = end;
                }
                i = end;
                continue;
            }
            i = key_end;
            continue;
        }
        i += 1;
    }
    if cursor == 0 {
        return text.to_string();
    }
    out.push_str(&text[cursor..]);
    out
}

fn is_line_start_with_ws(bytes: &[u8], idx: usize) -> bool {
    let mut k = idx;
    while k > 0 && matches!(bytes[k - 1], b' ' | b'\t') {
        k -= 1;
    }
    k == 0 || bytes[k - 1] == b'\n' || bytes[k - 1] == b'\r'
}

fn match_bounded_prefix(
    bytes: &[u8],
    start: usize,
    prefixes: &[&[u8]],
    allow_space: bool,
) -> Option<usize> {
    let rem = &bytes[start..];
    // Handle `x(-[A-Za-z0-9_]+)*` prefix plus separator.
    if rem.first().is_some_and(|b| b.eq_ignore_ascii_case(&b'x')) {
        let mut p = 1;
        while p < rem.len() && rem[p] == b'-' {
            let seg_start = p + 1;
            let mut q = seg_start;
            while q < rem.len() && (rem[q].is_ascii_alphanumeric() || rem[q] == b'_') {
                q += 1;
            }
            if q == seg_start {
                break;
            }
            p = q;
        }
        if let Some(&sep) = rem.get(p) {
            if sep == b'_' || sep == b'-' || (allow_space && sep == b' ') {
                return Some(start + p + 1);
            }
        }
    }
    for prefix in prefixes {
        if rem.len() > prefix.len() && rem[..prefix.len()].eq_ignore_ascii_case(prefix) {
            let sep = rem[prefix.len()];
            if sep == b'_' || sep == b'-' || (allow_space && sep == b' ') {
                return Some(start + prefix.len() + 1);
            }
        }
    }
    None
}

fn redact_home_paths(text: &str) -> String {
    let home = if cfg!(windows) {
        std::env::var("USERPROFILE").ok()
    } else {
        std::env::var("HOME").ok()
    };
    let Some(home) = home else {
        return text.to_string();
    };
    let trimmed = home.trim_end_matches(['/', '\\']);
    if trimmed.len() < 2 {
        return text.to_string();
    }
    let mut forms = Vec::new();
    forms.push(trimmed.to_string());
    let escaped = trimmed.replace('\\', "\\\\");
    if escaped != trimmed {
        forms.push(escaped);
    }
    if cfg!(windows) {
        let forward = trimmed.replace('\\', "/");
        if !forms.contains(&forward) {
            forms.push(forward);
        }
    }
    let mut current = text.to_string();
    for form in forms {
        current = replace_home_segment(&current, &form, cfg!(windows));
    }
    current
}

fn replace_home_segment(text: &str, needle: &str, case_insensitive: bool) -> String {
    if needle.is_empty() || text.len() < needle.len() {
        return text.to_string();
    }
    let hay_lower = if case_insensitive {
        Some(text.to_ascii_lowercase())
    } else {
        None
    };
    let needle_cmp = if case_insensitive {
        needle.to_ascii_lowercase()
    } else {
        needle.to_string()
    };
    let hay = hay_lower.as_deref().unwrap_or(text);
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut search = 0usize;
    while let Some(rel) = hay[search..].find(&needle_cmp) {
        let start = search + rel;
        let end = start + needle.len();
        let boundary_after = bytes.get(end).is_none_or(|&b| {
            is_ascii_ws(b)
                || matches!(
                    b,
                    b'\\' | b'/' | b'"' | b'\'' | b':' | b';' | b',' | b')' | b']' | b'}'
                )
        });
        if boundary_after && text.is_char_boundary(start) && text.is_char_boundary(end) {
            out.push_str(&text[cursor..start]);
            out.push('~');
            cursor = end;
            search = end;
        } else {
            let step = hay[start..].chars().next().map_or(1, char::len_utf8);
            search = start + step;
        }
    }
    if cursor == 0 {
        return text.to_string();
    }
    out.push_str(&text[cursor..]);
    out
}

pub(super) fn redact_log_text(text: &str) -> String {
    let mut out = redact_private_keys(text);
    out = redact_bearer_tokens(&out);
    out = redact_auth_headers(&out);
    out = redact_cookie_headers(&out);
    out = redact_inline_tokens(&out);
    out = redact_url_passwords(&out);
    out = redact_named_secret_values(&out);
    out = redact_bounded_key_word(
        &out,
        b"auth",
        &[
            b"proxy", b"basic", b"http", b"api", b"client", b"user", b"custom",
        ],
        UnquotedMode::Auth,
        true,
    );
    out = redact_bounded_key_word(
        &out,
        b"session",
        &[b"user", b"auth", b"web", b"app", b"http"],
        UnquotedMode::Secret,
        false,
    );
    out = redact_bounded_key_word(&out, b"pass", &[], UnquotedMode::Secret, false);
    out = redact_home_paths(&out);
    out
}

// ---------------------------------------------------------------------------
// Focused unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempWorkspace {
        path: PathBuf,
    }

    impl TempWorkspace {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-desktop-files-test-{}-{}-{id}",
                std::process::id(),
                label
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp workspace");
            Self { path: dir }
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(full, bytes).expect("write test file");
        }

        fn project_str(&self) -> String {
            self.path.to_string_lossy().into_owned()
        }
    }

    impl Drop for TempWorkspace {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn minimal_1x1_png() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        // IHDR: length 13, 1x1, 8-bit RGB
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&[8, 2, 0, 0, 0]);
        out.extend_from_slice(&0u32.to_be_bytes()); // CRC placeholder (not checked by header inspector)
        // IDAT: length 0
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(b"IDAT");
        out.extend_from_slice(&0u32.to_be_bytes());
        // IEND
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(b"IEND");
        out.extend_from_slice(&0u32.to_be_bytes());
        out
    }

    #[test]
    fn rejects_invalid_envelopes_and_delegates_unsupported_actions() {
        let ws = TempWorkspace::new("envelope");
        let p = ws.project_str();

        assert_eq!(files(&ws.path, &json!(null)), Err("invalid_request"));
        assert_eq!(files(&ws.path, &json!([])), Err("invalid_request"));
        assert_eq!(
            files(&ws.path, &json!({"action": "stat"})),
            Err("invalid_request")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "stat", "project": p, "path": "a.txt", "extra": 1})
            ),
            Err("invalid_request")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "stat", "project": "kettu-host:0123456789abcdef0123456789abcdef:/repo", "path": "a.txt"})
            ),
            Err("needs_host")
        );
        for delegated in [
            "roots",
            "fileHistory",
            "setEncoding",
            "viewerPart",
            "reveal",
            "open",
            "editorsList",
            "htmlPreview",
            "agentFolder",
            "mediaOpen",
            "futureOp",
        ] {
            assert_eq!(
                files(&ws.path, &json!({"action": delegated, "project": p})),
                Err("needs_host"),
                "action {delegated} should delegate"
            );
        }
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "readAgentFile", "project": p, "path": "/tmp/plan.md"})
            ),
            Err("needs_host"),
            "readAgentFile without explicit session scope should delegate"
        );
        for native_missing_fields in [
            "diff",
            "write",
            "saveCopy",
            "create",
            "rename",
            "move",
            "copy",
            "upload",
            "delete",
            "statOutside",
            "readAgentFile",
        ] {
            assert_eq!(
                files(
                    &ws.path,
                    &json!({"action": native_missing_fields, "project": p})
                ),
                Err("invalid_request"),
                "native action {native_missing_fields} should validate required fields"
            );
        }
    }

    #[test]
    fn enforces_safe_path_and_windows_device_traversal_rules() {
        assert!(is_safe_path("src/main.rs"));
        assert!(is_safe_path("docs/notes.md"));
        for bad in [
            "",
            "/etc/passwd",
            "src//a.rs",
            "../secret",
            "src/../secret",
            "src/./a.rs",
            "src\\a.rs",
            "src/a.txt.",
            "src/a.txt ",
            "CON",
            "dir/nul.txt",
            "dir/COM1",
            "dir/LPT\u{00B2}.log",
            "file:ads",
            ".git/config",
            "sub/.GIT/HEAD",
            "sub/GIT~1/config",
            "bad\u{202E}name.txt",
            "bad\x07name.txt",
            "a/<redacted>/b",
            "sk-1234567890abcdef123456",
        ] {
            assert!(!is_safe_path(bad), "expected unsafe path: {bad}");
        }
    }

    #[test]
    fn classifies_sensitive_files_matching_live_files_regex() {
        for blocked in [
            ".env",
            ".env.local",
            "apps/web/.ENV.production",
            ".npmrc",
            ".netrc",
            ".pypirc",
            ".git-credentials",
            ".ssh/id_rsa",
            "home/.ssh/config",
            ".aws/credentials",
            "id_ed25519",
            "credentials.json",
            "certs/server.pem",
            "tls/private.KEY",
            "store.p12",
            "cert.pfx",
        ] {
            assert!(is_sensitive_file(blocked), "expected sensitive: {blocked}");
        }
        for allowed in [
            "env.ts",
            "src/readme.md",
            ".pem",
            "src/credentials.ts",
            ".aws/config",
        ] {
            assert!(
                !is_sensitive_file(allowed),
                "expected non-sensitive: {allowed}"
            );
        }
    }

    #[test]
    fn path_key_and_within_key_enforce_windows_and_posix_boundaries() {
        assert!(within_key_for("/tmp/proj", "/tmp/proj/src", false));
        assert!(!within_key_for("/tmp/proj", "/tmp/proj-evil/src", false));

        let win_root = path_key_for(r"\\?\C:\Work\Project\", true);
        let win_child = path_key_for(r"c:/work/project/src/lib.rs", true);
        let win_sibling = path_key_for(r"\\?\C:\Work\Project2\lib.rs", true);
        assert!(within_key_for(&win_root, &win_child, true));
        assert!(!within_key_for(&win_root, &win_sibling, true));

        let unc_root = path_key_for(r"\\?\UNC\Server\Share\Repo", true);
        let unc_child = path_key_for(r"\\server\share\repo\a.txt", true);
        assert!(within_key_for(&unc_root, &unc_child, true));
    }

    #[test]
    fn stat_folder_and_list_browse_non_git_tree_with_digest_and_git_delegation() {
        let ws = TempWorkspace::new("tree");
        ws.write("src/a.rs", b"fn a() {}\n");
        ws.write("README.md", b"# Hello\n");
        ws.write("node_modules/pkg/index.js", b"export {}\n");
        fs::create_dir_all(ws.path.join("empty-dir")).unwrap();
        let p = ws.project_str();

        // stat
        let st_file = files(
            &ws.path,
            &json!({"action": "stat", "project": p, "path": "src/a.rs"}),
        )
        .unwrap();
        assert_eq!(st_file, json!({"kind": "file", "path": "src/a.rs"}));
        let st_dir = files(
            &ws.path,
            &json!({"action": "stat", "project": p, "path": "src"}),
        )
        .unwrap();
        assert_eq!(st_dir, json!({"kind": "folder", "path": "src"}));
        let st_missing = files(
            &ws.path,
            &json!({"action": "stat", "project": p, "path": "nope.rs"}),
        )
        .unwrap();
        assert_eq!(st_missing, Value::Null);

        // folder
        let folder = files(
            &ws.path,
            &json!({"action": "folder", "project": p, "path": "src"}),
        )
        .unwrap();
        assert_eq!(folder["paths"], json!(["src/a.rs"]));
        assert_eq!(folder["folders"], json!([]));
        assert_eq!(folder["truncated"], json!(false));

        // list + digest unchanged check
        let listed = files(&ws.path, &json!({"action": "list", "project": p})).unwrap();
        assert_eq!(listed["paths"], json!(["README.md", "src/a.rs"]));
        assert_eq!(listed["folders"], json!(["empty-dir"]));
        assert_eq!(listed["truncated"], json!(false));
        let digest = listed["digest"].as_str().unwrap().to_string();
        assert_eq!(digest.len(), 32);

        let unchanged = files(
            &ws.path,
            &json!({"action": "list", "project": p, "known": digest}),
        )
        .unwrap();
        assert_eq!(unchanged["unchanged"], json!(true));
        assert_eq!(unchanged["paths"], json!([]));
        assert_eq!(unchanged["digest"], json!(digest));

        // Adding a `.git` folder delegates `list` and `search` to host for exact gitignore parity.
        fs::create_dir_all(ws.path.join(".git")).unwrap();
        assert_eq!(
            files(&ws.path, &json!({"action": "list", "project": p})),
            Err("needs_host")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "search", "project": p, "query": "Hello"})
            ),
            Err("needs_host")
        );
        // `stat` and `read` still work inside git repos while blocking `.git` paths.
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "stat", "project": p, "path": ".git/HEAD"})
            ),
            Err("invalid_path")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "stat", "project": p, "path": "README.md"})
            )
            .unwrap(),
            json!({"kind": "file", "path": "README.md"})
        );
    }

    #[test]
    fn read_and_probe_enforce_secret_redaction_binary_size_limits_and_encodings() {
        let ws = TempWorkspace::new("read");
        ws.write("plain.txt", b"hello world\n");
        ws.write(".env.local", b"API_KEY=sk-1234567890abcdef123456\n");
        ws.write("leak.txt", b"token=supersecretvalue123\n");
        ws.write("bin.dat", b"\x00\x01\x02\x03");
        ws.write("utf16.txt", b"\xff\xfeh\x00i\x00");
        ws.write("latin1.txt", &[0x80, 0x81, 0xff]);
        fs::create_dir_all(ws.path.join("subdir")).unwrap();
        let p = ws.project_str();

        // Plain UTF-8 read
        let r = files(
            &ws.path,
            &json!({"action": "read", "project": p, "path": "plain.txt"}),
        )
        .unwrap();
        assert_eq!(r["kind"], "text");
        assert_eq!(r["text"], "hello world\n");
        assert_eq!(r["redacted"], false);
        assert_eq!(r["version"], sha256_hex(b"hello world\n"));
        assert_eq!(r["encoding"], json!({"used": "utf-8", "chosen": null}));

        // Sensitive file blocked without editor, allowed with editor: true
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "read", "project": p, "path": ".env.local"})
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "probe", "project": p, "path": ".env.local"})
            ),
            Err("operation_restricted")
        );
        let r_env = files(
            &ws.path,
            &json!({"action": "read", "project": p, "path": ".env.local", "editor": true}),
        )
        .unwrap();
        assert_eq!(r_env["text"], "API_KEY=sk-1234567890abcdef123456\n");
        assert_eq!(r_env["redacted"], false);

        // Non-editor read redacts secrets and clears version; editor read keeps raw text
        let r_leak = files(
            &ws.path,
            &json!({"action": "read", "project": p, "path": "leak.txt"}),
        )
        .unwrap();
        assert_eq!(r_leak["redacted"], true);
        assert_eq!(r_leak["version"], Value::Null);
        assert_eq!(r_leak["text"], "token=<redacted>\n");

        // Binary: read omits version, probe includes SHA-256 version
        let r_bin = files(
            &ws.path,
            &json!({"action": "read", "project": p, "path": "bin.dat"}),
        )
        .unwrap();
        assert_eq!(r_bin["kind"], "binary");
        assert!(r_bin.get("version").is_none());
        let p_bin = files(
            &ws.path,
            &json!({"action": "probe", "project": p, "path": "bin.dat"}),
        )
        .unwrap();
        assert_eq!(p_bin["kind"], "binary");
        assert_eq!(p_bin["version"], sha256_hex(b"\x00\x01\x02\x03"));

        // Directory: read -> invalid_request, probe -> directory
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "read", "project": p, "path": "subdir"})
            ),
            Err("invalid_request")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "probe", "project": p, "path": "subdir"})
            )
            .unwrap(),
            json!({"kind": "directory"})
        );

        let marked = files(
            &ws.path,
            &json!({"action":"read","project":p,"path":"utf16.txt"}),
        )
        .unwrap();
        assert_eq!(
            marked,
            json!({"kind":"text","text":"hi","size":6,"redacted":false,
            "version":null,"encoding":{"used":"utf-16le","chosen":null}})
        );

        // Ambiguous legacy encodings still need the host detector.
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "read", "project": p, "path": "latin1.txt"})
            ),
            Err("needs_host")
        );

        // Oversize non-HTML (> 1 MiB) returns too-large with limit
        let big = vec![b'a'; (FILE_READ_LIMIT as usize) + 1];
        ws.write("huge.txt", &big);
        let r_big = files(
            &ws.path,
            &json!({"action": "read", "project": p, "path": "huge.txt"}),
        )
        .unwrap();
        assert_eq!(
            r_big,
            json!({"kind": "too-large", "size": FILE_READ_LIMIT + 1, "limit": FILE_READ_LIMIT})
        );
    }

    #[test]
    fn marked_utf16_respects_editor_and_preview_boundaries() {
        let ws = TempWorkspace::new("read-utf16");
        let p = ws.project_str();
        let text = "Hello \u{1f98a} \u{4e16}\u{754c}\r\ntoken=supersecretvalue123\n";
        let bytes: Vec<u8> = std::iter::once(0xfeff)
            .chain(text.encode_utf16())
            .flat_map(u16::to_be_bytes)
            .collect();
        ws.write("notes.txt", &bytes);
        let read = |action: &str, editor: bool| {
            files(
                &ws.path,
                &json!({"action":action,"project":p,"path":"notes.txt","editor":editor}),
            )
        };
        for action in ["read", "preview", "probe"] {
            let raw = read(action, true).unwrap();
            let safe = read(action, false).unwrap();
            assert_eq!(raw["size"], bytes.len());
            assert_eq!(raw["redacted"], false);
            assert_eq!(safe["redacted"], true);
            assert_eq!(raw.get("version"), Some(&Value::Null));
            assert_eq!(safe.get("version"), Some(&Value::Null));
            if action != "probe" {
                assert_eq!(raw["text"], text);
                assert_eq!(raw["encoding"]["used"], "utf-16be");
                assert!(
                    !safe["text"]
                        .as_str()
                        .unwrap()
                        .contains("supersecretvalue123")
                );
            }
        }
        for malformed in [
            &b"\xff\xfe\x00"[..],
            b"\xfe\xff\xd8\x00",
            b"\xfe\xff\x00\x00",
        ] {
            ws.write("notes.txt", malformed);
            assert_eq!(read("read", true), Err("needs_host"));
        }
    }

    #[test]
    fn preview_handles_static_png_blocks_sensitive_and_delegates_pdf() {
        let ws = TempWorkspace::new("preview");
        let png = minimal_1x1_png();
        ws.write("icon.png", &png);
        ws.write(".env", b"SECRET=1\n");
        ws.write("doc.pdf", b"%PDF-1.7\n");
        let p = ws.project_str();

        let img = files(
            &ws.path,
            &json!({"action": "preview", "project": p, "path": "icon.png"}),
        )
        .unwrap();
        assert_eq!(img["kind"], "image");
        assert_eq!(img["mimeType"], "image/png");
        assert_eq!(img["width"], 1);
        assert_eq!(img["height"], 1);
        assert_eq!(img["size"], png.len());
        assert_eq!(img["data"], BASE64_STANDARD.encode(&png));

        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "preview", "project": p, "path": ".env", "editor": true})
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "preview", "project": p, "path": "doc.pdf"})
            ),
            Err("needs_host")
        );
    }

    #[test]
    fn search_and_attachment_meta_and_link_target_work_safely() {
        let ws = TempWorkspace::new("search");
        ws.write("src/app.rs", b"fn greet() {\n    let key = \"hello\";\n}\n");
        ws.write(".env", b"GREET=secret\n");
        let p = ws.project_str();

        let found = files(
            &ws.path,
            &json!({"action": "search", "project": p, "query": "GREET"}),
        )
        .unwrap();
        assert_eq!(found["truncated"], false);
        assert_eq!(
            found["matches"],
            json!([{"path": "src/app.rs", "line": 1, "text": "fn greet() {"}])
        );

        let meta = files(
            &ws.path,
            &json!({"action": "attachmentMeta", "project": p, "path": "src/app.rs"}),
        )
        .unwrap();
        assert_eq!(meta["path"], "src/app.rs");
        assert_eq!(meta["name"], "app.rs");
        assert_eq!(meta["isDirectory"], false);
        assert_eq!(meta["mimeType"], "text/plain");
        assert_eq!(meta["embedMode"], "inline-text");
        assert_eq!(meta["localOpenable"], true);

        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "attachmentMeta", "project": p, "path": "/etc/hosts", "outside": true})
            ),
            Err("needs_host")
        );

        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "linkTarget", "project": p, "path": "src/app.rs"})
            )
            .unwrap(),
            json!({"kind": "inside"})
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "linkTarget", "project": p, "path": "missing.rs"})
            )
            .unwrap(),
            json!({"kind": "missing"})
        );
    }

    #[test]
    fn redactor_handles_multibyte_utf8_and_bounded_secret_keys_without_panicking() {
        let text = "中文前缀 Bearer abcdef1234567890 和 \"pass\": \"hunter2\" 以及 sk-1234567890abcdef1234 🚀";
        let redacted = redact_log_text(text);
        assert!(redacted.contains("Bearer <redacted>"));
        assert!(redacted.contains("\"pass\": \"<redacted>\""));
        assert!(!redacted.contains("hunter2"));
        assert!(!redacted.contains("sk-1234567890abcdef1234"));
        assert!(redacted.contains("中文前缀"));
        assert!(redacted.contains("🚀"));
    }

    #[cfg(unix)]
    #[test]
    fn blocks_symlink_escapes_and_symlink_to_sensitive_file() {
        use std::os::unix::fs::symlink;

        let ws = TempWorkspace::new("sym-in");
        let outside = TempWorkspace::new("sym-out");
        outside.write("secret.txt", b"outside secret\n");
        ws.write(".env", b"TOKEN=abcdef123456\n");
        symlink(outside.path.join("secret.txt"), ws.path.join("escape.txt")).unwrap();
        symlink(ws.path.join(".env"), ws.path.join("alias.txt")).unwrap();
        let p = ws.project_str();

        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "read", "project": p, "path": "escape.txt"})
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "stat", "project": p, "path": "escape.txt"})
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "read", "project": p, "path": "alias.txt"})
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            files(
                &ws.path,
                &json!({"action": "linkTarget", "project": p, "path": "escape.txt"})
            )
            .unwrap(),
            json!({"kind": "file"})
        );
    }
}
