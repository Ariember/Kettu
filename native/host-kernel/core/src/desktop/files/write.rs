//! Mutating file creation/write handlers: `write`, `saveCopy`, `create`, and `upload`.
//!
//! All validation, scope checks, and encoding-override checks happen before any disk mutation.
//! Once a write begins, errors always return a terminal `SafeErrorCode` and never `"needs_host"`.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Map, Value, json};

use super::encoding::{
    EncodingChoice, TextEncoding, decode_text, load_encoding_choice, resolve_encoding_place,
};
use super::platform::{
    EntryKind, close_file, create_symlink, fstat_entry, is_rename_refused, is_taken_io,
    lstat_entry, open_exclusive_file, open_resolved_file, preserve_file_mode_fd, read_bytes_at,
    stat_entry, unique_hex_token, validate_local_action_path, write_once_at,
};
use super::roots::resolve_target_root;
use super::{
    ATTACHMENT_BYTES, CanonicalRoot, MAX_SEGMENT_U16, REDACTED, check_optional_fields,
    file_read_limit, is_git_or_short_alias, is_gone_error, is_safe_path, is_sensitive_file,
    is_symlink_or_reparse, open_verified_regular_file, parse_editor_flag, path_key, read_bounded,
    redact_log_text, relative_from_canonical, require_safe_path, resolve_confined, sha256_hex,
    validate_root, within_key,
};

const MAX_SAVE_COPY_ATTEMPTS: usize = 100;
const BACKUP_CHUNK_BYTES: usize = 64 * 1024;
const MAX_UPLOAD_DEPTH: usize = 256;

fn write_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub(super) fn folder_of(rel: &str) -> &str {
    match rel.rfind('/') {
        Some(idx) => &rel[..idx],
        None => "",
    }
}

pub(super) fn name_of(rel: &str) -> &str {
    match rel.rfind('/') {
        Some(idx) => &rel[idx + 1..],
        None => rel,
    }
}

pub(super) fn optional_folder<'a>(raw: Option<&'a Value>) -> Result<&'a str, &'static str> {
    let val = raw.and_then(Value::as_str).ok_or("invalid_path")?;
    if val.is_empty() {
        return Ok("");
    }
    if !is_safe_path(val) {
        return Err("invalid_path");
    }
    Ok(val)
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn document_text<'a>(value: Option<&'a Value>, limit: u64) -> Result<&'a str, &'static str> {
    let text = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if text.contains('\0') {
        return Err("invalid_request");
    }
    if (text.len() as u64) > limit {
        return Err("text_too_long");
    }
    Ok(text)
}

fn checked_text<'a>(value: Option<&'a Value>, limit: u64) -> Result<&'a str, &'static str> {
    let text = document_text(value, limit)?;
    if text.contains(REDACTED) || redact_log_text(text) != text {
        return Err("operation_restricted");
    }
    Ok(text)
}

fn file_name_units(value: &str, utf16: bool) -> usize {
    if utf16 {
        value.encode_utf16().count()
    } else {
        value.len()
    }
}

fn truncate_file_stem(stem: &str, max_units: usize, utf16: bool) -> &str {
    if max_units == 0 {
        return "";
    }
    let mut used = 0usize;
    let mut end = 0usize;
    for ch in stem.chars() {
        let cost = if utf16 { ch.len_utf16() } else { ch.len_utf8() };
        if used + cost > max_units {
            break;
        }
        used += cost;
        end += ch.len_utf8();
    }
    &stem[..end]
}

