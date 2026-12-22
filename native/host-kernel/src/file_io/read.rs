//! Bounded reads, binary detection, UTF-8 editability checks, SHA-256 and oversize
//! version tokens, version matching, stat, and path location.

use std::fs::{File, OpenOptions};
use std::path::Path;

use sha2::{Digest, Sha256};

#[cfg(windows)]
use super::platform::os_error_code;
use super::platform::{EntryKind, EntryMetadata, fstat_file, is_gone_io, read_bytes_at, stat_path};
use super::{
    FileIoError, FileIoResult, NativeFileStamp, NativeFileStat, NativeInspectFileResult,
    NativeLocatedPath, NativeProjectPathStat, NativeReadContentResult, PlatformKind,
    file_read_limit, normalize_relative, resolve_inside,
};
use crate::host_paths::join_path;

/// The same prefix git looks at to call a file binary.
const BINARY_PROBE_BYTES: usize = 8_000;
/// Prefix distinguishes stat+sample tokens for >limit files from raw SHA-256 content hashes.
pub(super) const OVERSIZE_VERSION_PREFIX: &str = "stat:";
const OVERSIZE_SAMPLE_BYTES: usize = 8 * 1024;
const MAX_SAFE_JS_INT: u64 = 9_007_199_254_740_991;

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn is_binary(bytes: &[u8]) -> bool {
    let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
    memchr::memchr(0, &bytes[..probe_len]).is_some()
}

pub(super) fn oversize_version_from_handle(
    file: &File,
    meta: &EntryMetadata,
) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let (dev, ino) = meta.file_id.unwrap_or((0, 0));
    let header = format!("{dev}:{ino}:{}:{}\0", meta.size, meta.mtime_ns);
    hasher.update(header.as_bytes());

    if meta.size <= MAX_SAFE_JS_INT {
        let size = meta.size;
        let sample = (OVERSIZE_SAMPLE_BYTES as u64).min(size) as usize;
        let head = if sample > 0 {
            read_bytes_at(file, 0, sample)?
        } else {
            Vec::new()
        };
        let mid_start = size.saturating_sub(sample as u64) / 2;
        let mid = if mid_start > 0 {
            read_bytes_at(file, mid_start, sample)?
        } else {
            Vec::new()
        };
        let tail_start = size.saturating_sub(sample as u64);
        let tail = if tail_start > mid_start {
            read_bytes_at(file, tail_start, sample)?
        } else {
            Vec::new()
        };
        for chunk in [&head, &mid, &tail] {
            hasher.update(format!("{}:", chunk.len()).as_bytes());
            hasher.update(chunk);
            hasher.update(b"\0");
        }
    }

    Ok(format!("{OVERSIZE_VERSION_PREFIX}{:x}", hasher.finalize()))
}

fn entry_to_native_stat(meta: &EntryMetadata) -> NativeFileStat {
    NativeFileStat {
        size: meta.size as f64,
        mtime_ms: meta.mtime_ms,
        ctime_ms: meta.ctime_ms,
        kind: meta.kind.as_str().to_string(),
    }
}

pub(super) fn ensure_regular_file(meta: &EntryMetadata, subject: &str) -> FileIoResult<()> {
    match meta.kind {
        EntryKind::File => Ok(()),
        EntryKind::Directory => Err(FileIoError::domain("is_directory", subject)),
        _ => Err(FileIoError::domain("not_file", subject)),
    }
}

pub(crate) fn open_resolved_file(real: &Path, write: bool) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(write);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Reject replacement symlinks and never wait on a FIFO before checking fstat.
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(real)
}

fn open_regular_file(real: &str, subject: &str) -> FileIoResult<File> {
    open_resolved_file(Path::new(real), false).map_err(|err| {
        #[cfg(windows)]
        if matches!(os_error_code(&err), "EACCES" | "EISDIR")
            && let Ok(meta) = stat_path(Path::new(real))
            && let Err(domain_err) = ensure_regular_file(&meta, subject)
        {
            return domain_err;
        }
        FileIoError::from_fs("open", &err, subject)
    })
}

