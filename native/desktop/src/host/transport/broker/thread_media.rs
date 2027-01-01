//! Native GPUI broker handler for `Request::ThreadMedia`.
//!
//! Mirrors `native/desktop/preview/live-thread-media.ts`, `native/desktop/preview/protocol.ts`,
//! and `src/agent-host/media.ts` for bounded, session-scoped local raster media resolution.
//! Never performs network fetches or accesses files outside the session's verified scope.

mod raster;
#[cfg(test)]
mod tests;

use super::*;
use crate::thread::images::{MediaResult, Source};
use kettu_host_core::desktop::{sidechat, thread_media as store};
use raster::{MAX_THREAD_IMAGE_BYTES, finalize_raster_bytes, is_raster_image_filename};
#[cfg(test)]
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Component;
use url::Url;

const MAX_SESSION_INDEX: usize = 10_000;
const MAX_MEDIA_PATH_U16: usize = 4_096;
const MAX_ENTRY_ID_U16: usize = 128;
const MAX_ENTRY_IMAGE_INDEX: usize = 1_024;
const MAX_SESSION_ID_U16: usize = 256;
const MAX_STATE_JSON_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PROJECTS_JSON_BYTES: u64 = 8 * 1024 * 1024;
const MAX_HISTORY_SCAN_PAGES: usize = 8;

enum ValidSource<'a> {
    Blob(&'a str),
    File(&'a str),
    Entry { entry: &'a str, index: usize },
}

impl Local {
    pub(super) fn thread_media(
        &mut self,
        path: &Path,
        resume: &Resume,
        command: &CommandLine,
    ) -> ResultOf<Vec<Response>> {
        let Request::ThreadMedia { token, source } = &command.request else {
            return Err("invalid_request");
        };
        let id = command.id;
        if id > MAX_SESSION_INDEX {
            return Err("invalid_session_id");
        }
        if *token == 0 {
            return Err("invalid_token");
        }
        let validated = validate_source(source)?;
        let (session_id, epoch) = resolve_bound_row(resume, id)?;

        let result = match validated {
            ValidSource::Blob(hash) => {
                resolve_original(path, &session_id, store::Source::Blob(hash))
            }
            ValidSource::File(written) => resolve_file(path, id, epoch, &session_id, written),
            ValidSource::Entry { entry, index } => {
                resolve_original(path, &session_id, store::Source::Entry(entry, index))
            }
        };

        Ok(vec![Response {
            v: VERSION,
            update: Update::ThreadMedia {
                id,
                epoch: Some(epoch),
                token: *token,
                result,
            },
        }])
    }
}

fn has_invalid_media_chars(value: &str) -> bool {
    value.chars().any(|c| {
        let code = c as u32;
        code <= 0x1f || code == 0x7f
    })
}

fn utf16_len(value: &str) -> usize {
    if value.is_ascii() {
        value.len()
    } else {
        value.encode_utf16().count()
    }
}

fn validate_source(source: &Source) -> ResultOf<ValidSource<'_>> {
    match source {
        Source::Blob { hash } => {
            if !sidechat::is_valid_blob_hash(hash) {
                return Err("invalid_request");
            }
            Ok(ValidSource::Blob(hash))
        }
        Source::File { path } => {
            let trimmed = path.trim();
            if trimmed.is_empty()
                || utf16_len(path) > MAX_MEDIA_PATH_U16
                || has_invalid_media_chars(path)
            {
                return Err("invalid_request");
            }
            Ok(ValidSource::File(trimmed))
        }
        Source::Entry { entry, index } => {
            if entry.is_empty()
                || utf16_len(entry) > MAX_ENTRY_ID_U16
                || has_invalid_media_chars(entry)
                || *index > MAX_ENTRY_IMAGE_INDEX
            {
                return Err("invalid_request");
            }
            Ok(ValidSource::Entry {
                entry,
                index: *index,
            })
        }
        Source::Thumb => Err("invalid_request"),
    }
}

fn resolve_bound_row(resume: &Resume, id: usize) -> ResultOf<(String, u32)> {
    let session_id = resume.bound(id).ok_or("session_not_started")?;
    if session_id.trim().is_empty()
        || utf16_len(session_id) > MAX_SESSION_ID_U16
        || has_invalid_media_chars(session_id)
    {
        return Err("invalid_session_id");
    }
    let row_key = id.to_string();
    let row = resume.rows.get(&row_key).ok_or("session_not_started")?;
    let epoch = row["epoch"]
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0)
        .ok_or("session_not_started")?;
    let duplicate = resume.rows.iter().any(|(other_key, other)| {
        other_key != &row_key && other["op"] == "open" && other["session"] == session_id
    });
    if duplicate {
        return Err("session_not_started");
    }
    Ok((session_id.to_owned(), epoch))
}

