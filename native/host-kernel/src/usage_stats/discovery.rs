//! Native log directory and file discovery for Claude Code, Codex, Pi, Grok,
//! and Antigravity, executed asynchronously on Tokio's blocking pool.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;

use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use serde_json::Value;

use crate::host_paths::{
    dirname_for_platform, join_path, open_nonblocking_readonly, resolve_path, strip_windows_prefix,
};
use crate::process_status::os_error_code;
use crate::usage_records::common::{
    NativeUsageRow, UsageError, file_mtime_ns, io_code_description,
};
use crate::usage_stats::pricing::{KeepsNewerFields, is_agy_placeholder_model, keeps_newer_core};

pub(crate) const AGY_APP_DATA_DIRS: &[&str] = &[
    "antigravity-cli",
    "antigravity",
    "antigravity-ide",
    "antigravity-idea",
];

const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const SQLITE_HEADER_BYTES: usize = 100;
const SQLITE_MIN_BYTES: u64 = 4096;
const SQLITE_WAL_HEADER_BYTES: u64 = 32;

const CODEX_SESSION_LEVELS: usize = 3;
const PI_MAX_DEPTH: usize = 3;

fn is_missing_io(err: &std::io::Error) -> bool {
    matches!(os_error_code(err), "ENOENT" | "ENOTDIR")
}

fn canonical_dedupe_key(path: &str, is_windows: bool) -> String {
    let raw = match fs::canonicalize(path) {
        Ok(real) => {
            let s = real.to_string_lossy().into_owned();
            if is_windows {
                strip_windows_prefix(&s)
            } else {
                s
            }
        }
        Err(_) => resolve_path("", path, is_windows),
    };
    if is_windows { raw.to_lowercase() } else { raw }
}

