//! Controlled storage scanner, safe regenerable-cache cleaner, online search index
//! rebuilder, and archived session statistics for the native desktop admin service.
//!
//! Mirrors `native/desktop/preview/live-admin-storage.ts`, `src/host-services/storage-cleanup.ts`,
//! and `ArchivedList.archivedStats()` (`src/agent-host/sessions/archived-list.ts`).
//!
//! Security invariants:
//! 1. Profile paths come only from the broker's locked profile, never from wire requests.
//! 2. Rejects symlinks/reparse points, relative paths, missing `gpui-lock.sqlite`, non-Oinas
//!    profile names, and reserved Kettu profile directories.
//! 3. `threads.db` (and WAL/SHM) and `state/blobs/` are strictly read-only and never modified.
//! 4. Every cleanup enforces two-step confirmation (`confirmed: true`, `expectedRevision`,
//!    `expectedBytes`, `expectedFileCount`) and re-scans disk immediately before deleting.

use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use super::{
    CONFLICT, FAILED, HOST_IS_WINDOWS, INVALID, MAX_JSON_BYTES, MAX_SESSIONS_JSON_BYTES,
    MAX_STORAGE_PROJECTS, NOT_FOUND, RESTRICTED, ResultOf, check_allowed_keys, has_control_char,
    is_symlink_or_reparse, json_safe_nonneg_u64, parse_expected_nonneg_u64,
    parse_expected_revision, path_key, read_safe_file_bytes, read_safe_json, require_confirmed,
    safe_folder_hint,
};
use crate::desktop::profile::{DESKTOP_DEV_PROFILE_DIR, DESKTOP_PROFILE_DIR, PROFILE_LOCK_FILE};

const SEARCH_INDEX_FORMAT: u32 = 5;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_WALK_DEPTH: usize = 16;

const THREADS_DB_FILES: &[&str] = &["threads.db", "threads.db-wal", "threads.db-shm"];
const CHROMIUM_CACHE_DIRS: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "GrShaderCache",
    "GraphiteDawnCache",
    "ShaderCache",
];
const RELEASE_NOTES_CACHE_FILE: &str = "release-notes-cache.json";
const RELEASE_HIGHLIGHT_CACHE_DIR: &str = "release-notes-highlights";

const DISPLAY_ORDER: &[&str] = &[
    "rotatedLogs",
    "caches",
    "staleUpdates",
    "searchIndex",
    "threads",
];

const CLEAN_KEYS: &[&str] = &[
    "action",
    "categories",
    "confirmed",
    "expectedRevision",
    "expectedBytes",
    "expectedFileCount",
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct WireCategory {
    id: &'static str,
    bytes: u64,
    file_count: usize,
    protected: bool,
    cleanable: bool,
    rebuilds: bool,
    obsolete_file_count: usize,
    disabled_reason: Option<&'static str>,
}

impl WireCategory {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "bytes": self.bytes,
            "fileCount": self.file_count,
            "protected": self.protected,
            "cleanable": self.cleanable,
            "rebuilds": self.rebuilds,
            "obsoleteFileCount": self.obsolete_file_count,
            "disabledReason": self.disabled_reason,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WireScan {
    scanned_at: u64,
    total_bytes: u64,
    cleanable_bytes: u64,
    protected_bytes: u64,
    unavailable_bytes: u64,
    categories: Vec<WireCategory>,
}

impl WireScan {
    fn to_json(&self) -> Value {
        json!({
            "scannedAt": self.scanned_at,
            "totalBytes": self.total_bytes,
            "cleanableBytes": self.cleanable_bytes,
            "protectedBytes": self.protected_bytes,
            "unavailableBytes": self.unavailable_bytes,
            "categories": self.categories.iter().map(WireCategory::to_json).collect::<Vec<_>>(),
        })
    }

    fn category(&self, id: &str) -> Option<&WireCategory> {
        self.categories.iter().find(|c| c.id == id)
    }
}

#[derive(Default)]
pub struct StorageState {
    revision: u64,
    last_scan: Option<WireScan>,
    last_scan_profile: Option<PathBuf>,
}

impl StorageState {
    /// Handles `storageStats`, `storageScan`, and `storageClean`.
    ///
    /// Returns `(reply, rebuilt_search_index)` so the broker can invalidate cached search
    /// grants when the search index was rebuilt.
    pub fn handle(&mut self, profile: &Path, data: &Value, now_ms: u64) -> ResultOf<(Value, bool)> {
        self.handle_with_reserved(profile, data, now_ms, &[])
    }

    pub(crate) fn handle_with_reserved(
        &mut self,
        profile: &Path,
        data: &Value,
        now_ms: u64,
        extra_reserved: &[PathBuf],
    ) -> ResultOf<(Value, bool)> {
        let obj = data.as_object().ok_or(INVALID)?;
        let action = obj.get("action").and_then(Value::as_str).ok_or(INVALID)?;
        match action {
            "storageStats" => {
                check_allowed_keys(obj, &["action"])?;
                let stats = compute_archived_stats(profile)?;
                Ok((json!({ "action": "storageStats", "stats": stats }), false))
            }
            "storageScan" => {
                check_allowed_keys(obj, &["action"])?;
                let canonical = resolve_controlled_profile(profile, extra_reserved)?;
                let scan = scan_profile(&canonical, now_ms)?;
                self.last_scan = Some(scan.clone());
                self.last_scan_profile = Some(canonical);
                self.revision += 1;
                Ok((
                    json!({
                        "action": "storageScan",
                        "revision": self.revision,
                        "scan": scan.to_json(),
                    }),
                    false,
                ))
            }
            "storageClean" => {
                check_allowed_keys(obj, CLEAN_KEYS)?;
                require_confirmed(obj)?;
                let expected_revision = parse_expected_revision(obj)?;
                let expected_bytes = parse_expected_nonneg_u64(obj, "expectedBytes")?;
                let expected_files =
                    usize::try_from(parse_expected_nonneg_u64(obj, "expectedFileCount")?)
                        .map_err(|_| INVALID)?;
                let requested = parse_clean_categories(obj.get("categories"))?;

                let canonical = resolve_controlled_profile(profile, extra_reserved)?;
                let recording = is_diagnostics_recording(&canonical, now_ms);
                for &id in &requested {
                    if !is_category_enabled(id, recording) {
                        return Err(RESTRICTED);
                    }
                }

                let (Some(previous), Some(prev_profile)) =
                    (self.last_scan.as_ref(), self.last_scan_profile.as_ref())
                else {
                    return Err(CONFLICT);
                };
                if self.revision == 0 || expected_revision != self.revision {
                    return Err(CONFLICT);
                }

                let mut expected_total_bytes = 0u64;
                let mut expected_total_files = 0usize;
                for &id in &requested {
                    let known = previous.category(id).ok_or(RESTRICTED)?;
                    if !known.cleanable {
                        return Err(RESTRICTED);
                    }
                    if known.bytes == 0 && known.file_count == 0 {
                        return Err(NOT_FOUND);
                    }
                    expected_total_bytes = expected_total_bytes.saturating_add(known.bytes);
                    expected_total_files = expected_total_files.saturating_add(known.file_count);
                }
                if expected_bytes != expected_total_bytes || expected_files != expected_total_files
                {
                    return Err(CONFLICT);
                }

                if !same_path_platform(&canonical, prev_profile) {
                    self.last_scan = None;
                    self.last_scan_profile = None;
                    self.revision += 1;
                    return Err(CONFLICT);
                }

                // Re-scan disk immediately before deleting to enforce TOCTOU protection.
                let live_scan = scan_profile(&canonical, now_ms)?;
                for &id in &requested {
                    let known = previous.category(id).ok_or(RESTRICTED)?;
                    let Some(live) = live_scan.category(id) else {
                        self.last_scan = Some(live_scan);
                        self.revision += 1;
                        return Err(RESTRICTED);
                    };
                    if !live.cleanable {
                        self.last_scan = Some(live_scan);
                        self.revision += 1;
                        return Err(RESTRICTED);
                    }
                    if live.bytes == 0 && live.file_count == 0 {
                        self.last_scan = Some(live_scan);
                        self.revision += 1;
                        return Err(NOT_FOUND);
                    }
                    if live.bytes != known.bytes || live.file_count != known.file_count {
                        self.last_scan = Some(live_scan);
                        self.revision += 1;
                        return Err(CONFLICT);
                    }
                }

                let (clean_result, after_scan, rebuilt_search) =
                    execute_clean(&canonical, &requested, now_ms)?;
                self.last_scan = Some(after_scan.clone());
                self.last_scan_profile = Some(canonical);
                self.revision += 1;

                Ok((
                    json!({
                        "action": "storageClean",
                        "revision": self.revision,
                        "result": clean_result,
                        "scan": after_scan.to_json(),
                    }),
                    rebuilt_search,
                ))
            }
            _ => Err(INVALID),
        }
    }
}

fn parse_clean_categories(raw: Option<&Value>) -> ResultOf<Vec<&'static str>> {
    let arr = raw.and_then(Value::as_array).ok_or(INVALID)?;
    if arr.is_empty() || arr.len() > 4 {
        return Err(INVALID);
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or(INVALID)?;
        let canonical = match s {
            "rotatedLogs" => "rotatedLogs",
            "caches" => "caches",
            "staleUpdates" => "staleUpdates",
            "searchIndex" => "searchIndex",
            _ => return Err(INVALID),
        };
        if !seen.insert(canonical) {
            return Err(INVALID);
        }
        out.push(canonical);
    }
    Ok(out)
}

fn is_category_enabled(id: &str, recording: bool) -> bool {
    match id {
        "caches" => true,
        "rotatedLogs" => !recording,
        "searchIndex" => true,
        _ => false,
    }
}

fn disabled_reason_for(id: &str, recording: bool) -> Option<&'static str> {
    match id {
        "caches" => None,
        "rotatedLogs" => recording.then_some("recording"),
        "staleUpdates" => Some("no_updater_owner"),
        "searchIndex" => None,
        "threads" => Some("protected_history"),
        _ => Some("protected_history"),
    }
}

