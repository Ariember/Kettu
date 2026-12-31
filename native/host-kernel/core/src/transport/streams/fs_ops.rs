//! Cross-platform safe filesystem primitives and broker-authorized root confinement
//! for streaming transfers.
//!
//! Rejects symlinks, Windows reparse points, hardlinks (where required), parent
//! directory escapes, and device/control paths. All handle opens disable symlink
//! following (`O_NOFOLLOW` / `FILE_FLAG_OPEN_REPARSE_POINT`) and verify OS file
//! identity (`(dev, ino)` or `(volume_serial, file_index)`).

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::transport::transfer::{MAX_FILENAME_UTF8_BYTES, TransferError, validate_inbox_filename};

use super::{StreamError, StreamResult};

pub(crate) const STREAM_PART_PREFIX: &str = ".kettu-stream-";
const MAX_REL_PATH_BYTES: usize = 4_096;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct EntryMetadata {
    pub file_id: Option<(u64, u64)>,
    pub nlink: Option<u64>,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub mtime_ms: u64,
    pub kind: EntryKind,
}

/// Broker-authorized local root directory confining all streaming reads and writes.
///
/// Must be created from an absolute, existing, non-symlink/non-reparse directory
/// approved by the broker. Re-verifies directory identity before committing files.
#[derive(Debug, Clone)]
pub struct AuthorizedRoot {
    canonical_path: PathBuf,
    display_path: String,
    key: String,
    file_id: Option<(u64, u64)>,
    #[cfg(unix)]
    dev: u64,
}

impl AuthorizedRoot {
    /// Validates and canonicalizes an existing broker-authorized directory root.
    pub fn open(path: impl AsRef<Path>) -> StreamResult<Self> {
        let raw = path.as_ref();
        if !is_absolute_root_path(raw) {
            return Err(StreamError::PathRejected(
                "Authorized root must be an absolute filesystem path",
            ));
        }
        let raw_meta = fs::symlink_metadata(raw).map_err(|err| map_open_io_error(&err, "root"))?;
        if is_symlink_or_reparse(&raw_meta) || !raw_meta.is_dir() {
            return Err(StreamError::PathRejected(
                "Authorized root must be a real non-symlink directory",
            ));
        }
        let canonical_path =
            fs::canonicalize(raw).map_err(|err| map_open_io_error(&err, "canonicalize root"))?;
        let canon_meta = fs::symlink_metadata(&canonical_path)
            .map_err(|err| map_open_io_error(&err, "stat canonical root"))?;
        if is_symlink_or_reparse(&canon_meta) || !canon_meta.is_dir() {
            return Err(StreamError::PathRejected(
                "Canonicalized root must be a real non-symlink directory",
            ));
        }
        let entry = lstat_entry(&canonical_path)
            .map_err(|err| map_open_io_error(&err, "identify canonical root"))?;
        if entry.kind != EntryKind::Directory {
            return Err(StreamError::PathRejected(
                "Authorized root is not a directory",
            ));
        }
        let raw_str = canonical_path.to_string_lossy().into_owned();
        let display_path = if cfg!(windows) {
            strip_windows_prefix(&raw_str)
        } else {
            raw_str
        };
        let key = path_key(&canonical_path);
        #[cfg(unix)]
        let dev = {
            use std::os::unix::fs::MetadataExt;
            canon_meta.dev()
        };
        Ok(Self {
            canonical_path,
            display_path,
            key,
            file_id: entry.file_id,
            #[cfg(unix)]
            dev,
        })
    }

    pub fn canonical_path(&self) -> &Path {
        &self.canonical_path
    }