pub(super) fn read_content_sync(
    real: &str,
    shown: &str,
    limit: u64,
) -> FileIoResult<NativeReadContentResult> {
    let file = open_regular_file(real, shown)?;
    let current = fstat_file(&file).map_err(|err| FileIoError::from_fs("fstat", &err, shown))?;
    ensure_regular_file(&current, shown)?;

    if current.size > limit {
        let version = oversize_version_from_handle(&file, &current)
            .map_err(|err| FileIoError::from_fs("read", &err, shown))?;
        return Ok(NativeReadContentResult {
            kind: "too-large".to_string(),
            path: shown.to_string(),
            size: current.size as f64,
            limit: Some(limit as f64),
            text: None,
            editable: None,
            version,
        });
    }

    let initial_len = usize::try_from(current.size)
        .map_err(|_| FileIoError::internal("file size exceeds address space"))?;
    let mut bytes = read_bytes_at(&file, 0, initial_len)
        .map_err(|err| FileIoError::from_fs("read", &err, shown))?;

    // Re-check for growth during the read so we never hash a truncated prefix.
    let probe = read_bytes_at(&file, bytes.len() as u64, 1)
        .map_err(|err| FileIoError::from_fs("read", &err, shown))?;
    if !probe.is_empty() {
        let grown = fstat_file(&file).map_err(|err| FileIoError::from_fs("fstat", &err, shown))?;
        if grown.size > limit {
            let version = oversize_version_from_handle(&file, &grown)
                .map_err(|err| FileIoError::from_fs("read", &err, shown))?;
            return Ok(NativeReadContentResult {
                kind: "too-large".to_string(),
                path: shown.to_string(),
                size: grown.size as f64,
                limit: Some(limit as f64),
                text: None,
                editable: None,
                version,
            });
        }
        let max_extra = usize::try_from((limit - bytes.len() as u64).saturating_add(1))
            .map_err(|_| FileIoError::internal("file size exceeds address space"))?;
        let rest = read_bytes_at(&file, bytes.len() as u64, max_extra)
            .map_err(|err| FileIoError::from_fs("read", &err, shown))?;
        if (bytes.len() as u64).saturating_add(rest.len() as u64) > limit {
            let latest =
                fstat_file(&file).map_err(|err| FileIoError::from_fs("fstat", &err, shown))?;
            let version = oversize_version_from_handle(&file, &latest)
                .map_err(|err| FileIoError::from_fs("read", &err, shown))?;
            return Ok(NativeReadContentResult {
                kind: "too-large".to_string(),
                path: shown.to_string(),
                size: latest.size.max((bytes.len() + rest.len()) as u64) as f64,
                limit: Some(limit as f64),
                text: None,
                editable: None,
                version,
            });
        }
        bytes.extend_from_slice(&rest);
    }

    let size = bytes.len() as f64;
    let version = sha256_hex(&bytes);
    if is_binary(&bytes) {
        return Ok(NativeReadContentResult {
            kind: "binary".to_string(),
            path: shown.to_string(),
            size,
            limit: None,
            text: None,
            editable: None,
            version,
        });
    }

    let (text, editable) = match String::from_utf8(bytes) {
        Ok(valid) => (valid, true),
        Err(err) => (String::from_utf8_lossy(err.as_bytes()).into_owned(), false),
    };
    Ok(NativeReadContentResult {
        kind: "text".to_string(),
        path: shown.to_string(),
        size,
        limit: None,
        text: Some(text),
        editable: Some(editable),
        version,
    })
}

pub(super) fn read_project_file_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
    read_limit: u64,
    html_read_limit: u64,
) -> FileIoResult<NativeReadContentResult> {
    let relative = normalize_relative(relative_path, platform)?;
    let real = resolve_inside(root, &relative, platform)?;
    let limit = file_read_limit(&relative, read_limit, html_read_limit);
    read_content_sync(&real, &relative, limit)
}

pub(super) fn inspect_file_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
) -> FileIoResult<NativeInspectFileResult> {
    let relative = normalize_relative(relative_path, platform)?;
    let real = resolve_inside(root, &relative, platform)?;
    let meta =
        stat_path(Path::new(&real)).map_err(|err| FileIoError::from_fs("stat", &err, &relative))?;
    ensure_regular_file(&meta, &relative)?;
    Ok(NativeInspectFileResult {
        relative,
        real,
        stat: entry_to_native_stat(&meta),
    })
}