/// Formats the `n`th copy filename (`a copy.ts`, `a copy 2.ts`; folders omit extensions),
/// clamping to 255 UTF-16 units on Windows or 255 UTF-8 bytes on POSIX.
pub(in crate::desktop) fn copy_file_name(
    name: &str,
    n: usize,
    folder: bool,
    is_windows: bool,
) -> Option<String> {
    let dot = if folder { None } else { name.rfind('.') };
    let (stem, extension) = match dot {
        Some(idx) if idx > 0 => (&name[..idx], &name[idx..]),
        _ => (name, ""),
    };
    let suffix = if n > 1 {
        format!(" copy {n}")
    } else {
        " copy".to_owned()
    };
    let candidate = format!("{stem}{suffix}{extension}");
    if file_name_units(&candidate, is_windows) <= MAX_SEGMENT_U16 {
        return Some(candidate);
    }
    let fixed = file_name_units(&suffix, is_windows) + file_name_units(extension, is_windows);
    let budget = MAX_SEGMENT_U16.saturating_sub(fixed);
    let truncated = truncate_file_stem(stem, budget, is_windows);
    if truncated.is_empty() {
        return None;
    }
    Some(format!("{truncated}{suffix}{extension}"))
}

pub(super) fn real_folder(root: &CanonicalRoot, rel_folder: &str) -> Result<PathBuf, &'static str> {
    let dir = if rel_folder.is_empty() {
        root.path.clone()
    } else {
        resolve_confined(root, rel_folder, false)?
    };
    let info = stat_entry(&dir).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if info.kind != EntryKind::Directory {
        return Err("invalid_request");
    }
    Ok(dir)
}

pub(super) fn remove_empty_folders(dirs: &[PathBuf]) {
    for dir in dirs.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
}

/// Creates missing parent folders segment-by-segment strictly inside `root`, refusing symlink
/// escapes and `.git` aliases, and removing any newly created empty folders on failure.
pub(super) fn make_folders_with_tracking(
    root: &CanonicalRoot,
    rel_folder: &str,
) -> Result<(PathBuf, Vec<PathBuf>), &'static str> {
    if rel_folder.is_empty() {
        return Ok((root.path.clone(), Vec::new()));
    }
    if !is_safe_path(rel_folder) {
        return Err("invalid_path");
    }
    let mut current = root.path.clone();
    let mut created: Vec<PathBuf> = Vec::new();
    let res = (|| -> Result<PathBuf, &'static str> {
        for segment in rel_folder.split('/') {
            let next = current.join(segment);
            let made = match fs::create_dir(&next) {
                Ok(()) => {
                    created.push(next.clone());
                    true
                }
                Err(err) if is_taken_io(&err) => false,
                Err(_) => return Err("request_failed"),
            };
            let real = fs::canonicalize(&next).map_err(|err| {
                if is_gone_error(&err) {
                    "not_found"
                } else {
                    "operation_restricted"
                }
            })?;
            if made && let Some(last) = created.last_mut() {
                *last = real.clone();
            }
            let real_key = path_key(&real);
            if !within_key(&root.key, &real_key) {
                return Err("operation_restricted");
            }
            if real_key != root.key {
                let Some(real_rel) = relative_from_canonical(&root.path, &real) else {
                    return Err("operation_restricted");
                };
                if real_rel.split('/').any(is_git_or_short_alias) {
                    return Err("operation_restricted");
                }
            }
            let info = stat_entry(&real).map_err(|err| {
                if is_gone_error(&err) {
                    "not_found"
                } else {
                    "request_failed"
                }
            })?;
            if info.kind != EntryKind::Directory {
                return Err("invalid_request");
            }
            current = real;
        }
        Ok(current)
    })();
    match res {
        Ok(dir) => Ok((dir, created)),
        Err(code) => {
            remove_empty_folders(&created);
            Err(code)
        }
    }
}

// ---------------------------------------------------------------------------
// Hardlink-safe in-place write & atomic temp-file replacement
// ---------------------------------------------------------------------------

struct InPlaceBackup {
    bytes: Vec<u8>,
    complete: bool,
}

fn should_write_in_place(nlink: Option<u64>) -> bool {
    nlink != Some(1)
}