// ---------------------------------------------------------------------------
// Controlled profile containment validation
// ---------------------------------------------------------------------------

pub(crate) fn resolve_controlled_profile(
    raw_profile: &Path,
    extra_reserved: &[PathBuf],
) -> ResultOf<PathBuf> {
    let raw_str = raw_profile.to_str().ok_or(RESTRICTED)?;
    if raw_str.is_empty() || has_control_char(raw_str) || !raw_profile.is_absolute() {
        return Err(RESTRICTED);
    }
    if raw_profile
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(RESTRICTED);
    }

    let profile_meta = fs::symlink_metadata(raw_profile).map_err(|_| RESTRICTED)?;
    if is_symlink_or_reparse(&profile_meta) || !profile_meta.is_dir() {
        return Err(RESTRICTED);
    }

    let canonical_profile = canonical_clean(raw_profile).map_err(|_| RESTRICTED)?;
    if !same_path_platform(&canonical_profile, raw_profile) {
        return Err(RESTRICTED);
    }

    let name = canonical_profile
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or(RESTRICTED)?;
    if name != DESKTOP_PROFILE_DIR && name != DESKTOP_DEV_PROFILE_DIR {
        return Err(RESTRICTED);
    }

    // Check reserved upstream Kettu profile roots and KETTU_USER_DATA.
    let mut reserved = Vec::new();
    if let Some(app_data) = platform_app_data_dir() {
        reserved.push(app_data.join("Kettu"));
        reserved.push(app_data.join("Kettu Dev"));
    }
    if let Some(env_user_data) = std::env::var_os("KETTU_USER_DATA")
        && let Some(s) = env_user_data.to_str()
        && !s.trim().is_empty()
    {
        let p = PathBuf::from(s.trim());
        if p.is_absolute() {
            reserved.push(p);
        } else if let Ok(cwd) = std::env::current_dir() {
            reserved.push(cwd.join(p));
        }
    }
    reserved.extend(extra_reserved.iter().cloned());

    for r in reserved {
        if same_or_inside_platform(&canonical_profile, &r) {
            return Err(RESTRICTED);
        }
        if let Ok(canon_r) = canonical_existing_ancestors(&r) {
            if same_or_inside_platform(&canonical_profile, &canon_r) {
                return Err(RESTRICTED);
            }
        }
    }

    // Confirm gpui-lock.sqlite exists as a regular non-symlink, single-link file inside profile.
    let lock_path = canonical_profile.join(PROFILE_LOCK_FILE);
    let lock_meta = fs::symlink_metadata(&lock_path).map_err(|_| RESTRICTED)?;
    if is_symlink_or_reparse(&lock_meta) || !lock_meta.is_file() {
        return Err(RESTRICTED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lock_meta.nlink() != 1 {
            return Err(RESTRICTED);
        }
    }
    let canonical_lock = canonical_clean(&lock_path).map_err(|_| RESTRICTED)?;
    let lock_parent = canonical_lock.parent().ok_or(RESTRICTED)?;
    if !same_path_platform(lock_parent, &canonical_profile) {
        return Err(RESTRICTED);
    }

    Ok(canonical_profile)
}

fn platform_app_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(dir));
        }
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join("AppData").join("Roaming"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join("Library").join("Application Support"))
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(dir));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join(".config"))
    }
}