    pub fn display_path(&self) -> &str {
        &self.display_path
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn file_id(&self) -> Option<(u64, u64)> {
        self.file_id
    }

    #[cfg(unix)]
    pub(crate) fn dev(&self) -> u64 {
        self.dev
    }

    /// Re-verifies that the authorized root directory has not been replaced by
    /// a symlink, reparse point, or different directory since authorization.
    pub fn verify_unchanged(&self) -> StreamResult<()> {
        let current = lstat_entry(&self.canonical_path)
            .map_err(|err| map_open_io_error(&err, "verify root"))?;
        if current.kind != EntryKind::Directory {
            return Err(StreamError::PathRejected(
                "Authorized root is no longer a regular directory",
            ));
        }
        if self.file_id.is_some() && current.file_id != self.file_id {
            return Err(StreamError::PathRejected(
                "Authorized root identity changed",
            ));
        }
        let real = fs::canonicalize(&self.canonical_path)
            .map_err(|err| map_open_io_error(&err, "verify root canonical path"))?;
        if path_key(&real) != self.key {
            return Err(StreamError::PathRejected(
                "Authorized root canonical path changed",
            ));
        }
        Ok(())
    }
}

pub(crate) fn has_unsafe_control_chars(text: &str) -> bool {
    text.chars().any(|ch| {
        let code = ch as u32;
        code < 0x20
            || code == 0x7f
            || matches!(
                ch,
                '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}'
            )
    })
}

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
        let ft = meta.file_type();
        ft.is_symlink() || ft.is_symlink_dir() || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn entry_kind(meta: &fs::Metadata) -> EntryKind {
    if is_symlink_or_reparse(meta) {
        EntryKind::Symlink
    } else if meta.is_file() {
        EntryKind::File
    } else if meta.is_dir() {
        EntryKind::Directory
    } else {
        EntryKind::Other
    }
}

fn metadata_mtime_ms(meta: &fs::Metadata) -> (Option<SystemTime>, u64) {
    let modified = meta.modified().ok();
    let ms = modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    (modified, ms)
}

pub(crate) fn mtimes_match(a: Option<SystemTime>, b: Option<SystemTime>) -> bool {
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

pub(crate) fn strip_windows_prefix(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

fn is_win_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

pub(crate) fn is_absolute_root_path(root: &Path) -> bool {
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

pub(crate) fn path_key_for(raw: &str, is_windows: bool) -> String {
    if is_windows {
        let stripped = strip_windows_prefix(raw).replace('/', "\\").to_lowercase();
        let trimmed = stripped.trim_end_matches('\\');
        if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
            format!("{trimmed}\\")
        } else if trimmed.is_empty() {
            stripped
        } else {
            trimmed.to_string()
        }
    } else {
        let trimmed = raw.trim_end_matches('/');
        if trimmed.is_empty() {
            "/".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

pub(crate) fn path_key(path: &Path) -> String {
    path_key_for(&path.to_string_lossy(), cfg!(windows))
}

pub(crate) fn within_key(outer_key: &str, inner_key: &str) -> bool {
    if inner_key == outer_key {
        return true;
    }
    let sep = if cfg!(windows) { b'\\' } else { b'/' };
    if outer_key.as_bytes().last() == Some(&sep) {
        inner_key.starts_with(outer_key)
    } else {
        inner_key.len() > outer_key.len()
            && inner_key.starts_with(outer_key)
            && inner_key.as_bytes()[outer_key.len()] == sep
    }
}

/// Validates a single destination filename using `crate::transport::transfer::validate_inbox_filename`
/// and also rejects internal stream staging prefixes.
pub(crate) fn validate_destination_filename(raw: &str) -> StreamResult<String> {
    let valid = validate_inbox_filename(raw)
        .map_err(|_| StreamError::PathRejected("Destination filename is invalid or unsafe"))?;
    if valid.starts_with(STREAM_PART_PREFIX) {
        return Err(StreamError::PathRejected(
            "Destination filename uses a reserved staging prefix",
        ));
    }
    Ok(valid)
}

/// Validates a relative POSIX-style path (single or multi-segment) inside an authorized root.
/// Rejects empty paths, backslashes, NUL/control/bidi characters, `.`/`..`, drive prefixes,
/// Windows reserved names, and oversized segments.
pub(crate) fn validate_relative_path(raw: &str) -> StreamResult<Vec<&str>> {
    if raw.is_empty()
        || raw.len() > MAX_REL_PATH_BYTES
        || has_unsafe_control_chars(raw)
        || raw.starts_with('/')
        || raw.ends_with('/')
        || raw.contains('\\')
    {
        return Err(StreamError::PathRejected("Relative path is invalid"));
    }
    let mut segments = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg.len() > MAX_FILENAME_UTF8_BYTES {
            return Err(StreamError::PathRejected(
                "Relative path segment is invalid",
            ));
        }
        validate_inbox_filename(seg)
            .map_err(|_| StreamError::PathRejected("Relative path segment is unsafe"))?;
        if seg.starts_with(STREAM_PART_PREFIX) {
            return Err(StreamError::PathRejected(
                "Relative path segment uses a reserved staging prefix",
            ));
        }
        segments.push(seg);
    }
    if segments.is_empty() {
        return Err(StreamError::PathRejected("Relative path is empty"));
    }
    Ok(segments)
}

/// Walks an existing relative file path inside `root` segment-by-segment without
/// following any symlink or reparse point, returning the canonical file path and
/// pre-open `lstat` metadata.
pub(crate) fn resolve_existing_file(
    root: &AuthorizedRoot,
    rel_path: &str,
) -> StreamResult<(PathBuf, EntryMetadata)> {
    root.verify_unchanged()?;
    let segments = validate_relative_path(rel_path)?;

    let mut current = root.canonical_path().to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        let meta = match lstat_entry(&current) {
            Ok(meta) => meta,
            Err(err) => return Err(map_open_io_error(&err, "stat source path")),
        };
        #[cfg(unix)]
        if meta.file_id.is_none_or(|(dev, _)| dev != root.dev()) {
            return Err(StreamError::PathRejected(
                "Source path crosses filesystem boundary",
            ));
        }
        let is_last = idx + 1 == segments.len();
        match meta.kind {
            EntryKind::Symlink => {
                return Err(StreamError::PathRejected(
                    "Refusing to traverse or read symlink or reparse point",
                ));
            }
            EntryKind::Directory if !is_last => {}
            EntryKind::Directory => return Err(TransferError::IsDirectory.into()),
            EntryKind::File if is_last => {
                let current_key = path_key(&current);
                if current_key == root.key() || !within_key(root.key(), &current_key) {
                    return Err(TransferError::OutsideProject.into());
                }
                let canonical = fs::canonicalize(&current)
                    .map_err(|err| map_open_io_error(&err, "canonicalize source file"))?;
                let canonical_key = path_key(&canonical);
                if canonical_key != current_key || !within_key(root.key(), &canonical_key) {
                    return Err(TransferError::RealpathMismatch.into());
                }
                return Ok((canonical, meta));
            }
            EntryKind::File => return Err(TransferError::NotFound.into()),
            EntryKind::Other => return Err(TransferError::NotFile.into()),
        }
    }
    Err(TransferError::NotFound.into())
}

/// Resolves an optional relative subdirectory inside `root`, rejecting any symlink,
/// reparse point, or escape. When `create_missing` is true, creates missing
/// intermediate directories strictly inside `root` and rolls back newly created
/// empty directories on failure.
pub(crate) fn resolve_or_create_subdir(
    root: &AuthorizedRoot,
    subpath: Option<&str>,
    create_missing: bool,
) -> StreamResult<(PathBuf, Option<(u64, u64)>)> {
    root.verify_unchanged()?;
    let Some(rel) = subpath.filter(|s| !s.is_empty()) else {
        return Ok((root.canonical_path().to_path_buf(), root.file_id()));
    };
    let segments = validate_relative_path(rel)?;
    let mut current = root.canonical_path().to_path_buf();
    let mut created: Vec<PathBuf> = Vec::new();

    let result = (|| -> StreamResult<(PathBuf, Option<(u64, u64)>)> {
        let mut last_id = root.file_id();
        for seg in segments {
            let next = current.join(seg);
            match lstat_entry(&next) {
                Ok(meta) => {
                    if meta.kind == EntryKind::Symlink {
                        return Err(StreamError::PathRejected(
                            "Refusing to traverse symlink or reparse directory",
                        ));
                    }
                    if meta.kind != EntryKind::Directory {
                        return Err(StreamError::PathRejected(
                            "Target subdirectory path is not a directory",
                        ));
                    }
                    last_id = meta.file_id;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound && create_missing => {
                    match fs::create_dir(&next) {
                        Ok(()) => created.push(next.clone()),
                        Err(e) if is_taken_io(&e) => {}
                        Err(e) => {
                            return Err(transfer_error_from_io(
                                &e,
                                "Failed to create target subdirectory",
                            )
                            .into());
                        }
                    }
                    let meta = lstat_entry(&next)
                        .map_err(|e| map_open_io_error(&e, "stat created subdirectory"))?;
                    if meta.kind != EntryKind::Directory {
                        return Err(StreamError::PathRejected(
                            "Created path is not a regular directory",
                        ));
                    }
                    last_id = meta.file_id;
                }
                Err(err) => return Err(map_open_io_error(&err, "stat target subdirectory")),
            }
            #[cfg(unix)]
            if last_id.is_none_or(|(dev, _)| dev != root.dev()) {
                return Err(StreamError::PathRejected(
                    "Target subdirectory crosses filesystem boundary",
                ));
            }
            let real = fs::canonicalize(&next)
                .map_err(|err| map_open_io_error(&err, "canonicalize target subdirectory"))?;
            let real_key = path_key(&real);
            let next_key = path_key(&next);
            if real_key != next_key || !within_key(root.key(), &real_key) {
                return Err(TransferError::OutsideProject.into());
            }
            current = real;
        }
        Ok((current, last_id))
    })();

    if result.is_err() {
        for dir in created.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
    result
}

pub(crate) fn verify_dir_unchanged(
    root: &AuthorizedRoot,
    dir: &Path,
    expected_id: Option<(u64, u64)>,
) -> StreamResult<()> {
    root.verify_unchanged()?;
    let meta = lstat_entry(dir).map_err(|err| map_open_io_error(&err, "verify target dir"))?;
    if meta.kind != EntryKind::Directory {
        return Err(StreamError::PathRejected(
            "Target directory is no longer a regular directory",
        ));
    }
    if expected_id.is_some() && meta.file_id != expected_id {
        return Err(StreamError::PathRejected(
            "Target directory identity changed",
        ));
    }
    let real = fs::canonicalize(dir)
        .map_err(|err| map_open_io_error(&err, "verify target dir canonical path"))?;
    let real_key = path_key(&real);
    if real_key != path_key(dir) || !within_key(root.key(), &real_key) {
        return Err(TransferError::OutsideProject.into());
    }
    Ok(())
}

/// Removes a staging file only if `lstat` confirms it is still the exact single-link
/// regular file created by this writer. Refuses to delete swapped or hardlinked entries.
pub(crate) fn safe_remove_owned_file(
    path: &Path,
    expected_file_id: (u64, u64),
) -> StreamResult<()> {
    let meta = match lstat_entry(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(transfer_error_from_io(&err, "Failed to verify staging file").into());
        }
    };
    if meta.kind != EntryKind::File
        || meta.file_id != Some(expected_file_id)
        || meta.nlink != Some(1)
    {
        return Err(TransferError::RealpathMismatch.into());
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(transfer_error_from_io(&err, "Failed to remove staging file").into()),
    }
}

pub(crate) fn os_error_code(err: &io::Error) -> &'static str {
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        match raw as u32 {
            2 | 3 | 15 => return "ENOENT",
            5 => return "EACCES",
            16 | 32 | 33 => return "EBUSY",
            39 | 112 => return "ENOSPC",
            80 | 183 => return "EEXIST",
            87 => return "EINVAL",
            267 => return "ENOTDIR",
            1921 => return "ELOOP",
            _ => {}
        }
    }
    #[cfg(unix)]
    if let Some(raw) = err.raw_os_error() {
        match raw {
            libc::ENOENT => return "ENOENT",
            libc::EACCES => return "EACCES",
            libc::EPERM => return "EPERM",
            libc::EEXIST => return "EEXIST",
            libc::EISDIR => return "EISDIR",
            libc::ENOTDIR => return "ENOTDIR",
            libc::ENOSPC => return "ENOSPC",
            libc::ELOOP => return "ELOOP",
            libc::EBUSY => return "EBUSY",
            libc::EINVAL => return "EINVAL",
            _ => {}
        }
    }
    match err.kind() {
        io::ErrorKind::NotFound => "ENOENT",
        io::ErrorKind::PermissionDenied => "EACCES",
        io::ErrorKind::AlreadyExists => "EEXIST",
        io::ErrorKind::InvalidInput => "EINVAL",
        io::ErrorKind::IsADirectory => "EISDIR",
        io::ErrorKind::NotADirectory => "ENOTDIR",
        io::ErrorKind::StorageFull => "ENOSPC",
        _ => "EIO",
    }
}

pub(crate) fn is_taken_io(err: &io::Error) -> bool {
    os_error_code(err) == "EEXIST" || err.kind() == io::ErrorKind::AlreadyExists
}

pub(crate) fn transfer_error_from_io(err: &io::Error, detail: &'static str) -> TransferError {
    TransferError::Io {
        code: os_error_code(err),
        detail,
    }
}

pub(crate) fn map_open_io_error(err: &io::Error, detail: &'static str) -> StreamError {
    match os_error_code(err) {
        "ENOENT" | "ENOTDIR" => TransferError::NotFound.into(),
        "EACCES" | "EPERM" => TransferError::Forbidden.into(),
        "EISDIR" => TransferError::IsDirectory.into(),
        "ELOOP" => StreamError::PathRejected("Refusing to follow symbolic link"),
        _ => transfer_error_from_io(err, detail).into(),
    }
}

#[cfg(unix)]
fn metadata_to_entry(meta: &fs::Metadata) -> EntryMetadata {
    use std::os::unix::fs::MetadataExt;
    let (modified, mtime_ms) = metadata_mtime_ms(meta);
    EntryMetadata {
        file_id: Some((meta.dev(), meta.ino())),
        nlink: Some(meta.nlink()),
        size: meta.size(),
        modified,
        mtime_ms,
        kind: entry_kind(meta),
    }
}

#[cfg(unix)]
pub(crate) fn lstat_entry(path: &Path) -> io::Result<EntryMetadata> {
    Ok(metadata_to_entry(&fs::symlink_metadata(path)?))
}

#[cfg(unix)]
pub(crate) fn fstat_entry(file: &File) -> io::Result<EntryMetadata> {
    Ok(metadata_to_entry(&file.metadata()?))
}

#[cfg(windows)]
fn windows_entry_from_handle(
    handle: windows_sys::Win32::Foundation::HANDLE,
    meta: &fs::Metadata,
) -> EntryMetadata {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let kind = entry_kind(meta);
    let (modified, mtime_ms) = metadata_mtime_ms(meta);
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is a live OS handle and `info` is valid writable storage.
    let have_info = unsafe { GetFileInformationByHandle(handle, &mut info) } != 0;
    if have_info {
        let combine = |hi: u32, lo: u32| ((hi as u64) << 32) | (lo as u64);
        let dev = info.dwVolumeSerialNumber as u64;
        let ino = combine(info.nFileIndexHigh, info.nFileIndexLow);
        let file_id = (dev != 0 || ino != 0).then_some((dev, ino));
        let nlink = (info.nNumberOfLinks > 0).then_some(info.nNumberOfLinks as u64);
        EntryMetadata {
            file_id,
            nlink,
            size: combine(info.nFileSizeHigh, info.nFileSizeLow),
            modified,
            mtime_ms,
            kind,
        }
    } else {
        EntryMetadata {
            file_id: None,
            nlink: None,
            size: meta.len(),
            modified,
            mtime_ms,
            kind,
        }
    }
}

#[cfg(windows)]
fn open_windows_query_handle(path: &Path) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

    for access in [FILE_READ_ATTRIBUTES, 0u32] {
        // SAFETY: `wide` is NUL-terminated UTF-16; handle is validated before wrapping.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                share,
                std::ptr::null(),
                OPEN_EXISTING,
                flags,
                std::ptr::null_mut(),
            )
        };
        if raw != INVALID_HANDLE_VALUE {
            // SAFETY: `raw` is a fresh valid handle owned by `OwnedHandle`.
            return Some(unsafe { OwnedHandle::from_raw_handle(raw) });
        }
    }
    None
}

