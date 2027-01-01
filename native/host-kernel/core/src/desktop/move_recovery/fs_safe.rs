use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::Duration;

use serde_json::Value;

pub(super) type ResultOf<T> = Result<T, &'static str>;

pub(super) const HOST_IS_WINDOWS: bool = cfg!(windows);
pub(super) const MAX_MARKER_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_SETTINGS_JSON_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_AUX_JSON_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_MEMORY_FILE_BYTES: usize = 4 * 1024 * 1024;

pub(super) const ERR_START: &str = "host_start_failed";
pub(super) const ERR_RESTRICTED: &str = "operation_restricted";
pub(super) const ERR_RECOVERY: &str = "recovery_required";
pub(super) const ERR_STORAGE: &str = "storage_unavailable";

pub(super) fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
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
    // SAFETY: `handle` is a valid open handle and `info` is stack-allocated writable memory.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) } != 0;
    ok.then_some(info.nNumberOfLinks)
}

#[cfg(windows)]
pub(super) fn windows_path_nlink(path: &Path) -> Option<u32> {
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
            // SAFETY: `raw` is a fresh valid handle owned by `OwnedHandle`.
            let owned = unsafe { OwnedHandle::from_raw_handle(raw) };
            return windows_handle_nlink(owned.as_raw_handle());
        }
    }
    None
}

pub(super) fn check_regular_single_link(path: &Path, meta: &Metadata) -> ResultOf<()> {
    if is_symlink_or_reparse(meta) || !meta.is_file() {
        return Err(ERR_RESTRICTED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(ERR_RESTRICTED);
        }
    }
    #[cfg(windows)]
    {
        if windows_path_nlink(path) != Some(1) {
            return Err(ERR_RESTRICTED);
        }
    }
    let _ = path;
    Ok(())
}

pub(super) fn has_control_char(value: &str) -> bool {
    value.chars().any(|c| c.is_control())
}

pub(super) fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

pub(super) fn is_safe_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.contains('/')
        && !seg.contains('\\')
        && !seg.contains('\0')
        && !has_control_char(seg)
}

/// Validates `profile` without mutating disk. Returns `Ok(false)` if absent.
pub(super) fn validate_profile_root(profile: &Path) -> ResultOf<bool> {
    if profile.as_os_str().is_empty() {
        return Err(ERR_START);
    }
    if profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err(ERR_START);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(ERR_START);
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(ERR_START),
    }
}

/// Walks `segments` beneath `profile`, rejecting any symlink or reparse point at every step.
pub(super) fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> ResultOf<Option<(PathBuf, Metadata)>> {
    if segments.is_empty() {
        return Err(ERR_START);
    }
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if !is_safe_segment(seg) {
            return Err(ERR_RESTRICTED);
        }
        current.push(seg);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(ERR_RESTRICTED);
                }
                if idx + 1 < segments.len() {
                    if !meta.is_dir() {
                        return Err(ERR_RESTRICTED);
                    }
                } else {
                    return Ok(Some((current, meta)));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(ERR_STORAGE),
        }
    }
    Ok(None)
}

/// Opens a regular single-link file without following symlinks and verifies post-open metadata.
pub(super) fn open_safe_regular_file(path: &Path, expected_meta: &Metadata) -> ResultOf<File> {
    check_regular_single_link(path, expected_meta)?;
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path).map_err(|_| ERR_STORAGE)?;
    let opened_meta = file.metadata().map_err(|_| ERR_STORAGE)?;
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.is_file() {
        return Err(ERR_RESTRICTED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.nlink() != 1
            || opened_meta.dev() != expected_meta.dev()
            || opened_meta.ino() != expected_meta.ino()
        {
            return Err(ERR_RESTRICTED);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if windows_handle_nlink(file.as_raw_handle()) != Some(1) {
            return Err(ERR_RESTRICTED);
        }
    }
    Ok(file)
}

pub(super) fn read_safe_bytes(path: &Path, limit: usize) -> ResultOf<Vec<u8>> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            ERR_RECOVERY
        } else {
            ERR_STORAGE
        }
    })?;
    if meta.len() > limit as u64 {
        return Err(ERR_RECOVERY);
    }
    let file = open_safe_regular_file(path, &meta)?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| ERR_STORAGE)?;
    if buf.len() > limit {
        return Err(ERR_RECOVERY);
    }
    Ok(buf)
}

pub(super) fn read_safe_string(path: &Path, limit: usize) -> ResultOf<String> {
    let bytes = read_safe_bytes(path, limit)?;
    String::from_utf8(bytes).map_err(|_| ERR_RECOVERY)
}

pub(super) fn read_safe_json_with_style(
    path: &Path,
    limit: usize,
) -> ResultOf<(Value, bool, bool)> {
    let text = read_safe_string(path, limit)?;
    let trimmed = text.trim_start();
    let pretty = trimmed.starts_with("{\n")
        || trimmed.starts_with("{\r\n")
        || trimmed.starts_with("[\n")
        || trimmed.starts_with("[\r\n");
    let trailing_newline = text.ends_with('\n');
    let value: Value = serde_json::from_str(&text).map_err(|_| ERR_RECOVERY)?;
    Ok((value, pretty, trailing_newline))
}