fn write_all_at(file: &File, data: &[u8], start_offset: u64) -> io::Result<()> {
    let mut written = 0usize;
    while written < data.len() {
        let remaining = data.len() - written;
        let offset = start_offset + written as u64;
        let n = write_once_at(file, &data[written..], offset)?;
        if n == 0 || n > remaining {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short write made no progress",
            ));
        }
        written += n;
    }
    Ok(())
}

fn read_in_place_backup(
    file: &File,
    write_len: usize,
    max_backup_bytes: usize,
) -> io::Result<InPlaceBackup> {
    let before_size = file.metadata()?.len();
    let max_backup_u64 = max_backup_bytes as u64;
    if before_size <= max_backup_u64 {
        let cap = max_backup_bytes.saturating_add(1);
        let first_len = ((before_size as usize).saturating_add(1)).min(cap);
        let mut buf = read_bytes_at(file, 0, first_len)?;
        if (buf.len() as u64) <= before_size {
            return Ok(InPlaceBackup {
                bytes: buf,
                complete: true,
            });
        }
        if buf.len() >= cap {
            buf.truncate(write_len.min(buf.len()));
            return Ok(InPlaceBackup {
                bytes: buf,
                complete: false,
            });
        }
        while buf.len() < cap {
            let want = BACKUP_CHUNK_BYTES.min(cap - buf.len());
            let chunk = read_bytes_at(file, buf.len() as u64, want)?;
            if chunk.is_empty() {
                break;
            }
            buf.extend_from_slice(&chunk);
        }
        if buf.len() <= max_backup_bytes {
            return Ok(InPlaceBackup {
                bytes: buf,
                complete: true,
            });
        }
        buf.truncate(write_len.min(buf.len()));
        return Ok(InPlaceBackup {
            bytes: buf,
            complete: false,
        });
    }

    let prefix_len = (write_len as u64).min(before_size) as usize;
    if prefix_len == 0 {
        return Ok(InPlaceBackup {
            bytes: Vec::new(),
            complete: false,
        });
    }
    let bytes = read_bytes_at(file, 0, prefix_len)?;
    let complete = bytes.len() < prefix_len;
    Ok(InPlaceBackup { bytes, complete })
}

fn rollback_in_place(file: &File, backup: &InPlaceBackup) {
    let mut needs_final_truncate = backup.complete;
    if backup.complete
        && let Ok(meta) = file.metadata()
    {
        needs_final_truncate = false;
        if meta.len() > backup.bytes.len() as u64
            && file.set_len(backup.bytes.len() as u64).is_err()
        {
            needs_final_truncate = true;
        }
    }
    let _ = write_all_at(file, &backup.bytes, 0);
    if needs_final_truncate {
        let _ = file.set_len(backup.bytes.len() as u64);
    }
    let _ = file.sync_all();
}

fn matches_version_on_open_file(
    file: &File,
    expected_version: &str,
    limit: u64,
) -> Result<bool, &'static str> {
    let info = fstat_entry(file).map_err(|_| "request_failed")?;
    if info.kind != EntryKind::File || info.size > limit {
        return Ok(false);
    }
    let size = usize::try_from(info.size).map_err(|_| "request_failed")?;
    let bytes = read_bytes_at(file, 0, size).map_err(|_| "request_failed")?;
    let probe = read_bytes_at(file, bytes.len() as u64, 1).map_err(|_| "request_failed")?;
    if !probe.is_empty() {
        return Ok(false);
    }
    Ok(sha256_hex(&bytes) == expected_version)
}