fn path_basename(path: &str, is_windows: bool) -> &str {
    let trimmed = if is_windows {
        path.trim_end_matches(['\\', '/'])
    } else {
        path.trim_end_matches('/')
    };
    let pos = if is_windows {
        trimmed.rfind(['\\', '/'])
    } else {
        trimmed.rfind('/')
    };
    match pos {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

pub(crate) fn is_uuid_36(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub(crate) fn is_safe_agy_session_id(value: &str) -> bool {
    let b = value.as_bytes();
    if b.is_empty() || b.len() > 128 || value == "." || value == ".." {
        return false;
    }
    if !b[0].is_ascii_alphanumeric() {
        return false;
    }
    b[1..]
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || matches!(*c, b'.' | b'_' | b'-'))
}

pub(crate) fn is_safe_agy_app_data_dir(value: &str) -> bool {
    let b = value.as_bytes();
    if b.is_empty() || b.len() > 64 || value == "." || value == ".." {
        return false;
    }
    if !b[0].is_ascii_alphanumeric() {
        return false;
    }
    b[1..]
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || matches!(*c, b'.' | b'_' | b'-'))
}

#[cfg(unix)]
fn file_ino(meta: &fs::Metadata, _path: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.ino()
}

#[cfg(windows)]
fn file_ino(_meta: &fs::Metadata, path: &Path) -> u64 {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let Ok(file) = open_nonblocking_readonly(path) else {
        return 0;
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return 0;
    }
    (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow)
}

#[cfg(not(any(unix, windows)))]
fn file_ino(_meta: &fs::Metadata, _path: &Path) -> u64 {
    0
}

/// Lock-free readiness check matching `src/agent-host/acp/agy-sqlite.ts::isSqliteReadyForRead`.
pub(crate) fn is_sqlite_ready_for_read_sync(db_path: &Path) -> bool {
    let Ok(info) = fs::metadata(db_path) else {
        return false;
    };
    if !info.is_file() || info.len() < SQLITE_MIN_BYTES {
        return false;
    }
    let journal_path = format!("{}-journal", db_path.to_string_lossy());
    if let Ok(journal) = fs::metadata(&journal_path)
        && journal.len() > 0
    {
        return false;
    }
    let Ok(mut file) = open_nonblocking_readonly(db_path) else {
        return false;
    };
    let mut header = [0u8; SQLITE_HEADER_BYTES];
    let mut total = 0usize;
    while total < SQLITE_HEADER_BYTES {
        match file.read(&mut header[total..]) {
            Ok(0) => return false,
            Ok(n) => total += n,
            Err(_) => return false,
        }
    }
    if &header[..16] != SQLITE_MAGIC {
        return false;
    }
    let write_version = header[18];
    let read_version = header[19];
    let page_count = u32::from_be_bytes([header[28], header[29], header[30], header[31]]);
    let schema_cookie = u32::from_be_bytes([header[40], header[41], header[42], header[43]]);
    if page_count >= 2 && schema_cookie > 0 {
        return true;
    }
    if write_version == 2 && read_version == 2 {
        let wal_path = format!("{}-wal", db_path.to_string_lossy());
        if let Ok(wal) = fs::metadata(&wal_path) {
            return wal.len() > SQLITE_WAL_HEADER_BYTES;
        }
    }
    false
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SqliteWalStatNative {
    pub(crate) size: u64,
    pub(crate) mtime_ns: i128,
    pub(crate) bytes: u64,
}

impl SqliteWalStatNative {
    pub(crate) fn signature(&self) -> String {
        format!("{}:{}", self.size, self.mtime_ns)
    }
}

/// Composite DB + non-empty WAL stat matching `src/agent-host/acp/agy-sqlite.ts::statSqliteWithWal`.
pub(crate) fn stat_sqlite_with_wal_sync(
    db_path: &Path,
) -> std::io::Result<Option<SqliteWalStatNative>> {
    let db_meta = match fs::metadata(db_path) {
        Ok(m) => m,
        Err(err) if is_missing_io(&err) => return Ok(None),
        Err(err) => return Err(err),
    };
    if !db_meta.is_file() {
        return Ok(None);
    }
    let db_size = db_meta.len();
    let db_mtime = file_mtime_ns(&db_meta);

    let mut wal_size = 0u64;
    let mut wal_mtime = 0i128;
    let wal_path = format!("{}-wal", db_path.to_string_lossy());
    if let Ok(wal_meta) = fs::metadata(&wal_path)
        && wal_meta.is_file()
        && wal_meta.len() > 0
    {
        wal_size = wal_meta.len();
        wal_mtime = file_mtime_ns(&wal_meta);
    }

    let total = db_size.saturating_add(wal_size);
    let mtime_ns = if wal_mtime > db_mtime {
        wal_mtime
    } else {
        db_mtime
    };
    Ok(Some(SqliteWalStatNative {
        size: total,
        mtime_ns,
        bytes: total,
    }))
}

// ---------------------------------------------------------------------------
// Claude Code & Pi file discovery
// ---------------------------------------------------------------------------

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeDiscoveredFile {
    pub path: String,
    pub size: f64,
    pub mtime_ns: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeDiscoveredFilesResult {
    pub found_any: bool,
    pub files: Vec<NativeDiscoveredFile>,
    pub warnings: Vec<String>,
}

fn read_dir_warn(dir: &Path, warnings: &mut Vec<String>) -> Vec<fs::DirEntry> {
    match fs::read_dir(dir) {
        Ok(iter) => iter.filter_map(|entry| entry.ok()).collect(),
        Err(err) => {
            if !is_missing_io(&err) {
                warnings.push(format!(
                    "Could not list {}: {}",
                    dir.display(),
                    io_code_description(os_error_code(&err))
                ));
            }
            Vec::new()
        }
    }
}

fn is_jsonl_entry(entry: &fs::DirEntry, ft: &fs::FileType) -> bool {
    !ft.is_dir()
        && entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.ends_with(".jsonl"))
}

fn may_be_folder(ft: &fs::FileType) -> bool {
    ft.is_dir() || ft.is_symlink()
}

fn collect_claude_project_logs(project: &Path, out: &mut Vec<String>, warnings: &mut Vec<String>) {
    for entry in read_dir_warn(project, warnings) {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let session = entry.path();
        if is_jsonl_entry(&entry, &ft) {
            out.push(session.to_string_lossy().into_owned());
            continue;
        }
        if !may_be_folder(&ft) {
            continue;
        }
        let subagents = session.join("subagents");
        for child in read_dir_warn(&subagents, warnings) {
            let Ok(child_ft) = child.file_type() else {
                continue;
            };
            let child_path = child.path();
            if is_jsonl_entry(&child, &child_ft) {
                out.push(child_path.to_string_lossy().into_owned());
            } else if child.file_name().to_str() == Some("workflows") && may_be_folder(&child_ft) {
                for workflow in read_dir_warn(&child_path, warnings) {
                    let Ok(wf_ft) = workflow.file_type() else {
                        continue;
                    };
                    if !may_be_folder(&wf_ft) {
                        continue;
                    }
                    let wf_path = workflow.path();
                    for file in read_dir_warn(&wf_path, warnings) {
                        let Ok(file_ft) = file.file_type() else {
                            continue;
                        };
                        if is_jsonl_entry(&file, &file_ft) {
                            out.push(file.path().to_string_lossy().into_owned());
                        }
                    }
                }
            }
        }
    }
}

fn discover_claude_logs_sync(
    roots: Vec<String>,
    platform: &str,
) -> std::result::Result<NativeDiscoveredFilesResult, UsageError> {
    let is_windows = platform == "win32";
    let mut found_any = false;
    let mut warnings = Vec::new();
    let mut seen = HashSet::new();
    let mut files = Vec::new();

    for root in roots {
        let entries = match fs::read_dir(&root) {
            Ok(iter) => iter,
            Err(err) if is_missing_io(&err) => continue,
            Err(err) => return Err(UsageError::from_io(&err)),
        };
        found_any = true;
        let mut candidates = Vec::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if may_be_folder(&ft) {
                collect_claude_project_logs(&entry.path(), &mut candidates, &mut warnings);
            }
        }
        for file in candidates {
            let key = canonical_dedupe_key(&file, is_windows);
            if !seen.insert(key) {
                continue;
            }
            match fs::metadata(&file) {
                Ok(meta) if meta.is_file() => {
                    files.push(NativeDiscoveredFile {
                        path: file,
                        size: meta.len() as f64,
                        mtime_ns: file_mtime_ns(&meta).to_string(),
                    });
                }
                Ok(_) => {}
                Err(err) if is_missing_io(&err) => {}
                Err(err) => {
                    warnings.push(format!(
                        "Could not check {file}: {}",
                        io_code_description(os_error_code(&err))
                    ));
                }
            }
        }
    }

    Ok(NativeDiscoveredFilesResult {
        found_any,
        files,
        warnings,
    })
}

fn walk_pi_dir(
    dir: &Path,
    depth: usize,
    is_windows: bool,
    visited: &mut HashSet<String>,
    candidates: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    let entries = read_dir_warn(dir, warnings);
    let mut subdirs = Vec::new();
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let full = entry.path();
        if is_jsonl_entry(&entry, &ft) {
            candidates.push(full.to_string_lossy().into_owned());
            continue;
        }
        if depth >= PI_MAX_DEPTH {
            continue;
        }
        if may_be_folder(&ft) {
            subdirs.push(full);
        }
    }
    for sub in subdirs {
        let meta = match fs::metadata(&sub) {
            Ok(m) => m,
            Err(err) => {
                if !is_missing_io(&err) {
                    warnings.push(format!(
                        "Could not check {}: {}",
                        sub.display(),
                        io_code_description(os_error_code(&err))
                    ));
                }
                continue;
            }
        };
        if !meta.is_dir() {
            continue;
        }
        let sub_str = sub.to_string_lossy().into_owned();
        let real_key = canonical_dedupe_key(&sub_str, is_windows);
        if !visited.insert(real_key) {
            continue;
        }
        walk_pi_dir(&sub, depth + 1, is_windows, visited, candidates, warnings);
    }
}