#[cfg(windows)]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

#[cfg(unix)]
fn same_file_identity(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file_identity(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len() && a.modified().ok() == b.modified().ok()
}

fn is_unc_or_device_path(raw: &str) -> bool {
    raw.starts_with(r"\\") || raw.starts_with("//") || raw.starts_with(r"\??\")
}

fn is_safe_local_abs_path(raw: &str) -> bool {
    if raw.is_empty()
        || raw.len() > 32_768
        || raw.starts_with("kettu-host:")
        || is_unc_or_device_path(raw)
        || has_invalid_media_chars(raw)
    {
        return false;
    }
    let p = Path::new(raw);
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    #[cfg(windows)]
    {
        let b = raw.as_bytes();
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
    }
    #[cfg(not(windows))]
    {
        raw.starts_with('/')
    }
}

fn is_bare_root(raw: &str) -> bool {
    #[cfg(windows)]
    {
        let trimmed = raw.trim_end_matches(['\\', '/']);
        let b = trimmed.as_bytes();
        b.is_empty() || (b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
    }
    #[cfg(not(windows))]
    {
        raw.trim_end_matches('/').is_empty()
    }
}

fn is_safe_worktree_path(raw: &str) -> bool {
    is_safe_local_abs_path(raw) && !raw.trim().is_empty() && !is_bare_root(raw)
}

fn canonical_path_key(path: &Path) -> Option<String> {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    let normalized = {
        let stripped = if let Some(rest) = raw.strip_prefix(r"\\?\") {
            let b = rest.as_bytes();
            if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
                rest
            } else {
                return None;
            }
        } else {
            raw.as_ref()
        };
        if is_unc_or_device_path(stripped) {
            return None;
        }
        stripped.replace('\\', "/").to_ascii_lowercase()
    };
    #[cfg(not(windows))]
    let normalized = {
        if is_unc_or_device_path(raw.as_ref()) {
            return None;
        }
        raw.into_owned()
    };
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        Some("/".to_owned())
    } else {
        Some(trimmed.to_owned())
    }
}

fn is_strictly_inside(root_key: &str, child_key: &str) -> bool {
    if root_key == "/" {
        child_key.starts_with('/') && child_key.len() > 1
    } else {
        child_key.len() > root_key.len()
            && child_key.starts_with(root_key)
            && child_key.as_bytes()[root_key.len()] == b'/'
    }
}

fn is_equal_or_inside(root_key: &str, child_key: &str) -> bool {
    child_key == root_key || is_strictly_inside(root_key, child_key)
}

fn normalize_lexical(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let mut has_root = false;
    let mut depth = 0usize;
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => {
                out.push(comp.as_os_str());
                has_root = true;
            }
            Component::CurDir => {}
            Component::Normal(seg) => {
                out.push(seg);
                depth += 1;
            }
            Component::ParentDir => {
                if depth > 0 {
                    out.pop();
                    depth -= 1;
                } else if !has_root {
                    return None;
                }
            }
        }
    }
    has_root.then_some(out)
}

fn probe_safe_rel_path(base: &Path, segments: &[&str]) -> Option<(PathBuf, fs::Metadata)> {
    let base_meta = fs::symlink_metadata(base).ok()?;
    if is_symlink_or_reparse(&base_meta) || !base_meta.is_dir() {
        return None;
    }
    let mut cur = base.to_path_buf();
    let mut last_meta = base_meta;
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty() || *seg == "." || *seg == ".." || seg.contains(['/', '\\', '\0']) {
            return None;
        }
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur).ok()?;
        if is_symlink_or_reparse(&meta) {
            return None;
        }
        if idx + 1 < segments.len() && !meta.is_dir() {
            return None;
        }
        last_meta = meta;
    }
    Some((cur, last_meta))
}

