//! Bounded, symlink-safe filesystem helpers with compare-and-swap integrity checks.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

pub(super) const ERR_HOST_START_FAILED: &str = "host_start_failed";
pub(super) const ERR_INVALID_REQUEST: &str = "invalid_request";
pub(super) const ERR_REQUEST_FAILED: &str = "request_failed";
pub(super) const ERR_CONFLICT: &str = "conflict";

pub(super) const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
pub(super) const MAX_PATH_UTF16: usize = 32_768;

const ENV_USER_DATA: &str = "KETTU_USER_DATA";
const RESERVED_KETTU_DIR: &str = "Kettu";
const RESERVED_KETTU_DEV_DIR: &str = "Kettu Dev";

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

pub(super) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(super) fn read_reserved_user_data_env() -> Result<Option<PathBuf>, &'static str> {
    let Some(raw) = std::env::var_os(ENV_USER_DATA) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    if let Some(text) = raw.to_str() {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        return Ok(Some(PathBuf::from(trimmed)));
    }
    Ok(Some(PathBuf::from(raw)))
}

fn contains_nul(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().contains(&0)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().any(|unit| unit == 0)
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.to_str().is_none_or(|s| s.as_bytes().contains(&0))
    }
}

fn path_utf16_len(path: &Path) -> usize {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().count()
    }
    #[cfg(not(windows))]
    {
        path.as_os_str().len()
    }
}

fn has_parent_dir_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

fn is_reserved_profile_name(name: &OsStr) -> bool {
    let Some(s) = name.to_str() else {
        return false;
    };
    #[cfg(windows)]
    {
        s.eq_ignore_ascii_case(RESERVED_KETTU_DIR) || s.eq_ignore_ascii_case(RESERVED_KETTU_DEV_DIR)
    }
    #[cfg(not(windows))]
    {
        s == RESERVED_KETTU_DIR || s == RESERVED_KETTU_DEV_DIR
    }
}

#[cfg(windows)]
fn is_unsafe_windows_namespace(path: &Path) -> bool {
    let Some(raw) = path.to_str() else {
        return true;
    };
    let slashed = raw.replace('/', "\\");
    if slashed.starts_with("\\\\.\\") || slashed == "\\\\." || slashed == "\\\\?" {
        return true;
    }
    if let Some(rest) = slashed.strip_prefix("\\\\?\\") {
        let bytes = rest.as_bytes();
        let is_drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\';
        let is_unc = bytes.len() >= 5 && bytes[..4].eq_ignore_ascii_case(b"UNC\\");
        if !is_drive && !is_unc {
            return true;
        }
    }
    false
}

/// Normalizes a local filesystem path for exact/containment comparisons.
pub(super) fn path_key(value: &str, is_windows: bool) -> String {
    if is_windows {
        let mut s = value.replace('/', "\\");
        if let Some(rest) = s.strip_prefix("\\\\?\\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 4 && bytes[..4].eq_ignore_ascii_case(b"UNC\\") {
                s = format!("\\\\{}", &rest[4..]);
            } else if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && bytes[2] == b'\\'
            {
                s = rest.to_owned();
            }
        }
        while s.len() > 3 && s.ends_with('\\') {
            s.pop();
        }
        s.to_lowercase()
    } else {
        let mut s = value.to_owned();
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
        s
    }
}

fn same_or_inside_path(candidate: &Path, root: &Path) -> bool {
    let (Some(cs), Some(rs)) = (candidate.to_str(), root.to_str()) else {
        return false;
    };
    let is_windows = cfg!(windows);
    let ck = path_key(cs, is_windows);
    let rk = path_key(rs, is_windows);
    if ck == rk {
        return true;
    }
    let sep = if is_windows { '\\' } else { '/' };
    if rk.ends_with(sep) {
        ck.starts_with(&rk)
    } else {
        ck.len() > rk.len()
            && ck.starts_with(&rk)
            && ck.as_bytes().get(rk.len()) == Some(&(sep as u8))
    }
}

