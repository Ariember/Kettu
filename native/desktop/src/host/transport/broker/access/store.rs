//! Safe profile filesystem I/O for local device access grants and session metadata.
//! Refuses symlinks, Windows reparse points, hardlinks, and oversized files.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::{ResultOf, parse_device_platform};

const MAX_DEVICE_ACCESS_BYTES: u64 = 1024 * 1024;
const MAX_DEVICE_LEASE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: u64 = 32 * 1024 * 1024;
const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn has_single_link(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() == 1
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

fn validate_dir(path: &Path, must_exist: bool) -> ResultOf<bool> {
    if path.as_os_str().is_empty() || path.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("operation_restricted");
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if must_exist {
                Err("operation_restricted")
            } else {
                Ok(false)
            }
        }
        Err(_) => Err("request_failed"),
    }
}

fn check_regular_file_or_missing(path: &Path) -> ResultOf<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() || !has_single_link(&meta) {
                return Err("operation_restricted");
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

fn read_checked_file(path: &Path, max_bytes: u64) -> ResultOf<Option<Vec<u8>>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_file() || !has_single_link(&meta) {
        return Err("operation_restricted");
    }
    if meta.len() > max_bytes {
        return Err("request_failed");
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
    };
    let open_meta = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&open_meta) || !open_meta.is_file() || !has_single_link(&open_meta) {
        return Err("operation_restricted");
    }
    if open_meta.len() > max_bytes {
        return Err("request_failed");
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "request_failed")?;
    if bytes.len() as u64 > max_bytes {
        return Err("request_failed");
    }
    Ok(Some(bytes))
}

fn parse_json_bytes(bytes: Vec<u8>) -> ResultOf<Value> {
    let text = String::from_utf8(bytes).map_err(|_| "request_failed")?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str::<Value>(trimmed).map_err(|_| "request_failed")
}

/// Reads and validates `<profile>/state/device-access.json` without creating files.
pub(super) fn read_allowed_devices(profile: &Path) -> ResultOf<Vec<String>> {
    validate_dir(profile, true)?;
    let state_dir = profile.join("state");
    if !validate_dir(&state_dir, false)? {
        return Ok(Vec::new());
    }
    let file = state_dir.join("device-access.json");
    let Some(bytes) = read_checked_file(&file, MAX_DEVICE_ACCESS_BYTES)? else {
        return Ok(Vec::new());
    };
    let raw = parse_json_bytes(bytes)?;
    let obj = raw.as_object().ok_or("request_failed")?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("request_failed");
    }
    let list = obj
        .get("allowed")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    // Projection applies the UI cap. A read-modify-write must retain every
    // other grant, including those outside that first page.
    for item in list {
        let id = item.as_str().ok_or("request_failed")?;
        if parse_device_platform(id).is_none() {
            return Err("request_failed");
        }
        if !seen.insert(id.to_owned()) {
            continue;
        }
        out.push(id.to_owned());
    }
    Ok(out)
}

fn open_unique_temp_file(target: &Path) -> ResultOf<(PathBuf, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = target.with_file_name(format!(
        ".kettu-device-access-{}-{nanos:x}-{seq:x}.tmp",
        std::process::id()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(&tmp)
        .map(|file| (tmp, file))
        .map_err(|_| "request_failed")
}

fn is_transient_rename_error(err: &io::Error) -> bool {
    #[cfg(windows)]
    {
        if matches!(
            err.raw_os_error(),
            Some(5 | 16 | 32 | 33 | 108 | 170 | 1314 | 1920)
        ) {
            return true;
        }
    }
    matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
    )
}

fn rename_with_retries(from: &Path, to: &Path) -> ResultOf<()> {
    for attempt in 0..=RENAME_RETRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                if !is_transient_rename_error(&err) || attempt >= RENAME_RETRIES {
                    return Err("request_failed");
                }
                #[cfg(windows)]
                if fs::symlink_metadata(to).is_ok_and(|meta| meta.is_dir()) {
                    return Err("request_failed");
                }
                thread::sleep(RENAME_RETRY_BASE.saturating_mul(attempt + 1));
            }
        }
    }
    Err("request_failed")
}

