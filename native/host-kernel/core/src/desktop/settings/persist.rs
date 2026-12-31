//! Atomic persistence and safe raw-settings preparation for `<profile>/settings.json`.
//!
//! Mirrors the symlink/hardlink checks in `native/desktop/preview/live-settings.ts`
//! and the atomic sibling-temp + fsync + retry-rename writer in
//! `native/host-kernel/src/state_file.rs`. Any I/O or link-safety failure during
//! persistence returns `Err("request_failed")` (never `Err("needs_host")`) so a
//! write error is never re-executed by the Node host.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use super::{
    NEEDS_HOST, SETTINGS_FILE_NAME, is_regular_single_link_file, is_symlink_or_reparse,
    json_i64_opt,
};

pub(super) const REQUEST_FAILED: &str = "request_failed";

const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);

/// Validates the profile directory and cached `(raw, snapshot)` state BEFORE
/// attempting any disk mutation. Returns `Err("needs_host")` if the cached
/// state or profile directory cannot be safely owned locally.
pub(super) fn prepare_raw_for_write(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
) -> Result<(Map<String, Value>, Map<String, Value>), &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err(NEEDS_HOST);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(NEEDS_HOST),
    }

    let raw_obj = raw.as_object().ok_or(NEEDS_HOST)?;
    let snap_obj = snapshot.as_object().ok_or(NEEDS_HOST)?;

    // Active remote hosting requires the live Node host to stay in control.
    if raw_obj
        .get("hosting")
        .and_then(|h| h.get("enabled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return Err(NEEDS_HOST);
    }

    let mut next_raw = if raw_obj.is_empty() {
        // Fresh profile without settings.json on disk yet: preserve the initial
        // onboarding state and fresh-profile autoUpdateSafeExtensions choice
        // that load_settings() computed.
        let mut map = Map::new();
        map.insert("version".into(), Value::from(1));
        map.insert("promptSuggestionsDefaultOn".into(), Value::Bool(true));
        if let Some(onboarding) = snap_obj.get("onboarding") {
            map.insert("onboarding".into(), onboarding.clone());
        }
        if let Some(auto_ext) = snap_obj
            .get("updates")
            .and_then(|u| u.get("autoUpdateSafeExtensions"))
            .and_then(Value::as_bool)
            && auto_ext
        {
            let mut updates = Map::new();
            updates.insert("autoUpdateSafeExtensions".into(), Value::Bool(true));
            map.insert("updates".into(), Value::Object(updates));
        }
        map
    } else {
        if json_i64_opt(raw_obj.get("version")) != Some(1) {
            return Err(NEEDS_HOST);
        }
        let mut map = raw_obj.clone();
        // Preserve legacy pre-onboarding behavior (done: true) when rewriting
        // an older v1 profile so onboarding does not re-open on next launch.
        if !map.contains_key("onboarding")
            && let Some(onboarding) = snap_obj.get("onboarding")
        {
            map.insert("onboarding".into(), onboarding.clone());
        }
        // Upgrade legacy promptSuggestionsDefaultOn flag while preserving the
        // effective promptSuggestions value from snapshot.
        if map.get("promptSuggestionsDefaultOn") != Some(&Value::Bool(true)) {
            map.insert("promptSuggestionsDefaultOn".into(), Value::Bool(true));
            if let Some(ps) = snap_obj
                .get("general")
                .and_then(|g| g.get("promptSuggestions"))
                .cloned()
            {
                let general = map
                    .entry("general")
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(gmap) = general.as_object_mut() {
                    gmap.insert("promptSuggestions".into(), ps);
                }
            }
        }
        map
    };

    // Ensure version stays pinned to 1.
    next_raw.insert("version".into(), Value::from(1));

    Ok((next_raw, snap_obj.clone()))
}

/// Checks that an existing file at `path` (if any) is a regular single-link
/// file (no symlink, reparse point, hardlink, or directory).
pub(super) fn check_writable_file(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(REQUEST_FAILED);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}

/// Atomically persists `<profile>/settings.json` with a trailing newline.
/// Never returns `Err("needs_host")`.
pub(super) fn write_settings_json(profile: &Path, raw: &Value) -> Result<(), &'static str> {
    let mut text = serde_json::to_string(raw).map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    let target = profile.join(SETTINGS_FILE_NAME);
    write_file_atomic(&target, text.as_bytes())
}

/// Atomically writes `bytes` to `target` using a unique sibling temporary file,
/// `0o600` mode on Unix, `sync_all`, and Windows-safe retry rename.
/// Never returns `Err("needs_host")`.
pub(super) fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let Some(parent) = target.parent() else {
        return Err(REQUEST_FAILED);
    };
    if parent.as_os_str().is_empty() {
        return Err(REQUEST_FAILED);
    }
    match fs::symlink_metadata(parent) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(parent).map_err(|_| REQUEST_FAILED)?;
        }
        Err(_) => return Err(REQUEST_FAILED),
    }

    // Refuse symlinks, hardlinks, or directories at target or legacy `<file>.tmp`.
    check_writable_file(target)?;
    let legacy_tmp = legacy_temp_path(target);
    check_writable_file(&legacy_tmp)?;
    if let Err(err) = fs::remove_file(&legacy_tmp)
        && err.kind() != io::ErrorKind::NotFound
    {
        return Err(REQUEST_FAILED);
    }

    let (tmp_path, mut file) = open_unique_temp_file(target)?;
    let write_res = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| REQUEST_FAILED);
    drop(file);

    let rename_res = write_res.and_then(|()| rename_with_retries(&tmp_path, target));
    if rename_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    rename_res
}

fn legacy_temp_path(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn open_unique_temp_file(target: &Path) -> Result<(PathBuf, File), &'static str> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = target.with_file_name(format!(
        ".kettu-{}-{start:x}-{id:x}.tmp",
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
        .map_err(|_| REQUEST_FAILED)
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

fn rename_with_retries(from: &Path, to: &Path) -> Result<(), &'static str> {
    for attempt in 0..=RENAME_RETRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                if !is_transient_rename_error(&err) || attempt >= RENAME_RETRIES {
                    return Err(REQUEST_FAILED);
                }
                #[cfg(windows)]
                if fs::symlink_metadata(to).is_ok_and(|meta| meta.is_dir()) {
                    return Err(REQUEST_FAILED);
                }
                let wait = RENAME_RETRY_BASE.saturating_mul(attempt + 1);
                thread::sleep(wait);
            }
        }
    }
    Err(REQUEST_FAILED)
}
