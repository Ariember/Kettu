//! Safe profile path validation, symlink/reparse/hardlink rejection, bounded reads,
//! SHA-256 file hashing, and atomic file/directory installation under `<profile>/native-plugins`.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
use std::thread;
#[cfg(windows)]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::parse::{OPERATION_RESTRICTED, REQUEST_FAILED};

pub(super) const MAX_SMALL_JSON_BYTES: u64 = 2 * 1024 * 1024;
#[cfg(windows)]
const RENAME_RETRIES: u32 = 5;
#[cfg(windows)]
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);
const REPLACED_SUFFIX: &str = ".replaced";

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PathKind {
    Dir,
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SafePathStatus {
    Ok,
    Missing,
    Unsafe,
}

#[derive(Debug)]
pub(super) enum JsonRead {
    Missing,
    Ok(Value),
    Invalid,
}

pub(super) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub(super) fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

#[cfg(windows)]
fn windows_handle_nlink(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is a valid open handle and `info` is writable stack memory.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) } != 0;
    ok.then_some(info.nNumberOfLinks)
}

#[cfg(windows)]
fn windows_path_nlink(path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    for access in [FILE_READ_ATTRIBUTES, 0u32] {
        // SAFETY: `wide` is NUL-terminated UTF-16; returned handle is checked before wrapping.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                share,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if raw != INVALID_HANDLE_VALUE {
            // SAFETY: `raw` is a valid handle owned exclusively by `owned`.
            let owned = unsafe { OwnedHandle::from_raw_handle(raw) };
            return windows_handle_nlink(owned.as_raw_handle());
        }
    }
    None
}

fn is_single_link_regular_file(path: &Path, meta: &Metadata) -> bool {
    if is_symlink_or_reparse(meta) || !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return false;
        }
    }
    #[cfg(windows)]
    {
        if windows_path_nlink(path) != Some(1) {
            return false;
        }
    }
    let _ = path;
    true
}

/// Validates that `profile` is an absolute path without NUL or control characters and
/// is not a symlink or reparse point.
pub(super) fn validate_profile_root(profile: &Path) -> Result<(), &'static str> {
    let Some(text) = profile.to_str() else {
        return Err(OPERATION_RESTRICTED);
    };
    if text.is_empty()
        || !profile.is_absolute()
        || text.contains('\0')
        || text.chars().any(char::is_control)
    {
        return Err(OPERATION_RESTRICTED);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(OPERATION_RESTRICTED),
    }
}

/// Rejects symlinks, junctions/reparse points, and multi-link hardlinks under `native-plugins`.
pub(super) fn check_safe_path(path: &Path, kind: PathKind) -> SafePathStatus {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return SafePathStatus::Unsafe;
            }
            match kind {
                PathKind::Dir => {
                    if meta.is_dir() {
                        SafePathStatus::Ok
                    } else {
                        SafePathStatus::Unsafe
                    }
                }
                PathKind::File => {
                    if is_single_link_regular_file(path, &meta) {
                        SafePathStatus::Ok
                    } else {
                        SafePathStatus::Unsafe
                    }
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => SafePathStatus::Missing,
        Err(_) => SafePathStatus::Unsafe,
    }
}

/// Lexically normalizes a path without hitting the filesystem and checks whether `child`
/// stays strictly inside `parent`.
pub(super) fn is_inside(child: &Path, parent: &Path) -> bool {
    let norm_child = normalize_lexical(child);
    let norm_parent = normalize_lexical(parent);
    if cfg!(windows) {
        let c = norm_child.to_string_lossy().to_ascii_lowercase();
        let p = norm_parent.to_string_lossy().to_ascii_lowercase();
        let p_trimmed = p.trim_end_matches(['\\', '/']);
        if c == p_trimmed {
            return false;
        }
        c.starts_with(p_trimmed) && matches!(c.as_bytes().get(p_trimmed.len()), Some(b'\\' | b'/'))
    } else {
        norm_child != norm_parent && norm_child.starts_with(&norm_parent)
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(super) fn tmp_sibling(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn open_regular_readonly(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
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
    options.open(path)
}

/// Reads a regular single-link file up to `max_bytes`, failing if larger or unsafe.
pub(super) fn read_bounded_file(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let file = open_regular_readonly(path)?;
    let meta = file.metadata()?;
    if !is_single_link_regular_file(path, &meta) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
    }
    let mut buf = Vec::with_capacity(meta.len().min(65_536) as usize);
    file.take(max_bytes + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
    }
    Ok(buf)
}

/// Reads and parses a small JSON file without following symlinks or creating files.
pub(super) fn read_json_file(path: &Path) -> JsonRead {
    match check_safe_path(path, PathKind::File) {
        SafePathStatus::Missing => return JsonRead::Missing,
        SafePathStatus::Unsafe => return JsonRead::Invalid,
        SafePathStatus::Ok => {}
    }
    let Ok(bytes) = read_bounded_file(path, MAX_SMALL_JSON_BYTES) else {
        return JsonRead::Invalid;
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => JsonRead::Ok(value),
        Err(_) => JsonRead::Invalid,
    }
}

/// Computes lowercase hex SHA-256 and exact byte count of a verified regular file.
pub(super) fn hash_file_sha256(path: &Path, max_bytes: u64) -> io::Result<(String, u64)> {
    let mut file = open_regular_readonly(path)?;
    let meta = file.metadata()?;
    if !is_single_link_regular_file(path, &meta) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
    }
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
        }
        hasher.update(&buf[..n]);
    }
    Ok((hex_lower(&hasher.finalize()), total))
}