fn strip_verbatim(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

fn canonical_clean(path: &Path) -> std::io::Result<PathBuf> {
    Ok(strip_verbatim(&fs::canonicalize(path)?))
}

fn canonical_existing_ancestors(path: &Path) -> std::io::Result<PathBuf> {
    let mut cur = path.to_path_buf();
    let mut tail = Vec::new();
    loop {
        match canonical_clean(&cur) {
            Ok(mut base) => {
                for seg in tail.into_iter().rev() {
                    base.push(seg);
                }
                return Ok(base);
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let Some(name) = cur.file_name().map(OsStr::to_os_string) else {
                    return Err(err);
                };
                let Some(parent) = cur.parent().map(Path::to_path_buf) else {
                    return Err(err);
                };
                if parent == cur {
                    return Err(err);
                }
                tail.push(name);
                cur = parent;
            }
            Err(err) => return Err(err),
        }
    }
}

fn same_path_platform(a: &Path, b: &Path) -> bool {
    path_key(&a.to_string_lossy(), HOST_IS_WINDOWS)
        == path_key(&b.to_string_lossy(), HOST_IS_WINDOWS)
}

fn same_or_inside_platform(candidate: &Path, root: &Path) -> bool {
    let c = path_key(&candidate.to_string_lossy(), HOST_IS_WINDOWS);
    let r = path_key(&root.to_string_lossy(), HOST_IS_WINDOWS);
    if c == r {
        return true;
    }
    let sep = if HOST_IS_WINDOWS { b'\\' } else { b'/' };
    if r.ends_with(sep as char) {
        c.starts_with(&r)
    } else {
        c.len() > r.len() && c.starts_with(&r) && c.as_bytes()[r.len()] == sep
    }
}

fn is_strictly_inside(candidate: &Path, canonical_root: &Path) -> bool {
    let c = path_key(&candidate.to_string_lossy(), HOST_IS_WINDOWS);
    let r = path_key(&canonical_root.to_string_lossy(), HOST_IS_WINDOWS);
    if c == r {
        return false;
    }
    let sep = if HOST_IS_WINDOWS { b'\\' } else { b'/' };
    if r.ends_with(sep as char) {
        c.starts_with(&r)
    } else {
        c.len() > r.len() && c.starts_with(&r) && c.as_bytes()[r.len()] == sep
    }
}

fn is_diagnostics_recording(canonical_profile: &Path, now_ms: u64) -> bool {
    let Ok(Some(bytes)) =
        read_safe_file_bytes(canonical_profile, &["logs", "detailed-until.json"], 64)
    else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return false;
    };
    let Ok(until) = text.trim().parse::<u64>() else {
        return false;
    };
    until > now_ms && until <= now_ms.saturating_add(DAY_MS)
}

// ---------------------------------------------------------------------------
// Safe filesystem walk & deletion primitives
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CleanFailures {
    count: usize,
    error_code: Option<&'static str>,
}

impl CleanFailures {
    fn record(&mut self, code: &'static str) {
        self.count += 1;
        // Prefer specific permission_denied/busy over generic cleanup_failed.
        match (self.error_code, code) {
            (None, c) => self.error_code = Some(c),
            (Some("cleanup_failed"), c) if c != "cleanup_failed" => self.error_code = Some(c),
            _ => {}
        }
    }

    fn merge(&mut self, other: &CleanFailures) {
        self.count += other.count;
        if let Some(code) = other.error_code {
            match (self.error_code, code) {
                (None, c) => self.error_code = Some(c),
                (Some("cleanup_failed"), c) if c != "cleanup_failed" => self.error_code = Some(c),
                _ => {}
            }
        }
    }
}

fn classify_io_error(err: &std::io::Error) -> &'static str {
    if err.kind() == ErrorKind::PermissionDenied {
        return "permission_denied";
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(32 | 33)) {
        return "busy";
    }
    #[cfg(unix)]
    if matches!(err.raw_os_error(), Some(libc::EBUSY)) {
        return "busy";
    }
    let msg = err.to_string().to_ascii_lowercase();
    if msg.contains("permission denied") || msg.contains("operation not permitted") {
        "permission_denied"
    } else if msg.contains("busy") || msg.contains("locked") {
        "busy"
    } else {
        "cleanup_failed"
    }
}

fn resolve_safe_subdir(
    dir: &Path,
    canonical_root: &Path,
    allow_same: bool,
    failures: Option<&mut CleanFailures>,
) -> Option<PathBuf> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return None,
        Err(err) => {
            if let Some(f) = failures {
                f.record(classify_io_error(&err));
            }
            return None;
        }
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return None;
    }
    let real = match canonical_clean(dir) {
        Ok(p) => p,
        Err(err) if err.kind() == ErrorKind::NotFound => return None,
        Err(err) => {
            if let Some(f) = failures {
                f.record(classify_io_error(&err));
            }
            return None;
        }
    };
    let contained = if allow_same {
        same_or_inside_platform(&real, canonical_root)
    } else {
        is_strictly_inside(&real, canonical_root)
    };
    contained.then_some(real)
}

fn measure_safe_dir(dir: &Path, canonical_root: &Path, depth: usize) -> (u64, usize) {
    if depth > MAX_WALK_DEPTH {
        return (0, 0);
    }
    let Some(safe_dir) = resolve_safe_subdir(dir, canonical_root, true, None) else {
        return (0, 0);
    };
    let Ok(entries) = fs::read_dir(&safe_dir) else {
        return (0, 0);
    };
    let mut bytes = 0u64;
    let mut count = 0usize;
    for entry in entries.flatten() {
        let full = entry.path();
        let Ok(meta) = fs::symlink_metadata(&full) else {
            continue;
        };
        if is_symlink_or_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            let (sub_b, sub_c) = measure_safe_dir(&full, canonical_root, depth + 1);
            bytes = bytes.saturating_add(sub_b);
            count = count.saturating_add(sub_c);
        } else if meta.is_file() {
            bytes = bytes.saturating_add(meta.len());
            count = count.saturating_add(1);
        }
    }
    (bytes, count)
}

enum RemoveOutcome {
    Removed,
    Missing,
    Failed(&'static str),
}

fn remove_safe_regular_file(file_path: &Path, canonical_root: &Path) -> RemoveOutcome {
    let meta = match fs::symlink_metadata(file_path) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return RemoveOutcome::Missing,
        Err(err) => return RemoveOutcome::Failed(classify_io_error(&err)),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return RemoveOutcome::Failed("cleanup_failed");
    }
    let Some(parent) = file_path.parent() else {
        return RemoveOutcome::Failed("cleanup_failed");
    };
    let canonical_parent = match canonical_clean(parent) {
        Ok(p) => p,
        Err(err) if err.kind() == ErrorKind::NotFound => return RemoveOutcome::Missing,
        Err(err) => return RemoveOutcome::Failed(classify_io_error(&err)),
    };
    if !same_or_inside_platform(&canonical_parent, canonical_root) {
        return RemoveOutcome::Failed("cleanup_failed");
    }
    let Some(file_name) = file_path.file_name() else {
        return RemoveOutcome::Failed("cleanup_failed");
    };
    let canonical_target = canonical_parent.join(file_name);
    if !is_strictly_inside(&canonical_target, canonical_root) {
        return RemoveOutcome::Failed("cleanup_failed");
    }
    match fs::remove_file(&canonical_target) {
        Ok(()) => RemoveOutcome::Removed,
        Err(err) if err.kind() == ErrorKind::NotFound => RemoveOutcome::Missing,
        Err(err) => RemoveOutcome::Failed(classify_io_error(&err)),
    }
}