pub(super) fn read_optional_json(
    profile: &Path,
    segments: &[&str],
    limit: usize,
) -> ResultOf<Option<Value>> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if meta.len() > limit as u64 {
        return Err(ERR_RECOVERY);
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut text = String::with_capacity(meta.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| ERR_STORAGE)?;
    if text.len() > limit {
        return Err(ERR_RECOVERY);
    }
    let value: Value = serde_json::from_str(&text).map_err(|_| ERR_RECOVERY)?;
    Ok(Some(value))
}

pub(super) fn serialize_json_like(
    value: &Value,
    pretty: bool,
    trailing_newline: bool,
) -> ResultOf<Vec<u8>> {
    let mut bytes = if pretty {
        serde_json::to_vec_pretty(value).map_err(|_| ERR_STORAGE)?
    } else {
        serde_json::to_vec(value).map_err(|_| ERR_STORAGE)?
    };
    if trailing_newline {
        bytes.push(b'\n');
    }
    Ok(bytes)
}

pub(super) fn sorted_dir_names(dir: &Path) -> ResultOf<Vec<String>> {
    match fs::read_dir(dir) {
        Ok(entries) => {
            let mut names = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|_| ERR_STORAGE)?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| ERR_RESTRICTED)?;
                names.push(name);
            }
            names.sort();
            Ok(names)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(ERR_STORAGE),
    }
}

pub(super) fn sync_dir_path(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let _ = dir;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let file = File::open(dir)?;
        file.sync_all()
    }
}

fn is_retryable_rename(err: &io::Error) -> bool {
    if err.kind() == ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(5 | 32 | 33)) {
        return true;
    }
    #[cfg(unix)]
    if matches!(
        err.raw_os_error(),
        Some(libc::EACCES | libc::EPERM | libc::EBUSY)
    ) {
        return true;
    }
    false
}

pub(super) fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    for attempt in 0..5u64 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if attempt < 4 && is_retryable_rename(&err) => {
                thread::sleep(Duration::from_millis(50 * (attempt + 1)));
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other("rename_failed"))
}

pub(super) fn is_exdev(err: &io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::EXDEV)
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(17) // ERROR_NOT_SAME_DEVICE
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = err;
        false
    }
}

/// Writes `bytes` to a sibling temp file, fsyncs, renames over `dest`, and syncs the parent dir.
pub(super) fn write_atomic_checked(dest: &Path, bytes: &[u8]) -> ResultOf<()> {
    let dir = dest.parent().ok_or(ERR_RESTRICTED)?;
    let dir_meta = fs::symlink_metadata(dir).map_err(|_| ERR_STORAGE)?;
    if is_symlink_or_reparse(&dir_meta) || !dir_meta.is_dir() {
        return Err(ERR_RESTRICTED);
    }
    match fs::symlink_metadata(dest) {
        Ok(meta) => check_regular_single_link(dest, &meta)?,
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err(ERR_STORAGE),
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| ERR_STORAGE)?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| ERR_STORAGE)?;
    tmp.persist(dest).map_err(|_| ERR_STORAGE)?;
    sync_dir_path(dir).map_err(|_| ERR_STORAGE)?;
    Ok(())
}

/// Copies a regular file to `dest` (creating `dest` exclusively), preserving timestamps when
/// supported, and fsyncs `dest`.
pub(super) fn copy_regular_new_and_sync(src: &Path, dest: &Path) -> ResultOf<()> {
    let src_meta = fs::symlink_metadata(src).map_err(|_| ERR_STORAGE)?;
    let mut reader = open_safe_regular_file(src, &src_meta)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut writer = opts.open(dest).map_err(|_| ERR_STORAGE)?;
    io::copy(&mut reader, &mut writer).map_err(|_| ERR_STORAGE)?;
    if let Ok(modified) = src_meta.modified() {
        let _ = writer.set_modified(modified);
    }
    writer.sync_all().map_err(|_| ERR_STORAGE)?;
    Ok(())
}

pub(super) fn write_new_and_sync(dest: &Path, bytes: &[u8]) -> ResultOf<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut writer = opts.open(dest).map_err(|_| ERR_STORAGE)?;
    writer
        .write_all(bytes)
        .and_then(|_| writer.sync_all())
        .map_err(|_| ERR_STORAGE)?;
    Ok(())
}

pub(super) fn ensure_safe_subdir(parent: &Path, child: &str) -> ResultOf<PathBuf> {
    if !is_safe_segment(child) {
        return Err(ERR_RESTRICTED);
    }
    let parent_meta = fs::symlink_metadata(parent).map_err(|_| ERR_STORAGE)?;
    if is_symlink_or_reparse(&parent_meta) || !parent_meta.is_dir() {
        return Err(ERR_RESTRICTED);
    }
    let target = parent.join(child);
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(ERR_RESTRICTED);
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::create_dir(&target).map_err(|_| ERR_STORAGE)?;
        }
        Err(_) => return Err(ERR_STORAGE),
    }
    Ok(target)
}