fn write_in_place_checked(
    canonical: &Path,
    bytes: &[u8],
    expected_version: &str,
    limit: u64,
) -> Result<(), &'static str> {
    let file = open_resolved_file(canonical, true).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    let info = fstat_entry(&file).map_err(|_| "request_failed")?;
    if info.kind == EntryKind::Directory {
        return Err("invalid_request");
    }
    if info.kind != EntryKind::File {
        return Err("operation_restricted");
    }
    if !matches_version_on_open_file(&file, expected_version, limit)? {
        return Err("conflict");
    }

    let backup_cap = usize::try_from(limit).unwrap_or(usize::MAX - 1);
    let backup =
        read_in_place_backup(&file, bytes.len(), backup_cap).map_err(|_| "request_failed")?;

    let mut truncated = false;
    let commit = (|| -> io::Result<()> {
        write_all_at(&file, bytes, 0)?;
        file.set_len(bytes.len() as u64)?;
        truncated = true;
        file.sync_all()?;
        let synced_len = file.metadata()?.len();
        if synced_len != bytes.len() as u64 {
            return Err(io::Error::other("in-place write size mismatch"));
        }
        Ok(())
    })();

    if commit.is_err() {
        if backup.complete || !truncated {
            rollback_in_place(&file, &backup);
        }
        return Err("request_failed");
    }
    close_file(file).map_err(|_| "request_failed")
}

fn create_sibling_temp(parent: &Path, mode: u32) -> io::Result<(PathBuf, File)> {
    for _ in 0..8 {
        let candidate = parent.join(format!(".kettu-{}.kettu-tmp", unique_hex_token(8)));
        match open_exclusive_file(&candidate, mode) {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if is_taken_io(&err) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique temporary file",
    ))
}

fn verify_disk_before_write(
    canonical: &Path,
    editor: bool,
    choice: EncodingChoice,
    expected_version: &str,
    limit: u64,
) -> Result<(u32, Option<u64>), &'static str> {
    let (mut file, meta) = match open_verified_regular_file(canonical) {
        Ok(pair) => pair,
        Err("is_directory") => return Err("invalid_request"),
        Err(code) => return Err(code),
    };

    let reported_size = meta.len();
    if reported_size > limit {
        return Err("operation_restricted");
    }
    let (current_bytes, exceeded) = read_bounded(&mut file, limit)?;
    if exceeded {
        return Err("operation_restricted");
    }

    let disk_version = sha256_hex(&current_bytes);
    if let Some(decoded) = decode_text(&current_bytes, choice, None) {
        let editable = decoded.encoding == TextEncoding::Utf8 && decoded.exact;
        if !editable {
            return Err("operation_restricted");
        }
        if !editor
            && (decoded.text.contains(REDACTED) || redact_log_text(&decoded.text) != decoded.text)
        {
            return Err("operation_restricted");
        }
    }

    if disk_version != expected_version {
        return Err("conflict");
    }

    let entry = fstat_entry(&file).map_err(|_| "request_failed")?;
    Ok((entry.mode, entry.nlink))
}