/// Atomically writes `{ "version": 1, "allowed": [...] }` to `<profile>/state/device-access.json`.
pub(super) fn write_allowed_devices(profile: &Path, device_ids: &[String]) -> ResultOf<()> {
    for id in device_ids {
        if parse_device_platform(id).is_none() {
            return Err("invalid_request");
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&json!({
        "version": 1,
        "allowed": device_ids,
    }))
    .map_err(|_| "request_failed")?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_DEVICE_ACCESS_BYTES {
        return Err("request_failed");
    }
    write_state(profile, "device-access.json", &bytes)
}

pub(in super::super) fn read_device_leases(profile: &Path) -> ResultOf<Option<Value>> {
    validate_dir(profile, true)?;
    let state = profile.join("state");
    if !validate_dir(&state, false)? {
        return Ok(None);
    }
    read_checked_file(&state.join("device-leases.json"), MAX_DEVICE_LEASE_BYTES)?
        .map(parse_json_bytes)
        .transpose()
}

pub(in super::super) fn write_device_leases(profile: &Path, payload: &Value) -> ResultOf<()> {
    let bytes = serde_json::to_vec(payload).map_err(|_| "request_failed")?;
    if bytes.len() as u64 > MAX_DEVICE_LEASE_BYTES {
        return Err("request_failed");
    }
    write_state(profile, "device-leases.json", &bytes)
}

fn write_state(profile: &Path, name: &str, bytes: &[u8]) -> ResultOf<()> {
    validate_dir(profile, true)?;
    let state_dir = profile.join("state");
    if !validate_dir(&state_dir, false)? {
        fs::create_dir(&state_dir).map_err(|_| "request_failed")?;
        validate_dir(&state_dir, true)?;
    }
    let target = state_dir.join(name);
    check_regular_file_or_missing(&target)?;
    let legacy_tmp = target.with_extension("json.tmp");
    check_regular_file_or_missing(&legacy_tmp)?;

    let (tmp_path, mut file) = open_unique_temp_file(&target)?;
    let write_res = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| "request_failed");
    drop(file);

    let rename_res = write_res.and_then(|()| rename_with_retries(&tmp_path, &target));
    if rename_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    rename_res
}

fn is_session_record_user_writable(record: &serde_json::Map<String, Value>) -> bool {
    if !matches!(record.get("archivedAt"), None | Some(Value::Null)) {
        return false;
    }
    match record.get("origin").and_then(Value::as_str) {
        Some("bot_work") => {
            record.get("botWorkVisibility").and_then(Value::as_str) == Some("project")
        }
        Some("bot_main" | "routine" | "task") => false,
        _ => true,
    }
}

fn raw_record_title(record: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some(custom) = record.get("customTitle").and_then(Value::as_str) {
        return Some(custom.to_owned());
    }
    if let Some(title) = record.get("title").and_then(Value::as_str) {
        if !title.trim().is_empty() {
            return Some(title.to_owned());
        }
    }
    if record.get("origin").and_then(Value::as_str) == Some("subagent") {
        if let Some(desc) = record.get("description").and_then(Value::as_str) {
            return Some(desc.to_owned());
        }
    }
    None
}

/// Verifies that a bound session is user-writable when present in `<profile>/state/sessions.json`.
/// Fails closed if profile or session store paths are symlinked, reparse points, or hardlinked.
pub(super) fn check_session_writable(profile: &Path, session_id: &str) -> ResultOf<()> {
    validate_dir(profile, true)?;
    let state_dir = profile.join("state");
    if !validate_dir(&state_dir, false)? {
        return Ok(());
    }
    let Some(bytes) = read_checked_file(&state_dir.join("sessions.json"), MAX_SESSIONS_JSON_BYTES)?
    else {
        return Ok(());
    };
    let raw = parse_json_bytes(bytes)?;
    let Some(rows) = raw.get("sessions").and_then(Value::as_array) else {
        return Ok(());
    };
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        if obj.get("id").and_then(Value::as_str) == Some(session_id)
            && !is_session_record_user_writable(obj)
        {
            return Err("operation_restricted");
        }
    }
    Ok(())
}

/// Loads sanitized titles for visible sessions only.
/// Prefers `catalog::catalog` for projected titles and falls back to `state/sessions.json`
/// when a live turn prevents a cold catalog read.
pub(super) fn read_session_titles(
    profile: &Path,
    visible_ids: &HashSet<&str>,
) -> HashMap<String, Option<String>> {
    let mut titles: HashMap<String, Option<String>> = HashMap::new();
    if visible_ids.is_empty() {
        return titles;
    }
    if let Ok(cat) = kettu_host_core::desktop::catalog::catalog(profile)
        && let Some(rows) = cat.get("sessions").and_then(Value::as_array)
    {
        for row in rows {
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !visible_ids.contains(id) {
                continue;
            }
            let title = row.get("title").and_then(Value::as_str).map(str::to_owned);
            titles.insert(id.to_owned(), title);
        }
    }

    // Fill titles from `state/sessions.json` when `catalog::catalog` delegates during a live turn.
    if validate_dir(profile, true).is_err() {
        return titles;
    }
    let state_dir = profile.join("state");
    if validate_dir(&state_dir, false).ok() != Some(true) {
        return titles;
    }
    let Ok(Some(bytes)) =
        read_checked_file(&state_dir.join("sessions.json"), MAX_SESSIONS_JSON_BYTES)
    else {
        return titles;
    };
    let Ok(raw) = parse_json_bytes(bytes) else {
        return titles;
    };
    let Some(rows) = raw.get("sessions").and_then(Value::as_array) else {
        return titles;
    };
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !visible_ids.contains(id) {
            continue;
        }
        titles
            .entry(id.to_owned())
            .and_modify(|existing| {
                if existing.is_none() {
                    *existing = raw_record_title(obj);
                }
            })
            .or_insert_with(|| raw_record_title(obj));
    }
    titles
}