fn read_safe_state_json(profile: &Path, name: &str, max_bytes: u64) -> Option<Value> {
    let (file_path, meta) = probe_safe_rel_path(profile, &["state", name])?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let file = File::open(&file_path).ok()?;
    let opened_meta = file.metadata().ok()?;
    if !opened_meta.is_file() || opened_meta.len() > max_bytes {
        return None;
    }
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if (buf.len() as u64) > max_bytes {
        return None;
    }
    serde_json::from_slice(&buf).ok()
}

fn is_owning_project_archived(profile: &Path, target: &str) -> bool {
    let Some(raw) = read_safe_state_json(profile, "projects.json", MAX_PROJECTS_JSON_BYTES) else {
        return false;
    };
    let Some(projects) = raw.get("projects").and_then(Value::as_array) else {
        return false;
    };
    let Some(target_key) = canonical_path_key(Path::new(target)) else {
        return false;
    };
    for proj in projects {
        let Some(po) = proj.as_object() else {
            continue;
        };
        let Some(pp) = po.get("path").and_then(Value::as_str) else {
            continue;
        };
        if canonical_path_key(Path::new(pp)).as_deref() == Some(target_key.as_str()) {
            return po.get("archivedAt").is_some_and(|v| !v.is_null());
        }
    }
    false
}

enum WorkspaceRoot {
    Ready(PathBuf),
    NotFound,
    Forbidden,
}