fn clean_safe_dir(
    dir: &Path,
    canonical_root: &Path,
    remove_self: bool,
    depth: usize,
) -> (usize, bool, CleanFailures) {
    let mut failures = CleanFailures::default();
    if depth > MAX_WALK_DEPTH {
        failures.record("cleanup_failed");
        return (0, true, failures);
    }
    let Some(safe_dir) =
        resolve_safe_subdir(dir, canonical_root, !remove_self, Some(&mut failures))
    else {
        return (0, failures.count > 0, failures);
    };
    let entries = match fs::read_dir(&safe_dir) {
        Ok(e) => e,
        Err(err) if err.kind() == ErrorKind::NotFound => return (0, false, failures),
        Err(err) => {
            failures.record(classify_io_error(&err));
            return (0, true, failures);
        }
    };
    let mut removed = 0usize;
    let mut skipped = false;
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                skipped = true;
                failures.record(classify_io_error(&err));
                continue;
            }
        };
        let full = entry.path();
        let meta = match fs::symlink_metadata(&full) {
            Ok(m) => m,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => {
                skipped = true;
                failures.record(classify_io_error(&err));
                continue;
            }
        };
        if is_symlink_or_reparse(&meta) {
            skipped = true;
            failures.record("cleanup_failed");
            continue;
        }
        if meta.is_dir() {
            let (sub_rem, sub_skip, sub_fail) =
                clean_safe_dir(&full, canonical_root, true, depth + 1);
            removed += sub_rem;
            if sub_skip {
                skipped = true;
            }
            failures.merge(&sub_fail);
        } else if meta.is_file() {
            match remove_safe_regular_file(&full, canonical_root) {
                RemoveOutcome::Removed => removed += 1,
                RemoveOutcome::Missing => {}
                RemoveOutcome::Failed(code) => {
                    skipped = true;
                    failures.record(code);
                }
            }
        } else {
            skipped = true;
            failures.record("cleanup_failed");
        }
    }
    if remove_self && !skipped && is_strictly_inside(&safe_dir, canonical_root) {
        if let Err(err) = fs::remove_dir(&safe_dir)
            && err.kind() != ErrorKind::NotFound
        {
            skipped = true;
            failures.record(classify_io_error(&err));
        }
    }
    (removed, skipped, failures)
}

// ---------------------------------------------------------------------------
// Per-category scan & clean implementations
// ---------------------------------------------------------------------------

fn is_owned_rotated_log_name(name: &str) -> bool {
    let rest = name.strip_prefix("verbose-").unwrap_or(name);
    let Some(rest) = rest.strip_prefix("gpui-") else {
        return false;
    };
    let Some(date) = rest.strip_suffix(".1.log") else {
        return false;
    };
    let b = date.as_bytes();
    b.len() == 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn list_rotated_logs(
    canonical_profile: &Path,
    mut failures: Option<&mut CleanFailures>,
) -> (Option<PathBuf>, Vec<(PathBuf, u64)>) {
    let logs_dir = canonical_profile.join("logs");
    let Some(safe_logs) =
        resolve_safe_subdir(&logs_dir, canonical_profile, false, failures.as_deref_mut())
    else {
        return (None, Vec::new());
    };
    let entries = match fs::read_dir(&safe_logs) {
        Ok(e) => e,
        Err(err) => {
            if err.kind() != ErrorKind::NotFound
                && let Some(f) = failures
            {
                f.record(classify_io_error(&err));
            }
            return (Some(safe_logs), Vec::new());
        }
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !is_owned_rotated_log_name(name_str) {
            continue;
        }
        let full = entry.path();
        let meta = match fs::symlink_metadata(&full) {
            Ok(m) => m,
            Err(err) => {
                if err.kind() != ErrorKind::NotFound
                    && let Some(f) = failures.as_deref_mut()
                {
                    f.record(classify_io_error(&err));
                }
                continue;
            }
        };
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                continue;
            }
        }
        files.push((full, meta.len()));
    }
    (Some(safe_logs), files)
}

fn resolve_cache_targets(
    canonical_profile: &Path,
    mut failures: Option<&mut CleanFailures>,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut dirs = Vec::new();
    for &name in CHROMIUM_CACHE_DIRS {
        if let Some(d) = resolve_safe_subdir(
            &canonical_profile.join(name),
            canonical_profile,
            false,
            failures.as_deref_mut(),
        ) {
            dirs.push(d);
        }
    }
    if let Some(partitions_dir) = resolve_safe_subdir(
        &canonical_profile.join("Partitions"),
        canonical_profile,
        false,
        failures.as_deref_mut(),
    ) {
        if let Ok(entries) = fs::read_dir(&partitions_dir) {
            for entry in entries.flatten() {
                if let Some(safe_part) = resolve_safe_subdir(
                    &entry.path(),
                    canonical_profile,
                    false,
                    failures.as_deref_mut(),
                ) {
                    for &name in CHROMIUM_CACHE_DIRS {
                        if let Some(d) = resolve_safe_subdir(
                            &safe_part.join(name),
                            canonical_profile,
                            false,
                            failures.as_deref_mut(),
                        ) {
                            dirs.push(d);
                        }
                    }
                }
            }
        }
    }
    if let Some(highlights) = resolve_safe_subdir(
        &canonical_profile.join(RELEASE_HIGHLIGHT_CACHE_DIR),
        canonical_profile,
        false,
        failures.as_deref_mut(),
    ) {
        dirs.push(highlights);
    }

    let mut files = Vec::new();
    let release_notes = canonical_profile.join(RELEASE_NOTES_CACHE_FILE);
    match fs::symlink_metadata(&release_notes) {
        Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_file() => {
            files.push(release_notes);
        }
        Err(err) if err.kind() != ErrorKind::NotFound => {
            if let Some(f) = failures {
                f.record(classify_io_error(&err));
            }
        }
        _ => {}
    }
    (dirs, files)
}