fn replace_atomic_checked(
    canonical: &Path,
    bytes: &[u8],
    mode: u32,
    editor: bool,
    choice: EncodingChoice,
    expected_version: &str,
    limit: u64,
) -> Result<(), &'static str> {
    let parent = canonical.parent().ok_or("request_failed")?;
    let file_mode = mode & 0o7777;
    let open_mode = if file_mode == 0 { 0o666 } else { file_mode };
    let (temp_path, mut temp_file) =
        create_sibling_temp(parent, open_mode).map_err(|_| "request_failed")?;

    let write_res = (|| -> io::Result<()> {
        temp_file.write_all(bytes)?;
        preserve_file_mode_fd(&temp_file, file_mode)?;
        temp_file.sync_all()?;
        Ok(())
    })();
    if write_res.is_err() {
        drop(temp_file);
        let _ = fs::remove_file(&temp_path);
        return Err("request_failed");
    }
    if close_file(temp_file).is_err() {
        let _ = fs::remove_file(&temp_path);
        return Err("request_failed");
    }

    // Recheck version right before publishing the temp file.
    if let Err(code) = verify_disk_before_write(canonical, editor, choice, expected_version, limit)
    {
        let _ = fs::remove_file(&temp_path);
        return Err(code);
    }

    if let Err(err) = fs::rename(&temp_path, canonical) {
        let _ = fs::remove_file(&temp_path);
        if cfg!(windows) && is_rename_refused(&err) {
            return write_in_place_checked(canonical, bytes, expected_version, limit);
        }
        return Err("request_failed");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Action: write
// ---------------------------------------------------------------------------

pub(super) fn handle_write(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path", "version", "text"], &["root", "editor"])?;
    let editor = parse_editor_flag(body)?;
    let target_root =
        resolve_target_root(profile, base, workspace_root, project_str, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    let version = body
        .get("version")
        .and_then(Value::as_str)
        .filter(|v| is_sha256_hex(v))
        .ok_or("invalid_request")?;
    let limit = file_read_limit(rel);
    let text = if editor {
        document_text(body.get("text"), limit)?
    } else {
        checked_text(body.get("text"), limit)?
    };
    if !editor && is_sensitive_file(rel) {
        return Err("operation_restricted");
    }

    let place = resolve_encoding_place(
        profile,
        base,
        workspace_root,
        &target_root,
        &target_root,
        rel,
    )?;
    let choice = load_encoding_choice(profile, &place)?;

    let _guard = write_lock().lock().map_err(|_| "request_failed")?;
    let canonical_root = validate_root(&target_root)?;
    let canonical = resolve_confined(&canonical_root, rel, !editor)?;

    let (mode, nlink) = verify_disk_before_write(&canonical, editor, choice, version, limit)?;
    let bytes = text.as_bytes();
    if should_write_in_place(nlink) {
        write_in_place_checked(&canonical, bytes, version, limit)?;
    } else {
        replace_atomic_checked(&canonical, bytes, mode, editor, choice, version, limit)?;
    }

    Ok(json!({
        "size": bytes.len(),
        "version": sha256_hex(bytes),
    }))
}

// ---------------------------------------------------------------------------
// Action: saveCopy
// ---------------------------------------------------------------------------

fn write_new_bytes_exclusive(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = open_exclusive_file(target, 0o666)?;
    if let Err(err) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(target);
        return Err(err);
    }
    if let Err(err) = close_file(file) {
        let _ = fs::remove_file(target);
        return Err(err);
    }
    Ok(())
}

fn is_create_collision(target: &Path, err: &io::Error) -> bool {
    is_taken_io(err)
        || (cfg!(windows)
            && err.kind() == io::ErrorKind::PermissionDenied
            && lstat_entry(target).is_ok_and(|m| m.kind == EntryKind::Directory))
}

pub(super) fn handle_save_copy(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path", "text"], &["root", "editor"])?;
    let editor = parse_editor_flag(body)?;
    let target_root =
        resolve_target_root(profile, base, workspace_root, project_str, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    if !editor && is_sensitive_file(rel) {
        return Err("operation_restricted");
    }
    let limit = file_read_limit(rel);
    let text = if editor {
        document_text(body.get("text"), limit)?
    } else {
        checked_text(body.get("text"), limit)?
    };

    let folder = folder_of(rel);
    let base_name = name_of(rel);
    let bytes = text.as_bytes();
    let size = bytes.len();
    let version = sha256_hex(bytes);

    let canonical_root = validate_root(&target_root)?;
    let parent = real_folder(&canonical_root, folder)?;

    for n in 1..=MAX_SAVE_COPY_ATTEMPTS {
        let Some(copy_name) = copy_file_name(base_name, n, false, cfg!(windows)) else {
            return Err("invalid_path");
        };
        let candidate = if folder.is_empty() {
            copy_name.clone()
        } else {
            format!("{folder}/{copy_name}")
        };
        if !is_safe_path(&candidate) || (!editor && is_sensitive_file(&candidate)) {
            return Err("operation_restricted");
        }
        let target = parent.join(&copy_name);
        match write_new_bytes_exclusive(&target, bytes) {
            Ok(()) => {
                return Ok(json!({
                    "path": candidate,
                    "size": size,
                    "version": version,
                }));
            }
            Err(err) if is_create_collision(&target, &err) => continue,
            Err(_) => return Err("request_failed"),
        }
    }
    Err("conflict")
}

// ---------------------------------------------------------------------------
// Action: create
// ---------------------------------------------------------------------------

pub(super) fn handle_create(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path", "kind"], &["root"])?;
    let target_root =
        resolve_target_root(profile, base, workspace_root, project_str, body.get("root"))?;
    let rel = require_safe_path(body, "path")?;
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| matches!(*k, "file" | "folder"))
        .ok_or("invalid_request")?;

    let canonical_root = validate_root(&target_root)?;
    let (parent, created) = make_folders_with_tracking(&canonical_root, folder_of(rel))?;
    let target = parent.join(name_of(rel));
    let res = match kind {
        "folder" => fs::create_dir(&target),
        "file" => open_exclusive_file(&target, 0o666).and_then(close_file),
        _ => unreachable!(),
    };
    match res {
        Ok(()) => Ok(Value::Null),
        Err(err) => {
            remove_empty_folders(&created);
            if is_create_collision(&target, &err) {
                Err("conflict")
            } else {
                Err("request_failed")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Action: upload (`dataBase64` and validated `localPath`)
// ---------------------------------------------------------------------------

fn decode_bounded_base64(raw: &Value, max_bytes: u64) -> Result<Vec<u8>, &'static str> {
    let text = raw.as_str().ok_or("invalid_request")?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let max_encoded = max_bytes.div_ceil(3).saturating_mul(4);
    if (trimmed.len() as u64) > max_encoded {
        return Err("text_too_long");
    }
    if trimmed.len() % 4 != 0
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        return Err("invalid_request");
    }
    let bytes = BASE64_STANDARD
        .decode(trimmed)
        .map_err(|_| "invalid_request")?;
    if (bytes.len() as u64) > max_bytes {
        return Err("text_too_long");
    }
    Ok(bytes)
}

fn copy_new_file_exclusive(src: &Path, dest: &Path) -> io::Result<()> {
    let mut src_file = File::open(src)?;
    let mut dst_file = open_exclusive_file(dest, 0o666)?;
    if let Err(err) = io::copy(&mut src_file, &mut dst_file) {
        drop(dst_file);
        let _ = fs::remove_file(dest);
        return Err(err);
    }
    if let Err(err) = close_file(dst_file) {
        let _ = fs::remove_file(dest);
        return Err(err);
    }
    Ok(())
}

fn put_file_with<F>(parent: &Path, name: &str, replace: bool, make: F) -> Result<(), &'static str>
where
    F: Fn(&Path) -> io::Result<()>,
{
    let target = parent.join(name);
    match make(&target) {
        Ok(()) => return Ok(()),
        Err(err) if is_create_collision(&target, &err) => {
            if !replace {
                return Err("conflict");
            }
        }
        Err(_) => return Err("request_failed"),
    }

    if let Ok(there) = lstat_entry(&target)
        && there.kind == EntryKind::Directory
    {
        return Err("invalid_request");
    }

    let mut temp_path = None;
    for _ in 0..8 {
        let candidate = parent.join(format!(".kettu-{}.kettu-tmp", unique_hex_token(8)));
        match make(&candidate) {
            Ok(()) => {
                temp_path = Some(candidate);
                break;
            }
            Err(err) if is_taken_io(&err) => continue,
            Err(_) => return Err("request_failed"),
        }
    }
    let Some(temp) = temp_path else {
        return Err("request_failed");
    };
    if fs::rename(&temp, &target).is_err() {
        let _ = fs::remove_file(&temp);
        return Err("request_failed");
    }
    Ok(())
}

fn put_folder(
    from: &Path,
    parent: &Path,
    name: &str,
    replace: bool,
    depth: usize,
) -> Result<(), &'static str> {
    if depth > MAX_UPLOAD_DEPTH {
        return Err("request_failed");
    }
    let target = parent.join(name);
    match fs::create_dir(&target) {
        Ok(()) => {}
        Err(err) if is_taken_io(&err) => {
            if !replace {
                return Err("conflict");
            }
            let there = lstat_entry(&target).map_err(|_| "request_failed")?;
            if there.kind != EntryKind::Directory {
                return Err("invalid_request");
            }
        }
        Err(_) => return Err("request_failed"),
    }

    let entries = fs::read_dir(from).map_err(|_| "request_failed")?;
    for entry_res in entries {
        let entry = entry_res.map_err(|_| "request_failed")?;
        let os_name = entry.file_name();
        let Some(entry_name) = os_name.to_str() else {
            continue;
        };
        if is_git_or_short_alias(entry_name) {
            continue;
        }
        let source = entry.path();
        let meta = fs::symlink_metadata(&source).map_err(|_| "request_failed")?;
        if is_symlink_or_reparse(&meta) {
            let link_target = fs::read_link(&source).map_err(|_| "request_failed")?;
            put_file_with(&target, entry_name, true, |at| {
                create_symlink(&link_target, at, &meta)
            })?;
        } else if meta.is_dir() {
            put_folder(&source, &target, entry_name, true, depth + 1)?;
        } else if meta.is_file() {
            put_file_with(&target, entry_name, true, |at| {
                copy_new_file_exclusive(&source, at)
            })?;
        }
    }
    Ok(())
}

pub(super) fn handle_upload(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(
        body,
        &["folder", "name"],
        &["replace", "dataBase64", "localPath", "root"],
    )?;
    let target_root =
        resolve_target_root(profile, base, workspace_root, project_str, body.get("root"))?;
    let folder = optional_folder(body.get("folder"))?;
    let name = require_safe_path(body, "name")?;
    if name.contains('/') {
        return Err("invalid_path");
    }
    let target_path = if folder.is_empty() {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    };
    if !is_safe_path(&target_path) {
        return Err("invalid_path");
    }
    let replace = match body.get("replace") {
        None => false,
        Some(v) => v.as_bool().ok_or("invalid_request")?,
    };
    let has_bytes = body.contains_key("dataBase64");
    let has_local = body.contains_key("localPath");
    if has_bytes == has_local {
        return Err("invalid_request");
    }

    let canonical_root = validate_root(&target_root)?;

    if has_bytes {
        let bytes = decode_bounded_base64(
            body.get("dataBase64").ok_or("invalid_request")?,
            ATTACHMENT_BYTES,
        )?;
        let parent = real_folder(&canonical_root, folder)?;
        put_file_with(&parent, name, replace, |at| {
            write_new_bytes_exclusive(at, &bytes)
        })?;
        return Ok(json!({
            "path": target_path,
            "size": bytes.len(),
        }));
    }

    let raw_local = body
        .get("localPath")
        .and_then(Value::as_str)
        .ok_or("invalid_path")?;
    let valid_local = validate_local_action_path(raw_local).ok_or("invalid_path")?;
    let local_path = Path::new(&valid_local);
    let src_meta = fs::symlink_metadata(local_path).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if is_symlink_or_reparse(&src_meta) || (!src_meta.is_file() && !src_meta.is_dir()) {
        return Err("operation_restricted");
    }
    let parent = real_folder(&canonical_root, folder)?;
    if src_meta.is_dir() {
        let real_from = fs::canonicalize(local_path).map_err(|err| {
            if is_gone_error(&err) {
                "not_found"
            } else {
                "request_failed"
            }
        })?;
        let dest = parent.join(name);
        if within_key(&path_key(&real_from), &path_key(&dest)) {
            return Err("invalid_request");
        }
        put_folder(&real_from, &parent, name, replace, 0)?;
        return Ok(json!({
            "path": target_path,
            "size": 0,
        }));
    }

    let size = src_meta.len();
    put_file_with(&parent, name, replace, |at| {
        copy_new_file_exclusive(local_path, at)
    })?;
    Ok(json!({
        "path": target_path,
        "size": size,
    }))
}