fn resolve_session_workspace_root(profile: &Path, session_id: &str) -> WorkspaceRoot {
    let Some(raw) = read_safe_state_json(profile, "sessions.json", MAX_STATE_JSON_BYTES) else {
        return WorkspaceRoot::Forbidden;
    };
    let Some(sessions) = raw.get("sessions").and_then(Value::as_array) else {
        return WorkspaceRoot::Forbidden;
    };
    let Some(rec) = sessions
        .iter()
        .filter_map(Value::as_object)
        .find(|s| s.get("id").and_then(Value::as_str) == Some(session_id))
    else {
        return WorkspaceRoot::Forbidden;
    };

    if rec.get("archivedAt").is_some_and(|v| !v.is_null())
        || rec.get("prepared") == Some(&Value::Bool(true))
        || rec.get("side").is_some_and(|v| !v.is_null())
    {
        return WorkspaceRoot::Forbidden;
    }

    let is_scratch = rec.get("scratch") == Some(&Value::Bool(true));
    if !is_scratch
        && let Some(owner) = rec
            .get("projectOwner")
            .and_then(Value::as_str)
            .or_else(|| rec.get("projectPath").and_then(Value::as_str))
        && is_owning_project_archived(profile, owner)
    {
        return WorkspaceRoot::Forbidden;
    }

    let folder: &str = if let Some(wt_val) = rec.get("worktree").filter(|v| !v.is_null()) {
        let Some(wt) = wt_val.as_object() else {
            return WorkspaceRoot::Forbidden;
        };
        if wt.get("state").and_then(Value::as_str) != Some("ready") {
            return WorkspaceRoot::Forbidden;
        }
        if wt.get("removed").is_some_and(|v| !v.is_null())
            || wt.get("gone") == Some(&Value::Bool(true))
            || wt.get("missing") == Some(&Value::Bool(true))
        {
            return WorkspaceRoot::Forbidden;
        }
        let Some(branch) = wt.get("branch").and_then(Value::as_str) else {
            return WorkspaceRoot::Forbidden;
        };
        if branch.trim().is_empty() || has_invalid_media_chars(branch) {
            return WorkspaceRoot::Forbidden;
        }
        let Some(wt_path) = wt.get("path").and_then(Value::as_str) else {
            return WorkspaceRoot::Forbidden;
        };
        if !is_safe_worktree_path(wt_path) {
            return WorkspaceRoot::Forbidden;
        }
        if let Some(cwd_val) = wt.get("cwd").filter(|v| !v.is_null()) {
            let Some(cwd) = cwd_val.as_str() else {
                return WorkspaceRoot::Forbidden;
            };
            if !is_safe_worktree_path(cwd) {
                return WorkspaceRoot::Forbidden;
            }
            let (Some(wt_key), Some(cwd_key)) = (
                canonical_path_key(Path::new(wt_path)),
                canonical_path_key(Path::new(cwd)),
            ) else {
                return WorkspaceRoot::Forbidden;
            };
            if !is_equal_or_inside(&wt_key, &cwd_key) {
                return WorkspaceRoot::Forbidden;
            }
            if let (Ok(wt_real), Ok(cwd_real)) = (fs::canonicalize(wt_path), fs::canonicalize(cwd))
                && let (Some(wt_rk), Some(cwd_rk)) =
                    (canonical_path_key(&wt_real), canonical_path_key(&cwd_real))
                && !is_equal_or_inside(&wt_rk, &cwd_rk)
            {
                return WorkspaceRoot::Forbidden;
            }
            cwd
        } else {
            wt_path
        }
    } else {
        if is_scratch {
            return WorkspaceRoot::Forbidden;
        }
        let Some(project_path) = rec.get("projectPath").and_then(Value::as_str) else {
            return WorkspaceRoot::Forbidden;
        };
        if !is_safe_local_abs_path(project_path) {
            return WorkspaceRoot::Forbidden;
        }
        project_path
    };

    match fs::canonicalize(folder) {
        Ok(real) => {
            if canonical_path_key(&real).is_none() {
                return WorkspaceRoot::Forbidden;
            }
            match fs::metadata(&real) {
                Ok(meta) if meta.is_dir() => WorkspaceRoot::Ready(real),
                _ => WorkspaceRoot::NotFound,
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => WorkspaceRoot::NotFound,
        Err(_) => WorkspaceRoot::Forbidden,
    }
}

fn url_scheme(value: &str) -> Option<&str> {
    let colon = value.find(':')?;
    if colon < 2 {
        return None;
    }
    let scheme = &value[..colon];
    let mut bytes = scheme.bytes();
    let first = bytes.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        Some(scheme)
    } else {
        None
    }
}

fn is_file_uri(value: &str) -> bool {
    url_scheme(value).is_some_and(|s| s.eq_ignore_ascii_case("file"))
}

fn is_platform_abs_path(value: &str) -> bool {
    #[cfg(windows)]
    {
        let b = value.as_bytes();
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')
    }
    #[cfg(not(windows))]
    {
        value.starts_with('/')
    }
}

fn decode_uri_safe(value: &str) -> Option<String> {
    let raw = value.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            if i + 2 >= raw.len() {
                return None;
            }
            let hi = (raw[i + 1] as char).to_digit(16)?;
            let lo = (raw[i + 2] as char).to_digit(16)?;
            let byte = ((hi << 4) | lo) as u8;
            // Preserve URI delimiters and reject encoded control bytes.
            if byte <= 0x1f || byte == 0x7f {
                return None;
            }
            if matches!(byte, b'/' | b'\\' | b'?' | b'#' | b':') {
                out.extend_from_slice(&raw[i..i + 3]);
            } else {
                out.push(byte);
            }
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    if decoded == value {
        None
    } else {
        Some(decoded)
    }
}

fn resolve_candidate_path(root: &Path, value: &str) -> Option<PathBuf> {
    if value.is_empty() || has_invalid_media_chars(value) || is_unc_or_device_path(value) {
        return None;
    }
    if let Some(scheme) = url_scheme(value) {
        if !scheme.eq_ignore_ascii_case("file") {
            return None;
        }
        let parsed = Url::parse(value).ok()?;
        if parsed.scheme() != "file" {
            return None;
        }
        if let Some(host) = parsed.host_str()
            && !host.is_empty()
            && !host.eq_ignore_ascii_case("localhost")
        {
            return None;
        }
        let path = parsed.to_file_path().ok()?;
        let text = path.to_string_lossy();
        if is_unc_or_device_path(text.as_ref()) || has_invalid_media_chars(text.as_ref()) {
            return None;
        }
        return normalize_lexical(&path);
    }

    // Never resolve home-relative tilde paths without explicit home expansion.
    if value == "~" || value.starts_with("~/") || (cfg!(windows) && value.starts_with("~\\")) {
        return None;
    }

    if is_platform_abs_path(value) {
        return normalize_lexical(Path::new(value));
    }

    #[cfg(windows)]
    {
        let b = value.as_bytes();
        // Reject drive-relative (`C:foo`) and root-relative (`\foo`, `/foo`) Windows paths.
        if value.starts_with(['\\', '/'])
            || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        {
            return None;
        }
    }

    normalize_lexical(&root.join(value))
}

fn candidate_paths(root: &Path, written: &str) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(2);
    if let Some(first) = resolve_candidate_path(root, written) {
        out.push(first);
    }
    if written.contains('%')
        && !is_file_uri(written)
        && let Some(decoded) = decode_uri_safe(written)
        && let Some(second) = resolve_candidate_path(root, &decoded)
        && !out.contains(&second)
    {
        out.push(second);
    }
    out
}