fn scan_caches(canonical_profile: &Path) -> (u64, usize) {
    let (dirs, files) = resolve_cache_targets(canonical_profile, None);
    let mut bytes = 0u64;
    let mut count = 0usize;
    for dir in &dirs {
        let (b, c) = measure_safe_dir(dir, canonical_profile, 0);
        bytes = bytes.saturating_add(b);
        count = count.saturating_add(c);
    }
    for file in &files {
        if let Ok(meta) = fs::symlink_metadata(file)
            && !is_symlink_or_reparse(&meta)
            && meta.is_file()
        {
            bytes = bytes.saturating_add(meta.len());
            count = count.saturating_add(1);
        }
    }
    (bytes, count)
}

fn parse_search_index_format(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("search-")?;
    let digits = rest
        .strip_suffix(".db")
        .or_else(|| rest.strip_suffix(".db-wal"))
        .or_else(|| rest.strip_suffix(".db-shm"))?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ver: u32 = digits.parse().ok()?;
    (ver <= SEARCH_INDEX_FORMAT).then_some(ver)
}

fn list_search_index_files(
    canonical_profile: &Path,
    mut failures: Option<&mut CleanFailures>,
) -> (Vec<(PathBuf, u64)>, Vec<(PathBuf, u64)>) {
    let Some(state_dir) = resolve_safe_subdir(
        &canonical_profile.join("state"),
        canonical_profile,
        false,
        failures.as_deref_mut(),
    ) else {
        return (Vec::new(), Vec::new());
    };
    let Ok(entries) = fs::read_dir(&state_dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut active = Vec::new();
    let mut obsolete = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(ver) = parse_search_index_format(name_str) else {
            continue;
        };
        let full = entry.path();
        let meta = match fs::symlink_metadata(&full) {
            Ok(m) => m,
            Err(err) => {
                if err.kind() != ErrorKind::NotFound
                    && let Some(f) = failures.as_deref_mut()
                {
                    f.record(classify_io_error(&err));
                }
                continue;
            }
        };
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            continue;
        }
        if ver == SEARCH_INDEX_FORMAT {
            active.push((full, meta.len()));
        } else {
            obsolete.push((full, meta.len()));
        }
    }
    (active, obsolete)
}

fn scan_threads(canonical_profile: &Path) -> (u64, usize) {
    let Some(state_dir) = resolve_safe_subdir(
        &canonical_profile.join("state"),
        canonical_profile,
        false,
        None,
    ) else {
        return (0, 0);
    };
    let mut bytes = 0u64;
    let mut count = 0usize;
    for &name in THREADS_DB_FILES {
        let p = state_dir.join(name);
        if let Ok(meta) = fs::symlink_metadata(&p)
            && !is_symlink_or_reparse(&meta)
            && meta.is_file()
        {
            bytes = bytes.saturating_add(meta.len());
            count = count.saturating_add(1);
        }
    }
    if let Some(blobs_dir) =
        resolve_safe_subdir(&state_dir.join("blobs"), canonical_profile, false, None)
    {
        let (b, c) = measure_safe_dir(&blobs_dir, canonical_profile, 0);
        bytes = bytes.saturating_add(b);
        count = count.saturating_add(c);
    }
    (bytes, count)
}

fn scan_profile(canonical_profile: &Path, now_ms: u64) -> ResultOf<WireScan> {
    let recording = is_diagnostics_recording(canonical_profile, now_ms);

    let (_, rotated_files) = list_rotated_logs(canonical_profile, None);
    let rotated_bytes: u64 = rotated_files.iter().map(|(_, s)| *s).sum();
    let rotated_count = rotated_files.len();

    let (cache_bytes, cache_count) = scan_caches(canonical_profile);

    let (active_idx, obsolete_idx) = list_search_index_files(canonical_profile, None);
    let search_bytes: u64 = active_idx
        .iter()
        .chain(obsolete_idx.iter())
        .map(|(_, s)| *s)
        .sum();
    let search_count = active_idx.len() + obsolete_idx.len();
    let obsolete_count = obsolete_idx.len();

    let (threads_bytes, threads_count) = scan_threads(canonical_profile);

    let mut categories = Vec::with_capacity(DISPLAY_ORDER.len());
    let mut cleanable_bytes = 0u64;
    let mut protected_bytes = 0u64;
    let mut unavailable_bytes = 0u64;

    for &id in DISPLAY_ORDER {
        let (bytes, file_count, obs) = match id {
            "rotatedLogs" => (rotated_bytes, rotated_count, 0),
            "caches" => (cache_bytes, cache_count, 0),
            "staleUpdates" => (0, 0, 0),
            "searchIndex" => (search_bytes, search_count, obsolete_count),
            "threads" => (threads_bytes, threads_count, 0),
            _ => unreachable!(),
        };
        let is_protected = id == "threads";
        let is_cleanable = is_category_enabled(id, recording);
        let rebuilds = id == "searchIndex";
        let disabled_reason = if is_cleanable {
            None
        } else {
            disabled_reason_for(id, recording)
        };

        if is_protected {
            protected_bytes = protected_bytes.saturating_add(bytes);
        } else if is_cleanable {
            cleanable_bytes = cleanable_bytes.saturating_add(bytes);
        } else {
            unavailable_bytes = unavailable_bytes.saturating_add(bytes);
        }

        categories.push(WireCategory {
            id,
            bytes,
            file_count,
            protected: is_protected,
            cleanable: is_cleanable,
            rebuilds,
            obsolete_file_count: obs,
            disabled_reason,
        });
    }

    Ok(WireScan {
        scanned_at: now_ms,
        total_bytes: cleanable_bytes
            .saturating_add(protected_bytes)
            .saturating_add(unavailable_bytes),
        cleanable_bytes,
        protected_bytes,
        unavailable_bytes,
        categories,
    })
}