pub(super) fn strip_windows_prefix(value: &str) -> String {
    let slashed = value.replace('/', "\\");
    if slashed.len() >= 8 && slashed.as_bytes()[..8].eq_ignore_ascii_case(br"\\?\UNC\") {
        return format!(r"\\{}", &slashed[8..]);
    }
    if let Some(rest) = slashed.strip_prefix(r"\\?\") {
        return rest.to_owned();
    }
    slashed
}

pub(super) fn canonical_existing_dir(raw: &str) -> Option<String> {
    let real = fs::canonicalize(raw).ok()?;
    let meta = fs::metadata(&real).ok()?;
    if !meta.is_dir() {
        return None;
    }
    let text = real.to_str()?;
    let cleaned = if HOST_IS_WINDOWS {
        strip_windows_prefix(text)
    } else {
        text.to_owned()
    };
    if has_control_char(&cleaned) {
        return None;
    }
    Some(cleaned)
}

pub(super) fn canonical_profile_root(profile: &Path) -> ResultOf<PathBuf> {
    let real = fs::canonicalize(profile).map_err(|_| ERR_START)?;
    let meta = fs::metadata(&real).map_err(|_| ERR_START)?;
    if !meta.is_dir() {
        return Err(ERR_START);
    }
    #[cfg(windows)]
    {
        let text = real.to_str().ok_or(ERR_START)?;
        Ok(PathBuf::from(strip_windows_prefix(text)))
    }
    #[cfg(not(windows))]
    {
        Ok(real)
    }
}

pub(super) fn free_disk_bytes(folder: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let mut wide: Vec<u16> = folder.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut avail: u64 = 0;
        // SAFETY: `wide` is NUL-terminated UTF-16 and `avail` is valid stack storage.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut avail,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(avail)
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(folder.as_os_str().as_bytes()).ok()?;
        // SAFETY: `stat` is zero-initialized POD and `c_path` is a valid NUL-terminated path.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
        if rc != 0 {
            return None;
        }
        let unit = if stat.f_frsize != 0 {
            stat.f_frsize as u64
        } else {
            stat.f_bsize as u64
        };
        Some((stat.f_bavail as u64).saturating_mul(unit))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = folder;
        None
    }
}

/// True only when `folder` can be confirmed absent on a mounted, readable filesystem.
pub(super) fn folder_gone(folder: &str) -> bool {
    let probe = |p: &Path| -> Result<Option<Metadata>, ()> {
        match fs::metadata(p) {
            Ok(meta) => Ok(Some(meta)),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                match fs::symlink_metadata(p) {
                    Ok(_) => Err(()),
                    Err(e2)
                        if matches!(e2.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
                    {
                        Ok(None)
                    }
                    Err(_) => Err(()),
                }
            }
            Err(_) => Err(()),
        }
    };

    let target = Path::new(folder);
    match probe(target) {
        Ok(Some(meta)) => return !meta.is_dir(),
        Err(()) => return false,
        Ok(None) => {}
    }

    let mut above = target.to_path_buf();
    let found_meta = loop {
        let Some(parent) = above.parent() else {
            return false;
        };
        if parent == above {
            return false;
        }
        above = parent.to_path_buf();
        match probe(&above) {
            Ok(Some(meta)) => break meta,
            Ok(None) => continue,
            Err(()) => return false,
        }
    };

    if !found_meta.is_dir() {
        return true;
    }
    if fs::read_dir(&above).is_err() {
        return false;
    }
    if HOST_IS_WINDOWS {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if above == Path::new("/") {
            return false;
        }
        if let Some(above_str) = above.to_str() {
            if let Some(rest) = folder.strip_prefix("/Users/")
                && let Some((user, tail)) = rest.split_once('/')
                && tail.starts_with("Library/CloudStorage/")
                && above_str == format!("/Users/{user}/Library/CloudStorage")
            {
                return false;
            }
            let mount_prefixes = ["/Volumes", "/mnt", "/media", "/run/media", "/net"];
            for prefix in mount_prefixes {
                if folder.starts_with(&format!("{prefix}/")) {
                    return match probe(Path::new(prefix)) {
                        Ok(Some(root)) => root.dev() != found_meta.dev(),
                        _ => false,
                    };
                }
            }
            if let Some(rest) = folder.strip_prefix("/run/user/")
                && let Some((uid, tail)) = rest.split_once('/')
                && uid.bytes().all(|b| b.is_ascii_digit())
                && tail.starts_with("gvfs/")
            {
                let mount_root = format!("/run/user/{uid}/gvfs");
                return match probe(Path::new(&mount_root)) {
                    Ok(Some(root)) => root.dev() != found_meta.dev(),
                    _ => false,
                };
            }
        }
        true
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(super) fn has_parent_dir_component(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}