pub(super) fn matches_version_sync(
    real: &str,
    relative: &str,
    expected_version: &str,
    limit: u64,
) -> FileIoResult<bool> {
    let file = match open_resolved_file(Path::new(real), false) {
        Ok(file) => file,
        Err(err) => {
            #[cfg(windows)]
            if matches!(os_error_code(&err), "EACCES" | "EISDIR")
                && let Ok(meta) = stat_path(Path::new(real))
                && meta.kind != EntryKind::File
            {
                return Ok(false);
            }
            return Err(FileIoError::from_fs("open", &err, relative));
        }
    };
    let info = fstat_file(&file).map_err(|err| FileIoError::from_fs("fstat", &err, relative))?;
    if info.kind != EntryKind::File {
        return Ok(false);
    }
    if info.size > limit {
        if !expected_version.starts_with(OVERSIZE_VERSION_PREFIX) {
            return Ok(false);
        }
        let actual = oversize_version_from_handle(&file, &info)
            .map_err(|err| FileIoError::from_fs("read", &err, relative))?;
        return Ok(actual == expected_version);
    }
    if expected_version.starts_with(OVERSIZE_VERSION_PREFIX) {
        return Ok(false);
    }
    let size = usize::try_from(info.size)
        .map_err(|_| FileIoError::internal("file size exceeds address space"))?;
    let bytes = read_bytes_at(&file, 0, size)
        .map_err(|err| FileIoError::from_fs("read", &err, relative))?;
    let probe = read_bytes_at(&file, bytes.len() as u64, 1)
        .map_err(|err| FileIoError::from_fs("read", &err, relative))?;
    if !probe.is_empty() {
        return Ok(false);
    }
    Ok(sha256_hex(&bytes) == expected_version)
}

pub(super) fn read_bytes_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
    limit: u64,
) -> FileIoResult<Vec<u8>> {
    let relative = normalize_relative(relative_path, platform)?;
    let real = resolve_inside(root, &relative, platform)?;
    let file = open_regular_file(&real, &relative)?;
    let info = fstat_file(&file).map_err(|err| FileIoError::from_fs("fstat", &err, &relative))?;
    ensure_regular_file(&info, &relative)?;
    if info.size > limit {
        return Err(FileIoError::domain("artifact_file_too_large", &relative));
    }
    let want = usize::try_from(info.size.saturating_add(1).min(limit.saturating_add(1)))
        .map_err(|_| FileIoError::internal("file size exceeds address space"))?;
    let bytes = read_bytes_at(&file, 0, want)
        .map_err(|err| FileIoError::from_fs("read", &err, &relative))?;
    if (bytes.len() as u64) > limit {
        return Err(FileIoError::domain("artifact_file_too_large", &relative));
    }
    Ok(bytes)
}

pub(super) fn file_stamp_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
) -> FileIoResult<Option<NativeFileStamp>> {
    let relative = normalize_relative(relative_path, platform)?;
    let real = match resolve_inside(root, &relative, platform) {
        Ok(real) => real,
        Err(err) if err.is_not_found() => return Ok(None),
        Err(err) => return Err(err),
    };
    let info = match stat_path(Path::new(&real)) {
        Ok(info) => info,
        Err(err) if is_gone_io(&err) => return Ok(None),
        Err(err) => return Err(FileIoError::from_fs("stat", &err, &relative)),
    };
    ensure_regular_file(&info, &relative)?;
    Ok(Some(NativeFileStamp {
        mtime: info.mtime_ms,
        size: info.size as f64,
    }))
}

pub(super) fn stat_project_path_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
) -> FileIoResult<Option<NativeProjectPathStat>> {
    let relative = normalize_relative(relative_path, platform)?;
    let real = match resolve_inside(root, &relative, platform) {
        Ok(real) => real,
        Err(err) if err.is_not_found() => return Ok(None),
        Err(err) => return Err(err),
    };
    let info = match stat_path(Path::new(&real)) {
        Ok(info) => info,
        Err(err) if is_gone_io(&err) => return Ok(None),
        Err(err) => return Err(FileIoError::from_fs("stat", &err, &relative)),
    };
    match info.kind {
        EntryKind::File => Ok(Some(NativeProjectPathStat {
            kind: "file".to_string(),
            path: relative,
        })),
        EntryKind::Directory => Ok(Some(NativeProjectPathStat {
            kind: "folder".to_string(),
            path: relative,
        })),
        _ => Ok(None),
    }
}

pub(super) fn locate_project_path_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
) -> FileIoResult<NativeLocatedPath> {
    let relative = normalize_relative(relative_path, platform)?;
    let real = resolve_inside(root, &relative, platform)?;
    let info =
        stat_path(Path::new(&real)).map_err(|err| FileIoError::from_fs("stat", &err, &relative))?;
    let kind = match info.kind {
        EntryKind::File => "file",
        EntryKind::Directory => "folder",
        _ => return Err(FileIoError::domain("not_file_or_folder", &relative)),
    };
    let is_windows = platform.is_windows();
    let mut full = root.to_string();
    for segment in relative.split('/') {
        full = join_path(&full, segment, is_windows);
    }
    Ok(NativeLocatedPath {
        path: full,
        kind: kind.to_string(),
    })
}