fn execute_clean(
    canonical_profile: &Path,
    requested: &[&'static str],
    now_ms: u64,
) -> ResultOf<(Value, WireScan, bool)> {
    let mut items = Vec::with_capacity(requested.len());
    let mut total_freed = 0u64;
    let mut total_removed = 0usize;
    let mut partial_failure = false;
    let mut rebuilt_search = false;

    for &id in requested {
        let (before_bytes, after_bytes, removed_files, failures) = match id {
            "rotatedLogs" => clean_rotated_logs(canonical_profile),
            "caches" => clean_caches(canonical_profile),
            "searchIndex" => {
                rebuilt_search = true;
                clean_search_index(canonical_profile)
            }
            _ => return Err(RESTRICTED),
        };
        let freed_bytes = before_bytes.saturating_sub(after_bytes);
        let ok = failures.count == 0;
        let partial = ok && id != "searchIndex" && before_bytes > 0 && after_bytes > 0;
        let error_code = if ok {
            None
        } else {
            Some(failures.error_code.unwrap_or("cleanup_failed"))
        };
        if !ok || partial {
            partial_failure = true;
        }
        total_freed = total_freed.saturating_add(freed_bytes);
        total_removed = total_removed.saturating_add(removed_files);
        items.push((
            id,
            before_bytes,
            after_bytes,
            freed_bytes,
            removed_files,
            ok,
            partial,
            error_code,
        ));
    }

    let after_scan = scan_profile(canonical_profile, now_ms).map_err(|_| "cleanup_failed")?;
    let mut wire_items = Vec::with_capacity(items.len());
    for (id, before_bytes, after_bytes, freed_bytes, removed_files, ok, mut partial, error_code) in
        items
    {
        if id == "searchIndex"
            && ok
            && after_scan
                .category("searchIndex")
                .is_some_and(|c| c.obsolete_file_count > 0)
        {
            partial = true;
            partial_failure = true;
        }
        wire_items.push(json!({
            "id": id,
            "beforeBytes": before_bytes,
            "afterBytes": after_bytes,
            "freedBytes": freed_bytes,
            "removedFiles": removed_files,
            "ok": ok,
            "partial": partial,
            "errorCode": error_code,
        }));
    }

    let result = json!({
        "cleanedAt": now_ms,
        "freedBytes": total_freed,
        "removedFiles": total_removed,
        "partialFailure": partial_failure,
        "items": wire_items,
    });
    Ok((result, after_scan, rebuilt_search))
}

fn clean_rotated_logs(canonical_profile: &Path) -> (u64, u64, usize, CleanFailures) {
    let mut failures = CleanFailures::default();
    let (safe_logs, files) = list_rotated_logs(canonical_profile, Some(&mut failures));
    let before_bytes: u64 = files.iter().map(|(_, s)| *s).sum();
    let mut removed = 0usize;
    if let Some(root) = safe_logs {
        for (path, _) in files {
            match remove_safe_regular_file(&path, &root) {
                RemoveOutcome::Removed => removed += 1,
                RemoveOutcome::Missing => {}
                RemoveOutcome::Failed(code) => failures.record(code),
            }
        }
    }
    let (_, after_files) = list_rotated_logs(canonical_profile, None);
    let after_bytes: u64 = after_files.iter().map(|(_, s)| *s).sum();
    (before_bytes, after_bytes, removed, failures)
}

fn clean_caches(canonical_profile: &Path) -> (u64, u64, usize, CleanFailures) {
    let (before_bytes, _) = scan_caches(canonical_profile);
    let mut failures = CleanFailures::default();
    let (dirs, files) = resolve_cache_targets(canonical_profile, Some(&mut failures));
    let mut removed = 0usize;
    for dir in dirs {
        // Keep the top-level Chromium cache folder shell intact so active sessions stay healthy.
        let (dir_rem, _, dir_fail) = clean_safe_dir(&dir, canonical_profile, false, 0);
        removed += dir_rem;
        failures.merge(&dir_fail);
    }
    for file in files {
        match remove_safe_regular_file(&file, canonical_profile) {
            RemoveOutcome::Removed => removed += 1,
            RemoveOutcome::Missing => {}
            RemoveOutcome::Failed(code) => failures.record(code),
        }
    }
    let (after_bytes, _) = scan_caches(canonical_profile);
    (before_bytes, after_bytes, removed, failures)
}

fn clean_search_index(canonical_profile: &Path) -> (u64, u64, usize, CleanFailures) {
    let mut failures = CleanFailures::default();
    let (active, obsolete) = list_search_index_files(canonical_profile, Some(&mut failures));
    let before_bytes: u64 = active.iter().chain(obsolete.iter()).map(|(_, s)| *s).sum();
    let mut removed = 0usize;

    if !active.is_empty() || !obsolete.is_empty() {
        match crate::desktop::search::rebuild_owned_profile(canonical_profile, None) {
            Ok(_) => removed = obsolete.len(),
            Err(_) => failures.record("cleanup_failed"),
        }
    }

    let (after_active, after_obsolete) = list_search_index_files(canonical_profile, None);
    let after_bytes: u64 = after_active
        .iter()
        .chain(after_obsolete.iter())
        .map(|(_, s)| *s)
        .sum();
    (before_bytes, after_bytes, removed, failures)
}

struct StatProject {
    path: String,
    folders: Vec<String>,
}

struct StatSession {
    id: String,
    origin: String,
    project_path: String,
    project_owner: Option<String>,
    parent_id: Option<String>,
    scratch: bool,
    created_at: u64,
    archived_at: Option<u64>,
    has_side: bool,
    prepared: bool,
    bot_id: Option<String>,
    has_non_empty_bot_main: bool,
}

fn compute_archived_stats(profile: &Path) -> ResultOf<Value> {
    let projects = load_stat_projects(profile)?;
    let sessions = load_stat_sessions(profile)?;
    let scratch_roots = load_scratch_roots(profile)?;

    let by_id: HashMap<&str, &StatSession> = sessions.iter().map(|s| (s.id.as_str(), s)).collect();

    let is_archived = |s: &StatSession| -> bool {
        let mut cur = Some(s);
        let mut seen = HashSet::new();
        while let Some(node) = cur {
            if !seen.insert(node.id.as_str()) {
                return false;
            }
            if node.archived_at.is_some() {
                return true;
            }
            cur = node
                .parent_id
                .as_deref()
                .and_then(|pid| by_id.get(pid).copied());
        }
        false
    };

    let is_listed = |s: &StatSession| -> bool {
        !s.has_side
            && matches!(
                s.origin.as_str(),
                "user" | "subagent" | "bot_main" | "bot_work"
            )
    };

    let is_archived_list_origin = |s: &StatSession| -> bool {
        if s.origin == "subagent" || !is_listed(s) {
            return false;
        }
        if s.origin == "bot_main" {
            return s.has_non_empty_bot_main;
        }
        true
    };

    let is_scratch = |s: &StatSession| -> bool {
        if s.scratch {
            return true;
        }
        let k = path_key(&s.project_path, HOST_IS_WINDOWS);
        scratch_roots.iter().any(|root| {
            k == *root || {
                let sep = if HOST_IS_WINDOWS { b'\\' } else { b'/' };
                k.len() > root.len()
                    && k.starts_with(root.as_str())
                    && k.as_bytes()[root.len()] == sep
            }
        })
    };

    let owning_project = |s: &StatSession| -> Option<&StatProject> {
        let folder_key = path_key(&s.project_path, HOST_IS_WINDOWS);
        let starter = s.project_owner.as_deref().and_then(|owner| {
            let okey = path_key(owner, HOST_IS_WINDOWS);
            projects
                .iter()
                .find(|p| path_key(&p.path, HOST_IS_WINDOWS) == okey)
        });
        if let Some(proj) = starter
            && (path_key(&proj.path, HOST_IS_WINDOWS) == folder_key
                || proj
                    .folders
                    .iter()
                    .any(|f| path_key(f, HOST_IS_WINDOWS) == folder_key))
        {
            return Some(proj);
        }
        projects
            .iter()
            .find(|p| path_key(&p.path, HOST_IS_WINDOWS) == folder_key)
            .or_else(|| {
                projects.iter().find(|p| {
                    p.folders
                        .iter()
                        .any(|f| path_key(f, HOST_IS_WINDOWS) == folder_key)
                })
            })
            .or(starter)
    };

    let mut total = 0usize;
    let mut top_level = 0usize;
    let mut last_user_started_at: Option<u64> = None;
    let mut by_project: HashMap<String, usize> = HashMap::new();
    let mut by_project_top: HashMap<String, usize> = HashMap::new();
    let mut bot_main_chats = 0usize;
    let mut bot_work_sessions = 0usize;

    for record in &sessions {
        if record.prepared || !is_listed(record) || !is_archived(record) {
            continue;
        }
        total += 1;
        if record.origin == "user" {
            last_user_started_at = Some(match last_user_started_at {
                Some(prev) => prev.max(record.created_at),
                None => record.created_at,
            });
        }
        let parent = record
            .parent_id
            .as_deref()
            .and_then(|pid| by_id.get(pid).copied());
        if is_archived_list_origin(record)
            && record.archived_at.is_some()
            && !parent.is_some_and(is_archived)
        {
            top_level += 1;
        }
        if !is_scratch(record) && record.origin != "subagent" {
            if let Some(owner) = owning_project(record) {
                *by_project.entry(owner.path.clone()).or_insert(0) += 1;
                if record.origin != "bot_main" {
                    let parent_owner = parent.filter(|p| !is_scratch(p)).and_then(owning_project);
                    if parent_owner.map(|p| p.path.as_str()) != Some(owner.path.as_str()) {
                        *by_project_top.entry(owner.path.clone()).or_insert(0) += 1;
                    }
                }
            }
        }
        if record.bot_id.is_some() {
            if record.origin == "bot_main" && record.has_non_empty_bot_main {
                bot_main_chats += 1;
            } else if record.origin == "bot_work" {
                bot_work_sessions += 1;
            }
        }
    }

    let mut wire_projects: Vec<(String, usize, usize)> = by_project
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(path, count)| {
            let top = by_project_top.get(&path).copied().unwrap_or(0);
            (safe_folder_hint(Some(&path), "project"), count, top)
        })
        .collect();
    wire_projects.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let project_count = wire_projects.len();
    let projects_json: Vec<Value> = wire_projects
        .into_iter()
        .take(MAX_STORAGE_PROJECTS)
        .map(|(label, count, top)| {
            json!({
                "label": label,
                "total": count,
                "topLevel": top,
            })
        })
        .collect();

    Ok(json!({
        "total": total,
        "topLevel": top_level,
        "lastUserStartedAt": last_user_started_at,
        "projectCount": project_count,
        "projects": projects_json,
        "botMainChats": bot_main_chats,
        "botWorkSessions": bot_work_sessions,
    }))
}