fn discover_pi_logs_sync(
    roots: Vec<String>,
    platform: &str,
) -> std::result::Result<NativeDiscoveredFilesResult, UsageError> {
    let is_windows = platform == "win32";
    let mut found_any = false;
    let mut warnings = Vec::new();
    let mut seen_files = HashSet::new();
    let mut files = Vec::new();

    for root in roots {
        let root_path = Path::new(&root);
        let first_entries = match fs::read_dir(root_path) {
            Ok(iter) => iter.filter_map(|e| e.ok()).collect::<Vec<_>>(),
            Err(err) if is_missing_io(&err) => continue,
            Err(err) => return Err(UsageError::from_io(&err)),
        };
        found_any = true;
        let mut visited = HashSet::new();
        visited.insert(canonical_dedupe_key(&root, is_windows));
        let mut candidates = Vec::new();
        let mut subdirs = Vec::new();
        for entry in first_entries {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let full = entry.path();
            if is_jsonl_entry(&entry, &ft) {
                candidates.push(full.to_string_lossy().into_owned());
            } else if may_be_folder(&ft) {
                subdirs.push(full);
            }
        }
        for sub in subdirs {
            let meta = match fs::metadata(&sub) {
                Ok(m) => m,
                Err(err) => {
                    if !is_missing_io(&err) {
                        warnings.push(format!(
                            "Could not check {}: {}",
                            sub.display(),
                            io_code_description(os_error_code(&err))
                        ));
                    }
                    continue;
                }
            };
            if !meta.is_dir() {
                continue;
            }
            let sub_str = sub.to_string_lossy().into_owned();
            if !visited.insert(canonical_dedupe_key(&sub_str, is_windows)) {
                continue;
            }
            walk_pi_dir(
                &sub,
                1,
                is_windows,
                &mut visited,
                &mut candidates,
                &mut warnings,
            );
        }

        for file in candidates {
            let key = canonical_dedupe_key(&file, is_windows);
            if !seen_files.insert(key) {
                continue;
            }
            match fs::metadata(&file) {
                Ok(meta) if meta.is_file() => {
                    files.push(NativeDiscoveredFile {
                        path: file,
                        size: meta.len() as f64,
                        mtime_ns: file_mtime_ns(&meta).to_string(),
                    });
                }
                Ok(_) => {}
                Err(err) if is_missing_io(&err) => {}
                Err(err) => {
                    warnings.push(format!(
                        "Could not check {file}: {}",
                        io_code_description(os_error_code(&err))
                    ));
                }
            }
        }
    }

    Ok(NativeDiscoveredFilesResult {
        found_any,
        files,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Codex rollout discovery
// ---------------------------------------------------------------------------

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeCodexRolloutFile {
    pub path: String,
    pub name: String,
    pub rollout_id: String,
    pub leading_id: Option<String>,
    pub compressed: bool,
    pub size: f64,
    pub mtime_ns: String,
    pub ino: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeCodexDiscoveryResult {
    pub found_any: bool,
    pub files: Vec<NativeCodexRolloutFile>,
    pub picked_indices: Vec<u32>,
    pub warnings: Vec<String>,
}

fn codex_trailing_id(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".jsonl")?;
    if stem.len() < 36 {
        return None;
    }
    let id = &stem[stem.len() - 36..];
    is_uuid_36(id).then(|| id.to_ascii_lowercase())
}

fn codex_leading_id(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".jsonl")?;
    let bytes = stem.as_bytes();
    if bytes.len() < 73 || bytes[bytes.len() - 37] != b'_' {
        return None;
    }
    let id = &stem[bytes.len() - 73..bytes.len() - 37];
    is_uuid_36(id).then(|| id.to_ascii_lowercase())
}

fn codex_rollout_name(file_name: &str) -> Option<String> {
    let name = file_name.strip_suffix(".zst").unwrap_or(file_name);
    if name.starts_with("rollout-") && name.ends_with(".jsonl") && codex_trailing_id(name).is_some()
    {
        Some(name.to_string())
    } else {
        None
    }
}

fn walk_codex_entries(
    entries: Vec<fs::DirEntry>,
    levels: usize,
    paths: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let full = entry.path();
        let is_dir = if ft.is_symlink() {
            fs::metadata(&full).map(|m| m.is_dir()).unwrap_or(false)
        } else {
            ft.is_dir()
        };
        if !is_dir {
            if let Some(name) = entry.file_name().to_str()
                && codex_rollout_name(name).is_some()
            {
                paths.push(full.to_string_lossy().into_owned());
            }
            continue;
        }
        if levels == 0 {
            continue;
        }
        match fs::read_dir(&full) {
            Ok(iter) => {
                let children: Vec<fs::DirEntry> = iter.filter_map(|e| e.ok()).collect();
                walk_codex_entries(children, levels - 1, paths, warnings);
            }
            Err(err) if is_missing_io(&err) => {}
            Err(err) => {
                warnings.push(format!(
                    "Cannot list {}: {}",
                    full.display(),
                    io_code_description(os_error_code(&err))
                ));
            }
        }
    }
}

fn read_root_entries(dir: &Path) -> std::result::Result<Option<Vec<fs::DirEntry>>, UsageError> {
    match fs::read_dir(dir) {
        Ok(iter) => Ok(Some(iter.filter_map(|e| e.ok()).collect())),
        Err(err) if is_missing_io(&err) => Ok(None),
        Err(err) => Err(UsageError::from_io(&err)),
    }
}

fn finalize_codex_paths(
    mut paths: Vec<String>,
    is_windows: bool,
    out: &mut Vec<NativeCodexRolloutFile>,
) {
    paths.sort();
    let all: HashSet<String> = paths.iter().cloned().collect();
    for file in paths {
        if let Some(plain) = file.strip_suffix(".zst")
            && all.contains(plain)
        {
            continue;
        }
        let path_ref = Path::new(&file);
        let Ok(meta) = fs::metadata(path_ref) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let base = path_basename(&file, is_windows);
        let Some(name) = codex_rollout_name(base) else {
            continue;
        };
        let Some(rollout_id) = codex_trailing_id(&name) else {
            continue;
        };
        let leading_id = codex_leading_id(&name);
        let mtime_ns = file_mtime_ns(&meta);
        let ino = file_ino(&meta, path_ref);
        out.push(NativeCodexRolloutFile {
            compressed: file.ends_with(".zst"),
            size: meta.len() as f64,
            mtime_ns: mtime_ns.to_string(),
            ino: ino.to_string(),
            path: file,
            name,
            rollout_id,
            leading_id,
        });
    }
}

fn discover_codex_rollouts_sync(
    homes: Vec<String>,
    direct_dirs: Vec<String>,
    platform: &str,
) -> std::result::Result<NativeCodexDiscoveryResult, UsageError> {
    let is_windows = platform == "win32";
    let mut found_any = false;
    let mut warnings = Vec::new();
    let mut files = Vec::new();

    for home in homes {
        let sessions_dir = Path::new(&home).join("sessions");
        let archived_dir = Path::new(&home).join("archived_sessions");
        let sessions = read_root_entries(&sessions_dir)?;
        let archived = read_root_entries(&archived_dir)?;
        if sessions.is_none() && archived.is_none() {
            continue;
        }
        found_any = true;
        let mut paths = Vec::new();
        if let Some(entries) = sessions {
            walk_codex_entries(entries, CODEX_SESSION_LEVELS, &mut paths, &mut warnings);
        }
        if let Some(entries) = archived {
            walk_codex_entries(entries, 0, &mut paths, &mut warnings);
        }
        finalize_codex_paths(paths, is_windows, &mut files);
    }

    for dir in direct_dirs {
        let dir_path = Path::new(&dir);
        let Some(entries) = read_root_entries(dir_path)? else {
            continue;
        };
        found_any = true;
        let mut paths = Vec::new();
        walk_codex_entries(entries, CODEX_SESSION_LEVELS, &mut paths, &mut warnings);
        finalize_codex_paths(paths, is_windows, &mut files);
    }

    // Pick one file per rollout name (plain beats compressed, then newer mtimeNs), sorted by path.
    let mut picked: HashMap<&str, (usize, bool, i128)> = HashMap::new();
    for (idx, file) in files.iter().enumerate() {
        let mtime = file.mtime_ns.parse::<i128>().unwrap_or(0);
        match picked.get(file.name.as_str()) {
            None => {
                picked.insert(file.name.as_str(), (idx, file.compressed, mtime));
            }
            Some(&(_, other_comp, other_mtime)) => {
                if (other_comp && !file.compressed)
                    || (other_comp == file.compressed && mtime > other_mtime)
                {
                    picked.insert(file.name.as_str(), (idx, file.compressed, mtime));
                }
            }
        }
    }
    let mut picked_indices: Vec<usize> = picked.into_values().map(|(idx, _, _)| idx).collect();
    picked_indices.sort_by(|&a, &b| files[a].path.cmp(&files[b].path));

    Ok(NativeCodexDiscoveryResult {
        found_any,
        files,
        picked_indices: picked_indices.into_iter().map(|i| i as u32).collect(),
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Grok session discovery
// ---------------------------------------------------------------------------

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeGrokDiscoveredSession {
    pub kind: String,
    pub usage_file: String,
    pub meta_file: String,
    pub updates_file: Option<String>,
    pub session_dir_name: String,
    pub project: Option<String>,
    pub size: f64,
    pub mtime_ns: String,
    pub meta_mtime_ns: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeGrokDiscoveryResult {
    pub found_any: bool,
    pub sessions: Vec<NativeGrokDiscoveredSession>,
    pub warnings: Vec<String>,
}

fn decode_cwd_folder(name: &str) -> Option<String> {
    if !name.contains('%') {
        return None;
    }
    let bytes = name.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    let trimmed = decoded.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn stat_grok_usage_session(
    session_dir: &Path,
    session_dir_name: String,
    project: Option<String>,
    warnings: &mut Vec<String>,
) -> Option<NativeGrokDiscoveredSession> {
    let usage_path = session_dir.join("usage.json");
    let usage_str = usage_path.to_string_lossy().into_owned();
    let usage_meta = match fs::metadata(&usage_path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return None,
        Err(err) if is_missing_io(&err) => return None,
        Err(err) => {
            warnings.push(format!(
                "Could not check {usage_str}: {}",
                io_code_description(os_error_code(&err))
            ));
            return None;
        }
    };
    let meta_path = session_dir.join("meta.json");
    let meta_str = meta_path.to_string_lossy().into_owned();
    let meta_mtime_ns = match fs::metadata(&meta_path) {
        Ok(m) if m.is_file() => file_mtime_ns(&m),
        Ok(_) => 0,
        Err(err) if is_missing_io(&err) => 0,
        Err(err) => {
            warnings.push(format!(
                "Could not check {meta_str}: {}",
                io_code_description(os_error_code(&err))
            ));
            0
        }
    };
    Some(NativeGrokDiscoveredSession {
        kind: "usage".to_string(),
        usage_file: usage_str,
        meta_file: meta_str,
        updates_file: None,
        session_dir_name,
        project,
        size: usage_meta.len() as f64,
        mtime_ns: file_mtime_ns(&usage_meta).to_string(),
        meta_mtime_ns: meta_mtime_ns.to_string(),
    })
}

fn stat_grok_updates_session(
    session_dir: &Path,
    session_dir_name: String,
    project: Option<String>,
    warnings: &mut Vec<String>,
) -> Option<NativeGrokDiscoveredSession> {
    let updates_path = session_dir.join("updates.jsonl");
    let updates_str = updates_path.to_string_lossy().into_owned();
    let updates_meta = match fs::metadata(&updates_path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return None,
        Err(err) if is_missing_io(&err) => return None,
        Err(err) => {
            warnings.push(format!(
                "Could not check {updates_str}: {}",
                io_code_description(os_error_code(&err))
            ));
            return None;
        }
    };
    Some(NativeGrokDiscoveredSession {
        kind: "updates".to_string(),
        usage_file: String::new(),
        meta_file: String::new(),
        updates_file: Some(updates_str),
        session_dir_name,
        project,
        size: updates_meta.len() as f64,
        mtime_ns: file_mtime_ns(&updates_meta).to_string(),
        meta_mtime_ns: "0".to_string(),
    })
}

fn discover_grok_sessions_sync(roots: Vec<String>, platform: &str) -> NativeGrokDiscoveryResult {
    let is_windows = platform == "win32";
    let mut found_any = false;
    let mut warnings = Vec::new();
    let mut visited_roots = HashSet::new();
    let mut visited_dirs = HashSet::new();
    let mut sessions = Vec::new();

    for root in roots {
        let entries = match fs::read_dir(&root) {
            Ok(iter) => iter.filter_map(|e| e.ok()).collect::<Vec<_>>(),
            Err(err) if is_missing_io(&err) => continue,
            Err(err) => {
                warnings.push(format!(
                    "Could not list {root}: {}",
                    io_code_description(os_error_code(&err))
                ));
                found_any = true;
                continue;
            }
        };
        found_any = true;
        if !visited_roots.insert(canonical_dedupe_key(&root, is_windows)) {
            continue;
        }
        for entry in entries {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !may_be_folder(&ft) {
                continue;
            }
            let session_dir = entry.path();
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            let session_dir_str = session_dir.to_string_lossy().into_owned();

            // Direct session folder: `usage.json` wins over `updates.jsonl` so older imports
            // are not counted again under update keys.
            if let Some(found) =
                stat_grok_usage_session(&session_dir, entry_name.clone(), None, &mut warnings)
            {
                if visited_dirs.insert(canonical_dedupe_key(&session_dir_str, is_windows)) {
                    sessions.push(found);
                }
                continue;
            }
            if let Some(found) =
                stat_grok_updates_session(&session_dir, entry_name.clone(), None, &mut warnings)
            {
                if visited_dirs.insert(canonical_dedupe_key(&session_dir_str, is_windows)) {
                    sessions.push(found);
                }
                continue;
            }

            // Otherwise a percent-encoded working folder holding session subdirs: `updates.jsonl` wins.
            let project = decode_cwd_folder(&entry_name);
            let Ok(children) = fs::read_dir(&session_dir) else {
                continue;
            };
            for child in children.filter_map(|e| e.ok()) {
                let Ok(child_ft) = child.file_type() else {
                    continue;
                };
                if !may_be_folder(&child_ft) {
                    continue;
                }
                let child_dir = child.path();
                let child_name = child.file_name().to_string_lossy().into_owned();
                let child_dir_str = child_dir.to_string_lossy().into_owned();
                if let Some(found) = stat_grok_updates_session(
                    &child_dir,
                    child_name.clone(),
                    project.clone(),
                    &mut warnings,
                ) {
                    if visited_dirs.insert(canonical_dedupe_key(&child_dir_str, is_windows)) {
                        sessions.push(found);
                    }
                } else if let Some(found) =
                    stat_grok_usage_session(&child_dir, child_name, project.clone(), &mut warnings)
                    && visited_dirs.insert(canonical_dedupe_key(&child_dir_str, is_windows))
                {
                    sessions.push(found);
                }
            }
        }
    }

    NativeGrokDiscoveryResult {
        found_any,
        sessions,
        warnings,
    }
}

// ---------------------------------------------------------------------------
// Antigravity root discovery, source discovery, probing, and step aggregation
// ---------------------------------------------------------------------------

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeAgyRootsInput {
    pub home: String,
    pub platform: String,
    pub gemini_dir: Option<String>,
    pub extra_homes_json: Option<String>,
    pub third_party_home: Option<String>,
    pub extra_paths: Option<Vec<String>>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeAgyProductRoot {
    pub agent_id: String,
    pub root: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeAgyDiscoveredDb {
    pub agent_id: String,
    pub file: String,
    pub session_id: String,
    pub size: f64,
    pub mtime_ns: String,
    pub bytes: f64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeAgyDiscoveredTranscript {
    pub agent_id: String,
    pub file: String,
    pub session_id: String,
    pub size: f64,
    pub mtime_ns: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeAgySourcesDiscoveryResult {
    pub found_any_root: bool,
    pub dbs: Vec<NativeAgyDiscoveredDb>,
    pub transcripts: Vec<NativeAgyDiscoveredTranscript>,
    pub warnings: Vec<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeAgySessionSource {
    pub kind: String,
    pub app_data_dir: String,
    pub file: String,
    pub stat_sig: String,
}

fn parse_extra_gemini_bases(raw: Option<&str>, is_windows: bool) -> Vec<(String, String)> {
    let Some(text) = raw else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(s) = item.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                out.push((
                    "antigravity".to_string(),
                    join_path(trimmed, ".gemini", is_windows),
                ));
            }
            continue;
        }
        if let Some(obj) = item.as_object() {
            let home = obj
                .get("home")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if home.is_empty() {
                continue;
            }
            let agent_id = obj
                .get("agentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("antigravity")
                .to_string();
            out.push((agent_id, join_path(home, ".gemini", is_windows)));
        }
    }
    out
}

fn discover_antigravity_roots_core(input: &NativeAgyRootsInput) -> Vec<NativeAgyProductRoot> {
    let is_windows = input.platform == "win32";
    let primary_base = input
        .gemini_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| join_path(&input.home, ".gemini", is_windows));

    let mut bases: Vec<(String, String)> = vec![("antigravity".to_string(), primary_base)];
    bases.extend(parse_extra_gemini_bases(
        input.extra_homes_json.as_deref(),
        is_windows,
    ));

    let mut raw_roots: Vec<NativeAgyProductRoot> = Vec::new();
    for (agent_id, base) in &bases {
        for dir in AGY_APP_DATA_DIRS {
            raw_roots.push(NativeAgyProductRoot {
                agent_id: agent_id.clone(),
                root: join_path(base, dir, is_windows),
            });
        }
    }

    // Auto-discover third-party isolated Antigravity ACP roots (e.g. T3 Code).
    let t3_home = input
        .third_party_home
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|v| resolve_path(&input.home, v, is_windows))
        .unwrap_or_else(|| join_path(&input.home, ".t3", is_windows));
    let t3_agy_root = join_path(
        &join_path(
            &join_path(&t3_home, "userdata", is_windows),
            "providers",
            is_windows,
        ),
        "antigravity",
        is_windows,
    );
    if let Ok(entries) = fs::read_dir(&t3_agy_root) {
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !may_be_folder(&ft) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let candidate = join_path(
                &join_path(&t3_agy_root, &name, is_windows),
                "antigravity-acp",
                is_windows,
            );
            if Path::new(&candidate).exists() {
                raw_roots.push(NativeAgyProductRoot {
                    agent_id: "antigravity".to_string(),
                    root: candidate,
                });
            }
        }
    }

    // Expand user-configured custom Antigravity scan paths.
    if let Some(extra_paths) = &input.extra_paths {
        for raw in extra_paths {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resolved = resolve_path(&input.home, trimmed, is_windows);
            let base = path_basename(&resolved, is_windows).to_ascii_lowercase();
            if base == "conversations" || base == "brain" {
                raw_roots.push(NativeAgyProductRoot {
                    agent_id: "antigravity".to_string(),
                    root: dirname_for_platform(&resolved, is_windows),
                });
                continue;
            }
            let has_conv = Path::new(&join_path(&resolved, "conversations", is_windows)).exists();
            let has_brain = Path::new(&join_path(&resolved, "brain", is_windows)).exists();
            if has_conv || has_brain {
                raw_roots.push(NativeAgyProductRoot {
                    agent_id: "antigravity".to_string(),
                    root: resolved,
                });
                continue;
            }
            let mut matched_child = false;
            if let Ok(entries) = fs::read_dir(&resolved) {
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if !may_be_folder(&ft) {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let child = join_path(&resolved, &name, is_windows);
                    if name.to_ascii_lowercase().starts_with("antigravity")
                        || Path::new(&join_path(&child, "conversations", is_windows)).exists()
                        || Path::new(&join_path(&child, "brain", is_windows)).exists()
                    {
                        raw_roots.push(NativeAgyProductRoot {
                            agent_id: "antigravity".to_string(),
                            root: child,
                        });
                        matched_child = true;
                    }
                }
            }
            if !matched_child {
                raw_roots.push(NativeAgyProductRoot {
                    agent_id: "antigravity".to_string(),
                    root: resolved,
                });
            }
        }
    }

    // Canonical deduplication preserving priority order.
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw_roots {
        let key = canonical_dedupe_key(&item.root, is_windows);
        if seen.insert(key) {
            out.push(item);
        }
    }
    out
}

fn discover_antigravity_sources_sync(
    roots: Vec<NativeAgyProductRoot>,
) -> NativeAgySourcesDiscoveryResult {
    let mut found_any_root = false;
    let mut dbs = Vec::new();
    let mut transcripts = Vec::new();
    let mut warnings = Vec::new();

    for item in &roots {
        let conv_dir = Path::new(&item.root).join("conversations");
        match fs::read_dir(&conv_dir) {
            Ok(entries) => {
                found_any_root = true;
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if ft.is_dir() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let Some(stem) = name
                        .strip_suffix(".db")
                        .or_else(|| name.strip_suffix(".DB"))
                    else {
                        continue;
                    };
                    if !is_uuid_36(stem) {
                        continue;
                    }
                    let session_id = stem.to_ascii_lowercase();
                    let file_path = entry.path();
                    if !is_sqlite_ready_for_read_sync(&file_path) {
                        continue;
                    }
                    if let Ok(Some(info)) = stat_sqlite_with_wal_sync(&file_path) {
                        dbs.push(NativeAgyDiscoveredDb {
                            agent_id: item.agent_id.clone(),
                            file: file_path.to_string_lossy().into_owned(),
                            session_id,
                            size: info.size as f64,
                            mtime_ns: info.mtime_ns.to_string(),
                            bytes: info.bytes as f64,
                        });
                    }
                }
            }
            Err(err) if is_missing_io(&err) => {}
            Err(err) => {
                found_any_root = true;
                warnings.push(format!(
                    "Could not list {}: {}",
                    conv_dir.display(),
                    io_code_description(os_error_code(&err))
                ));
            }
        }

        let brain_dir = Path::new(&item.root).join("brain");
        match fs::read_dir(&brain_dir) {
            Ok(entries) => {
                found_any_root = true;
                for entry in entries.flatten() {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if !may_be_folder(&ft) {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !is_uuid_36(&name) {
                        continue;
                    }
                    let session_id = name.to_ascii_lowercase();
                    let transcript_path = entry
                        .path()
                        .join(".system_generated")
                        .join("logs")
                        .join("transcript.jsonl");
                    let Ok(meta) = fs::metadata(&transcript_path) else {
                        continue;
                    };
                    if !meta.is_file() || meta.len() == 0 {
                        continue;
                    }
                    transcripts.push(NativeAgyDiscoveredTranscript {
                        agent_id: item.agent_id.clone(),
                        file: transcript_path.to_string_lossy().into_owned(),
                        session_id,
                        size: meta.len() as f64,
                        mtime_ns: file_mtime_ns(&meta).to_string(),
                    });
                }
            }
            Err(err) if is_missing_io(&err) => {}
            Err(err) => {
                found_any_root = true;
                warnings.push(format!(
                    "Could not list {}: {}",
                    brain_dir.display(),
                    io_code_description(os_error_code(&err))
                ));
            }
        }
    }

    NativeAgySourcesDiscoveryResult {
        found_any_root,
        dbs,
        transcripts,
        warnings,
    }
}

fn probe_antigravity_session_source_sync(
    session_id: &str,
    home: &str,
    app_data_dir: Option<&str>,
) -> Option<NativeAgySessionSource> {
    if !is_safe_agy_session_id(session_id) {
        return None;
    }
    let mut dirs: Vec<&str> = Vec::with_capacity(AGY_APP_DATA_DIRS.len() + 1);
    if let Some(pref) = app_data_dir
        && is_safe_agy_app_data_dir(pref)
    {
        dirs.push(pref);
    }
    for &dir in AGY_APP_DATA_DIRS {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let gemini_dir = Path::new(home).join(".gemini");
    for dir in dirs {
        let root = gemini_dir.join(dir);
        let db_file = root.join("conversations").join(format!("{session_id}.db"));
        if is_sqlite_ready_for_read_sync(&db_file)
            && let Ok(Some(info)) = stat_sqlite_with_wal_sync(&db_file)
        {
            return Some(NativeAgySessionSource {
                kind: "db".to_string(),
                app_data_dir: dir.to_string(),
                file: db_file.to_string_lossy().into_owned(),
                stat_sig: info.signature(),
            });
        }
        let transcript_file = root
            .join("brain")
            .join(session_id)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        if let Ok(meta) = fs::metadata(&transcript_file)
            && meta.is_file()
            && meta.len() > 0
        {
            return Some(NativeAgySessionSource {
                kind: "transcript".to_string(),
                app_data_dir: dir.to_string(),
                file: transcript_file.to_string_lossy().into_owned(),
                stat_sig: format!("{}:{}", meta.len(), file_mtime_ns(&meta)),
            });
        }
    }
    None
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeAgyStepInput {
    pub step_index: f64,
    pub key: Option<String>,
    pub at: f64,
    pub model: Option<String>,
    pub input: f64,
    pub output: f64,
    pub thinking: Option<f64>,
    pub cache_read: f64,
    pub cache_write: f64,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeTokenTotals {
    pub total: f64,
    pub input: f64,
    pub output: f64,
    pub thought: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeAgyStepsBuildResult {
    pub rows: Vec<NativeUsageRow>,
    pub last_resolved_model: Option<String>,
    pub has_unresolved: bool,
    pub has_inferred_steps: bool,
    pub totals: Option<NativeTokenTotals>,
}

fn is_resolved_usage_model(model: Option<&str>) -> bool {
    model.is_some_and(|m| !m.is_empty() && !is_agy_placeholder_model(m))
}

/// Builds Antigravity usage rows from extracted steps with neighbor model inference
/// (left-first including incremental `seed_prev_model`, then right).
#[napi]
pub fn usage_build_antigravity_step_rows(
    steps: Vec<NativeAgyStepInput>,
    agent_id: String,
    norm_cid: String,
    project: Option<String>,
    seed_prev_model: Option<String>,
    source: Option<String>,
    key_prefix: Option<String>,
) -> NativeAgyStepsBuildResult {
    let source = source.unwrap_or_else(|| "log".to_string());
    let key_prefix = key_prefix.unwrap_or_else(|| format!("antigravity:{norm_cid}"));

    let mut models: Vec<Option<String>> = steps.iter().map(|s| s.model.clone()).collect();
    let mut has_unresolved = false;
    let mut has_inferred_steps = false;
    let mut last_resolved_model: Option<String> = None;

    // Only the leading unresolved steps need a forward lookup. Once a step
    // has a known model it takes precedence over all later observations.
    let first_model = seed_prev_model
        .filter(|m| is_resolved_usage_model(Some(m)))
        .or_else(|| {
            models
                .iter()
                .find(|m| is_resolved_usage_model(m.as_deref()))
                .cloned()
                .flatten()
        });
    for model in &mut models {
        if is_resolved_usage_model(model.as_deref()) {
            last_resolved_model = model.clone();
            continue;
        }
        if let Some(m) = last_resolved_model.as_ref().or(first_model.as_ref()) {
            *model = Some(m.clone());
            has_inferred_steps = true;
            last_resolved_model = model.clone();
        } else {
            has_unresolved = true;
        }
    }

    let rows: Vec<NativeUsageRow> = steps
        .into_iter()
        .zip(models)
        .map(|(step, model)| NativeUsageRow {
            key: step
                .key
                .unwrap_or_else(|| format!("{key_prefix}:{}", step.step_index)),
            source: source.clone(),
            agent_id: agent_id.clone(),
            session_id: Some(norm_cid.clone()),
            project: project.clone(),
            model: model.unwrap_or_default(),
            at: step.at,
            input: step.input,
            output: step.output,
            reasoning: None,
            cache_read: step.cache_read,
            cache_write: step.cache_write,
            cache_write_hour: 0.0,
            turn: 0,
            cost: None,
            copied: None,
        })
        .collect();

    NativeAgyStepsBuildResult {
        rows,
        last_resolved_model,
        has_unresolved,
        has_inferred_steps,
        totals: None,
    }
}

/// Deduplicates Antigravity step rows by primary key using `keeps_newer` and computes
/// consistent `TokenTotals` across surviving rows.
#[napi]
pub fn usage_dedupe_antigravity_rows(
    steps: Vec<NativeAgyStepInput>,
    agent_id: String,
    norm_cid: String,
    project: Option<String>,
    source: Option<String>,
    key_prefix: Option<String>,
) -> NativeAgyStepsBuildResult {
    let thoughts: Vec<_> = steps.iter().map(|step| step.thinking).collect();
    let built = usage_build_antigravity_step_rows(
        steps, agent_id, norm_cid, project, None, source, key_prefix,
    );

    let mut best: Vec<(NativeUsageRow, Option<f64>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();

    for (row, thinking) in built.rows.into_iter().zip(thoughts) {
        if let Some(&idx) = index.get(&row.key) {
            let (ref mut existing, ref mut existing_thinking) = best[idx];
            let stored_fields = KeepsNewerFields {
                model: &existing.model,
                input: existing.input,
                output: existing.output,
                reasoning: existing.reasoning,
                cache_read: existing.cache_read,
                cache_write: existing.cache_write,
                cache_write_1h: existing.cache_write_hour,
                cost: existing.cost,
            };
            let next_fields = KeepsNewerFields {
                model: &row.model,
                input: row.input,
                output: row.output,
                reasoning: row.reasoning,
                cache_read: row.cache_read,
                cache_write: row.cache_write,
                cache_write_1h: row.cache_write_hour,
                cost: row.cost,
            };
            if keeps_newer_core(&stored_fields, &next_fields) {
                *existing = row;
                *existing_thinking = thinking.or(*existing_thinking);
            } else if existing_thinking.is_none() && thinking.is_some() {
                *existing_thinking = thinking;
            }
        } else {
            let idx = best.len();
            index.insert(row.key.clone(), idx);
            best.push((row, thinking));
        }
    }

    let mut deduped = Vec::with_capacity(best.len());
    let mut input = 0.0;
    let mut output = 0.0;
    let mut cache_read = 0.0;
    let mut cache_write = 0.0;
    let mut thought = 0.0;
    let mut has_thought = false;

    for (row, thinking) in best {
        input += row.input;
        output += row.output;
        cache_read += row.cache_read;
        cache_write += row.cache_write;
        if let Some(t) = thinking
            && t > 0.0
        {
            thought += t;
            has_thought = true;
        }
        deduped.push(row);
    }

    let total = input + output + cache_read + cache_write;
    let totals = (total > 0.0).then_some(NativeTokenTotals {
        total,
        input,
        output,
        thought: has_thought.then_some(thought),
        cache_read: (cache_read > 0.0).then_some(cache_read),
        cache_write: (cache_write > 0.0).then_some(cache_write),
    });

    NativeAgyStepsBuildResult {
        rows: deduped,
        last_resolved_model: built.last_resolved_model,
        has_unresolved: built.has_unresolved,
        has_inferred_steps: built.has_inferred_steps,
        totals,
    }
}

// ---------------------------------------------------------------------------
// Async N-API discovery entry points
// ---------------------------------------------------------------------------

#[napi]
pub fn usage_discover_claude_logs<'env>(
    env: &'env Env,
    roots: Vec<String>,
    platform: String,
) -> Result<PromiseRaw<'env, NativeDiscoveredFilesResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || discover_claude_logs_sync(roots, &platform))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Claude log discovery failed"))?
            .map_err(UsageError::into_napi)
    })
}

#[napi]
pub fn usage_discover_codex_rollouts<'env>(
    env: &'env Env,
    homes: Vec<String>,
    direct_dirs: Vec<String>,
    platform: String,
) -> Result<PromiseRaw<'env, NativeCodexDiscoveryResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || {
            discover_codex_rollouts_sync(homes, direct_dirs, &platform)
        })
        .await
        .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Codex rollout discovery failed"))?
        .map_err(UsageError::into_napi)
    })
}

#[napi]
pub fn usage_discover_pi_logs<'env>(
    env: &'env Env,
    roots: Vec<String>,
    platform: String,
) -> Result<PromiseRaw<'env, NativeDiscoveredFilesResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || discover_pi_logs_sync(roots, &platform))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Pi log discovery failed"))?
            .map_err(UsageError::into_napi)
    })
}