fn resolve_file(
    profile: &Path,
    id: usize,
    epoch: u32,
    session_id: &str,
    written: &str,
) -> MediaResult {
    let root = match resolve_session_workspace_root(profile, session_id) {
        WorkspaceRoot::Ready(dir) => dir,
        WorkspaceRoot::NotFound => return MediaResult::NotFound,
        WorkspaceRoot::Forbidden => return MediaResult::Forbidden,
    };
    let Some(root_key) = canonical_path_key(&root) else {
        return MediaResult::Forbidden;
    };

    let candidates = candidate_paths(&root, written);
    if candidates.is_empty() {
        return MediaResult::Forbidden;
    }

    let mut mentioned_outside: Option<bool> = None;
    let mut refused = false;
    let mut failed = false;
    let mut resolved_real: Option<PathBuf> = None;

    for candidate in candidates {
        let Some(cand_key) = canonical_path_key(&candidate) else {
            refused = true;
            continue;
        };
        let inside_lexically = is_strictly_inside(&root_key, &cand_key);
        if inside_lexically {
            match fs::canonicalize(&candidate) {
                Ok(real) => {
                    let Some(real_key) = canonical_path_key(&real) else {
                        return MediaResult::Forbidden;
                    };
                    // Symlinks escaping the workspace root are always forbidden.
                    if !is_strictly_inside(&root_key, &real_key) {
                        return MediaResult::Forbidden;
                    }
                    resolved_real = Some(real);
                    break;
                }
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                    refused = true;
                    continue;
                }
                Err(_) => {
                    failed = true;
                    continue;
                }
            }
        } else {
            let allowed = *mentioned_outside.get_or_insert_with(|| {
                history_mentions_file(profile, id, epoch, session_id, written)
            });
            if !allowed {
                refused = true;
                continue;
            }
            // Outside-workspace files require explicit thread mention and refuse symlinks.
            match fs::symlink_metadata(&candidate) {
                Ok(meta) => {
                    if is_symlink_or_reparse(&meta) {
                        return MediaResult::Forbidden;
                    }
                    if !meta.is_file() {
                        return MediaResult::NotFound;
                    }
                    match fs::canonicalize(&candidate) {
                        Ok(real) if canonical_path_key(&real).as_deref() == Some(&cand_key) => {
                            resolved_real = Some(real);
                            break;
                        }
                        Ok(_) => return MediaResult::Forbidden,
                        Err(err) if err.kind() == ErrorKind::NotFound => continue,
                        Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                            refused = true;
                            continue;
                        }
                        Err(_) => {
                            failed = true;
                            continue;
                        }
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                    refused = true;
                    continue;
                }
                Err(_) => {
                    failed = true;
                    continue;
                }
            }
        }
    }

    let Some(real) = resolved_real else {
        if refused {
            return MediaResult::Forbidden;
        }
        if failed {
            return MediaResult::Failed;
        }
        return MediaResult::NotFound;
    };

    read_verified_raster_file(&real, None)
}