#[cfg(windows)]
pub(crate) fn lstat_entry(path: &Path) -> io::Result<EntryMetadata> {
    use std::os::windows::io::AsRawHandle;
    let meta = fs::symlink_metadata(path)?;
    if let Some(owned) = open_windows_query_handle(path) {
        return Ok(windows_entry_from_handle(owned.as_raw_handle(), &meta));
    }
    let (modified, mtime_ms) = metadata_mtime_ms(&meta);
    Ok(EntryMetadata {
        file_id: None,
        nlink: None,
        size: meta.len(),
        modified,
        mtime_ms,
        kind: entry_kind(&meta),
    })
}

#[cfg(windows)]
pub(crate) fn fstat_entry(file: &File) -> io::Result<EntryMetadata> {
    use std::os::windows::io::AsRawHandle;
    let meta = file.metadata()?;
    Ok(windows_entry_from_handle(file.as_raw_handle(), &meta))
}

#[cfg(not(any(unix, windows)))]
fn fallback_entry(meta: &fs::Metadata) -> EntryMetadata {
    let (modified, mtime_ms) = metadata_mtime_ms(meta);
    EntryMetadata {
        file_id: None,
        nlink: None,
        size: meta.len(),
        modified,
        mtime_ms,
        kind: entry_kind(meta),
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn lstat_entry(path: &Path) -> io::Result<EntryMetadata> {
    Ok(fallback_entry(&fs::symlink_metadata(path)?))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn fstat_entry(file: &File) -> io::Result<EntryMetadata> {
    Ok(fallback_entry(&file.metadata()?))
}

pub(crate) fn open_exclusive_file(path: &Path, mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode & 0o7777);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

pub(crate) fn open_resolved_file(real: &Path, write: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(write);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(real)
}

pub(crate) fn close_file(file: File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::IntoRawFd;
        let fd = file.into_raw_fd();
        // SAFETY: `fd` is uniquely owned here after `into_raw_fd`.
        let rc = unsafe { libc::close(fd) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::IntoRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        let handle = file.into_raw_handle();
        // SAFETY: `handle` is uniquely owned here after `into_raw_handle`.
        let rc = unsafe { CloseHandle(handle) };
        if rc != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        drop(file);
        Ok(())
    }
}

/// Exclusive atomic rename that fails with `EEXIST` rather than overwriting an existing target.
#[cfg(windows)]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from_w = wide(from);
    let to_w = wide(to);
    // SAFETY: Both buffers are NUL-terminated UTF-16; flags == 0 forbids overwrite.
    if unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let from_c = CString::new(from.as_os_str().as_bytes())?;
    let to_c = CString::new(to.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from_c.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(from_c.as_ptr(), to_c.as_ptr(), libc::RENAME_EXCL) };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

pub(crate) fn read_once_at(file: &File, dst: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        loop {
            match file.read_at(dst, offset) {
                Ok(n) => return Ok(n),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        file.seek_read(dst, offset)
    }
    #[cfg(not(any(unix, windows)))]
    {
        use std::io::{Read, Seek, SeekFrom};
        let mut cloned = file.try_clone()?;
        cloned.seek(SeekFrom::Start(offset))?;
        loop {
            match cloned.read(dst) {
                Ok(n) => return Ok(n),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }
}

pub(crate) fn unique_hex_token(byte_len: usize) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut rand_bytes = [0u8; 16];
    let _ = getrandom::fill(&mut rand_bytes);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    let mut hasher = Sha256::new();
    hasher.update(pid.to_le_bytes());
    hasher.update(nanos.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(rand_bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(byte_len * 2);
    for byte in &digest[..byte_len.min(digest.len())] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