#[napi]
pub fn usage_discover_grok_sessions<'env>(
    env: &'env Env,
    roots: Vec<String>,
    platform: String,
) -> Result<PromiseRaw<'env, NativeGrokDiscoveryResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || discover_grok_sessions_sync(roots, &platform))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Grok session discovery failed"))
    })
}

#[napi]
pub fn usage_discover_antigravity_roots<'env>(
    env: &'env Env,
    input: NativeAgyRootsInput,
) -> Result<PromiseRaw<'env, Vec<NativeAgyProductRoot>>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || discover_antigravity_roots_core(&input))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Antigravity root discovery failed"))
    })
}

#[napi]
pub fn usage_discover_antigravity_roots_sync(
    input: NativeAgyRootsInput,
) -> Vec<NativeAgyProductRoot> {
    discover_antigravity_roots_core(&input)
}

#[napi]
pub fn usage_discover_antigravity_sources<'env>(
    env: &'env Env,
    roots: Vec<NativeAgyProductRoot>,
) -> Result<PromiseRaw<'env, NativeAgySourcesDiscoveryResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || discover_antigravity_sources_sync(roots))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Antigravity source discovery failed"))
    })
}

#[napi]
pub fn usage_probe_antigravity_session_source<'env>(
    env: &'env Env,
    session_id: String,
    home: String,
    app_data_dir: Option<String>,
) -> Result<PromiseRaw<'env, Option<NativeAgySessionSource>>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || {
            probe_antigravity_session_source_sync(&session_id, &home, app_data_dir.as_deref())
        })
        .await
        .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Antigravity source probe failed"))
    })
}