fn read_verified_raster_file(real: &Path, expected_mime: Option<&str>) -> MediaResult {
    let link_meta = match fs::symlink_metadata(real) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return MediaResult::NotFound,
        Err(err) if err.kind() == ErrorKind::PermissionDenied => return MediaResult::Forbidden,
        Err(_) => return MediaResult::Failed,
    };
    if is_symlink_or_reparse(&link_meta) {
        return MediaResult::Forbidden;
    }
    if !link_meta.is_file() {
        return MediaResult::NotFound;
    }

    let Some(file_name) = real.file_name().and_then(|n| n.to_str()) else {
        return MediaResult::NotMedia;
    };
    if !is_raster_image_filename(file_name) {
        return MediaResult::NotMedia;
    }

    let meta_size = link_meta.len();
    if meta_size == 0 {
        return MediaResult::NotFound;
    }
    if meta_size > MAX_THREAD_IMAGE_BYTES as u64 {
        return MediaResult::TooLarge;
    }

    let file = match File::open(real) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return MediaResult::NotFound,
        Err(err) if err.kind() == ErrorKind::PermissionDenied => return MediaResult::Forbidden,
        Err(_) => return MediaResult::Failed,
    };
    let opened_meta = match file.metadata() {
        Ok(meta) => meta,
        Err(_) => return MediaResult::Failed,
    };
    if !opened_meta.is_file() || !same_file_identity(&link_meta, &opened_meta) {
        return MediaResult::NotFound;
    }
    if fs::canonicalize(real).ok().as_deref() != Some(real) {
        return MediaResult::Forbidden;
    }
    if opened_meta.len() > MAX_THREAD_IMAGE_BYTES as u64 {
        return MediaResult::TooLarge;
    }

    let mut bytes = Vec::with_capacity((opened_meta.len() as usize).min(MAX_THREAD_IMAGE_BYTES));
    if file
        .take((MAX_THREAD_IMAGE_BYTES as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .is_err()
    {
        return MediaResult::Failed;
    }
    finalize_raster_bytes(&bytes, expected_mime)
}

#[cfg(test)]
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn resolve_original(profile: &Path, session: &str, source: store::Source<'_>) -> MediaResult {
    match store::original(profile, session, source) {
        Ok(image) => finalize_raster_bytes(&image.bytes, image.mime.as_deref()),
        Err("not_found") => MediaResult::NotFound,
        Err("too_large") => MediaResult::TooLarge,
        Err("operation_restricted") => MediaResult::Forbidden,
        Err(_) => MediaResult::Failed,
    }
}

fn scan_history_messages<T>(
    profile: &Path,
    id: usize,
    epoch: u32,
    session_id: &str,
    mut inspect: impl FnMut(&Value) -> Option<T>,
) -> Option<T> {
    let mut replay = history::open_with_cursor(profile, id, u64::from(epoch), session_id).ok()?;
    let mut scanned = 0usize;
    for _ in 0..MAX_HISTORY_SCAN_PAGES {
        let messages = replay
            .frames
            .first()
            .and_then(|f| f.get("messages"))
            .and_then(Value::as_array)?;
        let prefix_len = messages.len().saturating_sub(scanned);
        for msg in &messages[..prefix_len] {
            if let Some(found) = inspect(msg) {
                return Some(found);
            }
        }
        scanned = messages.len();
        let Some(before) = replay.older else {
            break;
        };
        replay =
            history::page_with_cursor(profile, id, u64::from(epoch), session_id, before).ok()?;
    }
    None
}

fn message_images(msg: &Value) -> impl Iterator<Item = &Value> {
    let direct = msg
        .get("images")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let nested = msg
        .get("info")
        .and_then(|i| i.get("images"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    direct.chain(nested)
}

fn split_folder_and_name(written: &str) -> Option<(&str, &str)> {
    if is_file_uri(written) {
        return None;
    }
    let slash = written.rfind('/');
    let backslash = if cfg!(windows) {
        written.rfind('\\')
    } else {
        None
    };
    let cut = slash.max(backslash)? + 1;
    let folder = &written[..cut];
    let name = &written[cut..];
    (folder.len() >= 2 && !name.is_empty()).then_some((folder, name))
}

fn history_mentions_file(
    profile: &Path,
    id: usize,
    epoch: u32,
    session_id: &str,
    written: &str,
) -> bool {
    let split = split_folder_and_name(written);
    let mut saw_folder = false;
    let mut saw_name = false;

    let found = scan_history_messages(profile, id, epoch, session_id, |msg| {
        for img in message_images(msg) {
            let Some(src) = img.get("source").and_then(Value::as_object) else {
                continue;
            };
            if src.get("kind").and_then(Value::as_str) == Some("file")
                && src.get("path").and_then(Value::as_str).map(str::trim) == Some(written)
            {
                return Some(true);
            }
        }
        let kind = msg.get("kind").and_then(Value::as_str).unwrap_or("");
        if matches!(kind, "user" | "assistant")
            && let Some(text) = msg.get("text").and_then(Value::as_str)
        {
            if text.contains(written) {
                return Some(true);
            }
            if let Some((folder, name)) = split {
                if text.contains(folder) {
                    saw_folder = true;
                }
                if text.contains(name) {
                    saw_name = true;
                }
                if saw_folder && saw_name {
                    return Some(true);
                }
            }
        }
        None
    });

    found.unwrap_or(false)
}