fn load_scratch_roots(profile: &Path) -> ResultOf<Vec<String>> {
    let mut roots = vec![path_key(
        &profile.join("scratch").to_string_lossy(),
        HOST_IS_WINDOWS,
    )];
    if let Some((_, raw)) = read_safe_json(profile, &["settings.json"], MAX_JSON_BYTES)?
        && let Some(custom) = raw
            .pointer("/general/scratchRoot")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        roots.push(path_key(custom, HOST_IS_WINDOWS));
    }
    Ok(roots)
}

fn load_stat_projects(profile: &Path) -> ResultOf<Vec<StatProject>> {
    let Some((_, raw)) = read_safe_json(profile, &["state", "projects.json"], MAX_JSON_BYTES)?
    else {
        return Ok(Vec::new());
    };
    let obj = raw.as_object().ok_or(FAILED)?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(1) {
        return Err(FAILED);
    }
    let arr = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(FAILED)?;
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(pobj) = entry.as_object() else {
            continue;
        };
        let Some(path) = pobj.get("path").and_then(Value::as_str) else {
            continue;
        };
        let folders = pobj
            .get("folders")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        out.push(StatProject {
            path: path.to_owned(),
            folders,
        });
    }
    Ok(out)
}

fn load_stat_sessions(profile: &Path) -> ResultOf<Vec<StatSession>> {
    let Some((_, raw)) = read_safe_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Ok(Vec::new());
    };
    let obj = raw.as_object().ok_or(FAILED)?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(1) {
        return Err(FAILED);
    }
    let arr = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(FAILED)?;
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        let origin = rec
            .get("origin")
            .and_then(Value::as_str)
            .unwrap_or("user")
            .to_owned();
        let project_path = rec
            .get("projectPath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let project_owner = rec
            .get("projectOwner")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let parent_id = rec
            .get("parentId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let scratch = rec.get("scratch").and_then(Value::as_bool).unwrap_or(false);
        let created_at = rec
            .get("createdAt")
            .and_then(json_safe_nonneg_u64)
            .unwrap_or(0);
        let archived_at = rec.get("archivedAt").and_then(json_safe_nonneg_u64);
        let has_side = rec.get("side").is_some_and(|v| !v.is_null());
        let prepared = rec
            .get("prepared")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let bot_id = rec
            .get("bot")
            .and_then(Value::as_object)
            .and_then(|b| b.get("botId"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let custom_title = rec.get("customTitle").and_then(Value::as_str);
        let title_source = rec.get("titleSource").and_then(Value::as_str);
        let has_non_empty_bot_main = origin == "bot_main"
            && (rec.get("hasMessages").and_then(Value::as_bool) == Some(true)
                || rec.get("lastTurn").is_some_and(|v| !v.is_null())
                || rec.get("cache").is_some_and(|v| !v.is_null())
                || rec
                    .get("queue")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                || rec
                    .get("pendingInterSession")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                || custom_title.is_some()
                || title_source == Some("agent"));
        out.push(StatSession {
            id: id.to_owned(),
            origin,
            project_path,
            project_owner,
            parent_id,
            scratch,
            created_at,
            archived_at,
            has_side,
            prepared,
            bot_id,
            has_non_empty_bot_main,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_profile(root: &Path, name: &str, with_lock: bool) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        if with_lock {
            fs::write(dir.join(PROFILE_LOCK_FILE), b"").unwrap();
        }
        dir
    }

    #[test]
    fn controlled_profile_rejects_missing_lock_and_wrong_basename() {
        let tmp = tempfile::tempdir().unwrap();
        let no_lock = make_profile(tmp.path(), "Oinas", false);
        assert_eq!(resolve_controlled_profile(&no_lock, &[]), Err(RESTRICTED));

        let wrong_name = make_profile(tmp.path(), "Kettu", true);
        assert_eq!(
            resolve_controlled_profile(&wrong_name, &[]),
            Err(RESTRICTED)
        );

        let valid = make_profile(tmp.path(), "Oinas Dev", true);
        assert!(resolve_controlled_profile(&valid, &[]).is_ok());
    }

    #[test]
    fn scan_and_clean_preserves_protected_threads_and_enforces_toctou() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = make_profile(tmp.path(), "Oinas", true);
        fs::create_dir_all(profile.join("Cache").join("Cache_Data")).unwrap();
        fs::write(
            profile.join("Cache").join("Cache_Data").join("f1"),
            "a".repeat(300),
        )
        .unwrap();
        fs::write(profile.join(RELEASE_NOTES_CACHE_FILE), "{\"v\":1}").unwrap();
        fs::create_dir_all(profile.join("state")).unwrap();
        let db_path = profile.join("state").join("threads.db");
        rusqlite::Connection::open(&db_path)
            .unwrap()
            .execute_batch(include_str!("../threads.sql"))
            .unwrap();
        let original = fs::read(&db_path).unwrap();
        fs::write(profile.join("state").join("search-2.db"), "O".repeat(200)).unwrap();
        fs::create_dir_all(profile.join("logs")).unwrap();
        fs::write(
            profile.join("logs").join("gpui-2027-01-01.1.log"),
            "L".repeat(120),
        )
        .unwrap();
        fs::write(profile.join("logs").join("gpui-2027-01-01.log"), "ACTIVE").unwrap();

        let mut state = StorageState::default();
        let (scan, _) = state
            .handle(
                &profile,
                &json!({"action": "storageScan"}),
                1_700_000_000_000,
            )
            .unwrap();
        assert_eq!(scan["action"], "storageScan");
        assert_eq!(scan["revision"], 1);
        let cats = scan["scan"]["categories"].as_array().unwrap();
        let caches = cats.iter().find(|c| c["id"] == "caches").unwrap();
        assert_eq!(caches["bytes"], 307);
        assert_eq!(caches["fileCount"], 2);
        assert_eq!(caches["cleanable"], true);
        let threads = cats.iter().find(|c| c["id"] == "threads").unwrap();
        assert_eq!(threads["bytes"], original.len());
        assert_eq!(threads["protected"], true);
        assert_eq!(threads["cleanable"], false);

        // Cleaning protected/disabled categories is denied.
        assert_eq!(
            state.handle(
                &profile,
                &json!({
                    "action": "storageClean",
                    "categories": ["staleUpdates"],
                    "confirmed": true,
                    "expectedRevision": 1,
                    "expectedBytes": 0,
                    "expectedFileCount": 0
                }),
                1_700_000_000_100
            ),
            Err(RESTRICTED)
        );

        // Clean caches + rotatedLogs + searchIndex with matching expectations.
        let (cleaned, rebuilt) = state
            .handle(
                &profile,
                &json!({
                    "action": "storageClean",
                    "categories": ["caches", "rotatedLogs", "searchIndex"],
                    "confirmed": true,
                    "expectedRevision": 1,
                    "expectedBytes": 307 + 120 + 200,
                    "expectedFileCount": 2 + 1 + 1
                }),
                1_700_000_000_200,
            )
            .unwrap();
        assert!(rebuilt);
        assert_eq!(cleaned["action"], "storageClean");
        assert_eq!(cleaned["revision"], 2);
        // Active log and threads.db MUST remain intact.
        assert_eq!(
            fs::read(profile.join("logs").join("gpui-2027-01-01.log")).unwrap(),
            b"ACTIVE"
        );
        assert_eq!(fs::read(&db_path).unwrap(), original);
        // Rotated log, cache files, and obsolete search-2.db are gone; Cache shell preserved.
        assert!(!profile.join("logs").join("gpui-2027-01-01.1.log").exists());
        assert!(!profile.join(RELEASE_NOTES_CACHE_FILE).exists());
        assert!(profile.join("Cache").is_dir());
        assert!(!profile.join("state").join("search-2.db").exists());
        assert!(profile.join("state").join("search-5.db").is_file());
    }

    #[test]
    fn index_cleanup_preserves_existing_index_when_threads_are_unreadable() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = make_profile(tmp.path(), "Oinas", true);
        let state = profile.join("state");
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("threads.db"), b"invalid").unwrap();
        fs::write(state.join("search-2.db"), b"existing").unwrap();
        let (_, _, removed, failures) = clean_search_index(&profile);
        assert_eq!(removed, 0);
        assert_eq!(failures.error_code, Some("cleanup_failed"));
        assert_eq!(fs::read(state.join("threads.db")).unwrap(), b"invalid");
        assert_eq!(fs::read(state.join("search-2.db")).unwrap(), b"existing");
        assert!(!state.join("search-5.db").exists());
    }

    #[test]
    fn storage_stats_aggregates_archived_projects_and_bots_without_leaking_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let state_dir = tmp.path().join("state");
        fs::create_dir_all(&state_dir).unwrap();
        let alpha = if HOST_IS_WINDOWS {
            r"C:\Users\secret-user\work\alpha"
        } else {
            "/Users/secret-user/work/alpha"
        };
        fs::write(
            state_dir.join("projects.json"),
            json!({"version":1,"projects":[{"path":alpha,"name":"Alpha"}]}).to_string(),
        )
        .unwrap();
        fs::write(
            state_dir.join("sessions.json"),
            json!({
                "version": 1,
                "sessions": [
                    {
                        "id": "s1",
                        "origin": "user",
                        "projectPath": alpha,
                        "createdAt": 1000,
                        "archivedAt": 2000
                    },
                    {
                        "id": "s2",
                        "origin": "bot_main",
                        "projectPath": alpha,
                        "createdAt": 1100,
                        "archivedAt": 2100,
                        "hasMessages": true,
                        "bot": { "botId": "secret-bot-id-99" }
                    },
                    {
                        "id": "s3",
                        "origin": "bot_work",
                        "projectPath": alpha,
                        "createdAt": 1200,
                        "archivedAt": 2200,
                        "bot": { "botId": "secret-bot-id-99" }
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let mut state = StorageState::default();
        let (reply, _) = state
            .handle(tmp.path(), &json!({"action": "storageStats"}), 3000)
            .unwrap();
        assert_eq!(reply["action"], "storageStats");
        assert_eq!(reply["stats"]["total"], 3);
        assert_eq!(reply["stats"]["topLevel"], 3);
        assert_eq!(reply["stats"]["lastUserStartedAt"], 1000);
        assert_eq!(reply["stats"]["botMainChats"], 1);
        assert_eq!(reply["stats"]["botWorkSessions"], 1);
        assert_eq!(reply["stats"]["projectCount"], 1);
        assert_eq!(reply["stats"]["projects"][0]["label"], "work/alpha");
        assert!(!reply.to_string().contains("secret-user"));
        assert!(!reply.to_string().contains("secret-bot-id-99"));
    }
}