/// Validates that `profile` is a bounded, absolute, non-reserved directory
/// without symlink/reparse traversal on the profile root itself.
///
/// Returns `Ok(false)` when the profile directory does not exist yet.
pub(super) fn validate_profile_root(
    profile: &Path,
    reserved_user_data: Option<&Path>,
) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty()
        || contains_nul(profile)
        || path_utf16_len(profile) > MAX_PATH_UTF16
        || has_parent_dir_component(profile)
        || !profile.is_absolute()
    {
        return Err(ERR_HOST_START_FAILED);
    }

    #[cfg(windows)]
    if is_unsafe_windows_namespace(profile) {
        return Err(ERR_HOST_START_FAILED);
    }

    let Some(name) = profile.file_name() else {
        return Err(ERR_HOST_START_FAILED);
    };
    let Some(parent) = profile.parent() else {
        return Err(ERR_HOST_START_FAILED);
    };
    if parent == profile || is_reserved_profile_name(name) {
        return Err(ERR_HOST_START_FAILED);
    }

    if let Some(reserved) = reserved_user_data {
        if contains_nul(reserved) {
            return Err(ERR_HOST_START_FAILED);
        }
        let abs_reserved = if reserved.is_absolute() {
            reserved.to_path_buf()
        } else {
            let cwd = std::env::current_dir().map_err(|_| ERR_HOST_START_FAILED)?;
            cwd.join(reserved)
        };
        if same_or_inside_path(profile, &abs_reserved) {
            return Err(ERR_HOST_START_FAILED);
        }
        if let (Ok(real_profile), Ok(real_reserved)) =
            (fs::canonicalize(profile), fs::canonicalize(&abs_reserved))
            && same_or_inside_path(&real_profile, &real_reserved)
        {
            return Err(ERR_HOST_START_FAILED);
        }
    }

    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(ERR_HOST_START_FAILED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(ERR_HOST_START_FAILED),
    }
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
}

/// Walks `segments` beneath `profile`, rejecting symlinks and reparse points at
/// every step. Returns `Ok(None)` when any segment is missing.
pub(super) fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err(ERR_HOST_START_FAILED);
    }
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if !is_safe_segment(seg) {
            return Err(ERR_HOST_START_FAILED);
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(ERR_HOST_START_FAILED);
                }
                if is_last {
                    return Ok(Some((current, meta)));
                }
                if !meta.is_dir() {
                    return Err(ERR_HOST_START_FAILED);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(ERR_HOST_START_FAILED),
        }
    }
    Ok(None)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if is_symlink_or_reparse(lstat_meta) || !lstat_meta.is_file() {
        return Err(ERR_HOST_START_FAILED);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path).map_err(|_| ERR_HOST_START_FAILED)?;
    let opened_meta = file.metadata().map_err(|_| ERR_HOST_START_FAILED)?;
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.is_file() {
        return Err(ERR_HOST_START_FAILED);
    }
    Ok(file)
}

/// Reads a bounded regular file beneath `profile`, returning `Ok(None)` if absent.
pub(super) fn read_safe_bytes(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err(ERR_HOST_START_FAILED);
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(65_536));
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| ERR_HOST_START_FAILED)?;
    if buf.len() > max_bytes {
        return Err(ERR_HOST_START_FAILED);
    }
    Ok(Some(buf))
}

fn ensure_safe_state_dir(profile: &Path) -> Result<PathBuf, &'static str> {
    match probe_rel_entry(profile, &["state"])? {
        Some((path, meta)) => {
            if meta.is_dir() {
                Ok(path)
            } else {
                Err(ERR_HOST_START_FAILED)
            }
        }
        None => {
            let dir = profile.join("state");
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            builder.create(&dir).map_err(|_| ERR_REQUEST_FAILED)?;
            let meta = fs::symlink_metadata(&dir).map_err(|_| ERR_HOST_START_FAILED)?;
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(ERR_HOST_START_FAILED);
            }
            Ok(dir)
        }
    }
}

/// Atomically writes `bytes` to `<profile>/state/<name>` only if the on-disk
/// bytes still match `expected_original` (compare-and-swap integrity check).
pub(super) fn write_state_file_checked(
    profile: &Path,
    name: &str,
    expected_original: Option<&[u8]>,
    bytes: &[u8],
    max_bytes: usize,
) -> Result<(), &'static str> {
    if !is_safe_segment(name) || bytes.len() > max_bytes {
        return Err(ERR_REQUEST_FAILED);
    }
    let current = read_safe_bytes(profile, &["state", name], max_bytes)?;
    if current.as_deref() != expected_original {
        return Err(ERR_CONFLICT);
    }
    if expected_original == Some(bytes) {
        return Ok(());
    }
    let dir = ensure_safe_state_dir(profile)?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|_| ERR_REQUEST_FAILED)?;
    temp.write_all(bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| ERR_REQUEST_FAILED)?;
    let _ = temp
        .persist(dir.join(name))
        .map_err(|_| ERR_REQUEST_FAILED)?;
    Ok(())
}

/// Removes a regular file beneath `profile` only if its contents still match
/// `expected_original` and it is neither a symlink nor a reparse point.
pub(super) fn remove_file_checked(
    profile: &Path,
    segments: &[&str],
    expected_original: &[u8],
    max_bytes: usize,
) -> Result<(), &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Err(ERR_CONFLICT);
    };
    if !meta.is_file() {
        return Err(ERR_HOST_START_FAILED);
    }
    let current = read_safe_bytes(profile, segments, max_bytes)?;
    if current.as_deref() != Some(expected_original) {
        return Err(ERR_CONFLICT);
    }
    fs::remove_file(&path).map_err(|_| ERR_REQUEST_FAILED)?;
    Ok(())
}