pub(super) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn random_hex(len_bytes: usize) -> Result<String, &'static str> {
    let mut bytes = vec![0u8; len_bytes];
    getrandom::fill(&mut bytes).map_err(|_| REQUEST_FAILED)?;
    Ok(hex_lower(&bytes))
}

fn create_private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn rename_with_retries(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let mut last_err = None;
        for attempt in 0..RENAME_RETRIES {
            match fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(err) => {
                    let retryable = matches!(
                        err.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
                    ) || matches!(err.raw_os_error(), Some(5 | 32 | 183));
                    if retryable && attempt + 1 < RENAME_RETRIES {
                        last_err = Some(err);
                        thread::sleep(RENAME_RETRY_BASE * (attempt + 1));
                        continue;
                    }
                    return Err(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::other("rename failed")))
    }
    #[cfg(not(windows))]
    {
        fs::rename(from, to)
    }
}

/// Atomically writes `bytes` to `target` using a unique sibling temporary file,
/// rejecting symlinks/reparse points/hardlinks on the target, parent, and `.tmp` sibling.
pub(super) fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let parent = target.parent().ok_or(OPERATION_RESTRICTED)?;
    if check_safe_path(parent, PathKind::Dir) == SafePathStatus::Unsafe {
        return Err(OPERATION_RESTRICTED);
    }
    if check_safe_path(target, PathKind::File) == SafePathStatus::Unsafe {
        return Err(OPERATION_RESTRICTED);
    }
    if check_safe_path(&tmp_sibling(target), PathKind::File) == SafePathStatus::Unsafe {
        return Err(OPERATION_RESTRICTED);
    }
    fs::create_dir_all(parent).map_err(|_| REQUEST_FAILED)?;
    if check_safe_path(parent, PathKind::Dir) != SafePathStatus::Ok {
        return Err(OPERATION_RESTRICTED);
    }

    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let rand = random_hex(6)?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(OPERATION_RESTRICTED)?;
    let tmp_path = parent.join(format!(".{file_name}.{seq}.{rand}.tmp"));

    let mut file = create_private_file(&tmp_path).map_err(|_| REQUEST_FAILED)?;
    let write_res = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(REQUEST_FAILED);
    }

    #[cfg(windows)]
    {
        // Replace existing target safely on Windows via remove + rename retries.
        if check_safe_path(target, PathKind::File) == SafePathStatus::Ok {
            let backup = parent.join(format!(".{file_name}.{seq}.{rand}.bak"));
            if rename_with_retries(target, &backup).is_ok() {
                match rename_with_retries(&tmp_path, target) {
                    Ok(()) => {
                        let _ = fs::remove_file(&backup);
                        return Ok(());
                    }
                    Err(_) => {
                        let _ = rename_with_retries(&backup, target);
                        let _ = fs::remove_file(&tmp_path);
                        return Err(REQUEST_FAILED);
                    }
                }
            }
        }
    }

    if rename_with_retries(&tmp_path, target).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(REQUEST_FAILED);
    }
    Ok(())
}

/// Atomically replaces `target_dir` with `staging_dir`, restoring any prior `target_dir`
/// if moving `staging_dir` into place fails.
pub(super) fn replace_dir_atomic(
    staging_dir: &Path,
    target_dir: &Path,
) -> Result<(), &'static str> {
    let parent = target_dir.parent().ok_or(OPERATION_RESTRICTED)?;
    fs::create_dir_all(parent).map_err(|_| REQUEST_FAILED)?;
    if check_safe_path(parent, PathKind::Dir) != SafePathStatus::Ok {
        return Err(OPERATION_RESTRICTED);
    }
    let existing = check_safe_path(target_dir, PathKind::Dir);
    if existing == SafePathStatus::Unsafe {
        return Err(OPERATION_RESTRICTED);
    }

    let backup_dir = if existing == SafePathStatus::Ok {
        let name = target_dir
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(OPERATION_RESTRICTED)?;
        let rand = random_hex(4)?;
        let backup = parent.join(format!("{name}.{rand}{REPLACED_SUFFIX}"));
        rename_with_retries(target_dir, &backup).map_err(|_| REQUEST_FAILED)?;
        Some(backup)
    } else {
        None
    };

    if rename_with_retries(staging_dir, target_dir).is_err() {
        if let Some(backup) = backup_dir {
            let _ = rename_with_retries(&backup, target_dir);
        }
        return Err(REQUEST_FAILED);
    }

    if let Some(backup) = backup_dir {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

/// Removes stale version directories under `plugin_dir`, keeping `keep_versions` and
/// preserving dotfiles such as `.signed-manifest.json`.
pub(super) fn prune_old_versions(plugin_dir: &Path, keep_versions: &[&str]) {
    let Ok(entries) = fs::read_dir(plugin_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') {
            continue;
        }
        let version = name_str
            .strip_suffix(REPLACED_SUFFIX)
            .and_then(|stem| stem.rsplit_once('.').map(|(v, _)| v))
            .unwrap_or(name_str);
        if keep_versions.contains(&version) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}
