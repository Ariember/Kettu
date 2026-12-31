//! Cross-platform filesystem primitives for native desktop `files` operations:
//! handle-backed metadata (`nlink`, `file_id`, `mode`), exclusive atomic rename,
//! positional I/O, symlink creation/removal without following, and local path validation.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::{is_bidi_control, is_symlink_or_reparse, is_windows_device_name};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct EntryMetadata {
    pub file_id: Option<(u64, u64)>,
    pub mode: u32,
    pub nlink: Option<u64>,
    pub size: u64,
    pub kind: EntryKind,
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

pub(super) fn is_taken_io(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::AlreadyExists {
        return true;
    }
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return matches!(raw as u32, 80 | 183);
    }
    #[cfg(unix)]
    if let Some(raw) = err.raw_os_error() {
        return raw == libc::EEXIST;
    }
    false
}

pub(super) fn is_rename_refused(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
    ) {
        return true;
    }
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return matches!(raw as u32, 5 | 16 | 32 | 33 | 108 | 170 | 1920);
    }
    #[cfg(unix)]
    if let Some(raw) = err.raw_os_error() {
        return matches!(raw, libc::EPERM | libc::EACCES | libc::EBUSY);
    }
    false
}

#[cfg(unix)]
fn is_chmod_unsupported(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(libc::EPERM | libc::ENOTSUP | libc::EOPNOTSUPP | libc::EINVAL | libc::ENOSYS)
    )
}

pub(super) fn is_dir_symlink(meta: &fs::Metadata) -> bool {
    if !is_symlink_or_reparse(meta) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        (meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(unix)]
fn metadata_to_entry(meta: &fs::Metadata) -> EntryMetadata {
    use std::os::unix::fs::MetadataExt;
    EntryMetadata {
        file_id: Some((meta.dev(), meta.ino())),
        mode: meta.mode(),
        nlink: Some(meta.nlink()),
        size: meta.size(),
        kind: entry_kind(meta),
    }
}

#[cfg(unix)]
pub(super) fn stat_entry(path: &Path) -> io::Result<EntryMetadata> {
    Ok(metadata_to_entry(&fs::metadata(path)?))
}

#[cfg(unix)]
pub(super) fn lstat_entry(path: &Path) -> io::Result<EntryMetadata> {
    Ok(metadata_to_entry(&fs::symlink_metadata(path)?))
}

#[cfg(unix)]
pub(super) fn fstat_entry(file: &File) -> io::Result<EntryMetadata> {
    Ok(metadata_to_entry(&file.metadata()?))
}

#[cfg(windows)]
fn windows_mode_from_attrs(kind: EntryKind, attrs: u32) -> u32 {
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_READONLY;
    let readonly = (attrs & FILE_ATTRIBUTE_READONLY) != 0;
    match kind {
        EntryKind::Directory => {
            if readonly {
                0o040555
            } else {
                0o040777
            }
        }
        EntryKind::Symlink => 0o120777,
        EntryKind::File => {
            if readonly {
                0o100444
            } else {
                0o100666
            }
        }
        EntryKind::Other => 0,
    }
}

#[cfg(windows)]
fn windows_entry_from_handle(
    handle: windows_sys::Win32::Foundation::HANDLE,
    meta: &fs::Metadata,
) -> EntryMetadata {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let kind = entry_kind(meta);
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is an open OS handle and `info` is valid writable storage.
    let have_info = unsafe { GetFileInformationByHandle(handle, &mut info) } != 0;
    if have_info {
        let combine = |hi: u32, lo: u32| ((hi as u64) << 32) | (lo as u64);
        let dev = info.dwVolumeSerialNumber as u64;
        let ino = combine(info.nFileIndexHigh, info.nFileIndexLow);
        let file_id = (dev != 0 || ino != 0).then_some((dev, ino));
        let nlink = (info.nNumberOfLinks > 0).then_some(info.nNumberOfLinks as u64);
        EntryMetadata {
            file_id,
            mode: windows_mode_from_attrs(kind, info.dwFileAttributes),
            nlink,
            size: combine(info.nFileSizeHigh, info.nFileSizeLow),
            kind,
        }
    } else {
        EntryMetadata {
            file_id: None,
            mode: windows_mode_from_attrs(kind, meta.file_attributes()),
            nlink: None,
            size: meta.len(),
            kind,
        }
    }
}

#[cfg(windows)]
fn open_windows_query_handle(
    path: &Path,
    follow: bool,
) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let flags = FILE_FLAG_BACKUP_SEMANTICS
        | if follow {
            0
        } else {
            FILE_FLAG_OPEN_REPARSE_POINT
        };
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
fn windows_stat_inner(path: &Path, follow: bool) -> io::Result<EntryMetadata> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::io::AsRawHandle;

    let meta = if follow {
        fs::metadata(path)?
    } else {
        fs::symlink_metadata(path)?
    };
    if let Some(owned) = open_windows_query_handle(path, follow) {
        return Ok(windows_entry_from_handle(owned.as_raw_handle(), &meta));
    }
    let kind = entry_kind(&meta);
    Ok(EntryMetadata {
        file_id: None,
        mode: windows_mode_from_attrs(kind, meta.file_attributes()),
        nlink: None,
        size: meta.len(),
        kind,
    })
}

#[cfg(windows)]
pub(super) fn stat_entry(path: &Path) -> io::Result<EntryMetadata> {
    windows_stat_inner(path, true)
}

#[cfg(windows)]
pub(super) fn lstat_entry(path: &Path) -> io::Result<EntryMetadata> {
    windows_stat_inner(path, false)
}

#[cfg(windows)]
pub(super) fn fstat_entry(file: &File) -> io::Result<EntryMetadata> {
    use std::os::windows::io::AsRawHandle;
    let meta = file.metadata()?;
    Ok(windows_entry_from_handle(file.as_raw_handle(), &meta))
}

#[cfg(not(any(unix, windows)))]
fn fallback_entry(meta: &fs::Metadata) -> EntryMetadata {
    EntryMetadata {
        file_id: None,
        mode: 0,
        nlink: None,
        size: meta.len(),
        kind: entry_kind(meta),
    }
}

#[cfg(not(any(unix, windows)))]
pub(super) fn stat_entry(path: &Path) -> io::Result<EntryMetadata> {
    Ok(fallback_entry(&fs::metadata(path)?))
}

#[cfg(not(any(unix, windows)))]
pub(super) fn lstat_entry(path: &Path) -> io::Result<EntryMetadata> {
    Ok(fallback_entry(&fs::symlink_metadata(path)?))
}

#[cfg(not(any(unix, windows)))]
pub(super) fn fstat_entry(file: &File) -> io::Result<EntryMetadata> {
    Ok(fallback_entry(&file.metadata()?))
}

/// Exclusive rename that fails with `AlreadyExists` rather than overwriting an existing target.
#[cfg(windows)]
pub(super) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from_w = wide(from);
    let to_w = wide(to);
    // SAFETY: Both buffers are NUL-terminated UTF-16; flags == 0 omits MOVEFILE_REPLACE_EXISTING.
    if unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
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
pub(super) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    if to.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

pub(super) fn open_exclusive_file(path: &Path, mode: u32) -> io::Result<File> {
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

pub(super) fn open_resolved_file(real: &Path, write: bool) -> io::Result<File> {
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

pub(super) fn close_file(file: File) -> io::Result<()> {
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

pub(super) fn read_once_at(file: &File, dst: &mut [u8], offset: u64) -> io::Result<usize> {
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

pub(super) fn read_bytes_at(file: &File, position: u64, length: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; length];
    let mut filled = 0usize;
    while filled < length {
        let n = read_once_at(file, &mut buf[filled..], position + filled as u64)?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(buf)
}

pub(super) fn write_once_at(file: &File, src: &[u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        loop {
            match file.write_at(src, offset) {
                Ok(n) => return Ok(n),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        file.seek_write(src, offset)
    }
    #[cfg(not(any(unix, windows)))]
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut cloned = file.try_clone()?;
        cloned.seek(SeekFrom::Start(offset))?;
        loop {
            match cloned.write(src) {
                Ok(n) => return Ok(n),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }
}

pub(super) fn preserve_file_mode_fd(file: &File, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let bits = mode & 0o7777;
        if bits == 0 {
            return Ok(());
        }
        // SAFETY: `file` owns a live descriptor.
        let rc = unsafe { libc::fchmod(file.as_raw_fd(), bits as libc::mode_t) };
        if rc == 0 {
            Ok(())
        } else {
            let err = io::Error::last_os_error();
            if is_chmod_unsupported(&err) {
                Ok(())
            } else {
                Err(err)
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (file, mode);
        Ok(())
    }
}

pub(super) fn set_dir_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bits = mode & 0o7777;
        if bits == 0 {
            return Ok(());
        }
        match fs::set_permissions(path, fs::Permissions::from_mode(bits)) {
            Ok(()) => Ok(()),
            Err(err) if is_chmod_unsupported(&err) => Ok(()),
            Err(err) => Err(err),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

pub(super) fn make_dir_writable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if let Ok(meta) = fs::symlink_metadata(path)
            && meta.is_dir()
        {
            let next_mode = (meta.mode() & 0o7777) | 0o700;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(next_mode));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

pub(super) fn check_posix_access(
    path: &Path,
    read: bool,
    write: bool,
    exec: bool,
) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        let mut mask = 0;
        if read {
            mask |= libc::R_OK;
        }
        if write {
            mask |= libc::W_OK;
        }
        if exec {
            mask |= libc::X_OK;
        }
        // SAFETY: `c_path` is a valid NUL-terminated path string.
        let rc = unsafe { libc::access(c_path.as_ptr(), mask) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, read, write, exec);
        Ok(())
    }
}

pub(super) fn create_symlink(
    target: &Path,
    dest: &Path,
    source_meta: &fs::Metadata,
) -> io::Result<()> {
    #[cfg(unix)]
    {
        let _ = source_meta;
        std::os::unix::fs::symlink(target, dest)
    }
    #[cfg(windows)]
    {
        if is_dir_symlink(source_meta) {
            std::os::windows::fs::symlink_dir(target, dest)
        } else {
            std::os::windows::fs::symlink_file(target, dest)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, dest, source_meta);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symlinks unsupported",
        ))
    }
}

pub(super) fn remove_path_no_follow(target: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if is_symlink_or_reparse(&meta) {
        if is_dir_symlink(&meta) {
            fs::remove_dir(target)
        } else {
            fs::remove_file(target)
        }
    } else if meta.is_dir() {
        fs::remove_dir_all(target)
    } else {
        fs::remove_file(target)
    }
}

pub(super) fn unique_hex_token(byte_len: usize) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut rand_bytes = [0u8; 8];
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

/// Validates and normalizes an absolute local path for `upload` (`localPath`),
/// matching `validateLocalActionPath` in `native/desktop/preview/live-file-actions.ts`.
pub(super) fn validate_local_action_path(raw: &str) -> Option<String> {
    if raw.is_empty() || super::utf16_len(raw) > 4_096 {
        return None;
    }
    if raw.chars().any(|c| c.is_control() || is_bidi_control(c)) {
        return None;
    }

    #[cfg(windows)]
    {
        let bytes = raw.as_bytes();
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || !matches!(bytes[2], b'\\' | b'/')
        {
            return None;
        }
        let drive = (bytes[0] as char).to_ascii_uppercase();
        let rest = raw[3..].trim_end_matches(['\\', '/']);
        if rest.is_empty() {
            return None;
        }
        let mut segments = Vec::new();
        for seg in rest.split(['\\', '/']) {
            if seg.is_empty()
                || seg == "."
                || seg == ".."
                || seg.ends_with(' ')
                || seg.ends_with('.')
                || seg
                    .chars()
                    .any(|c| matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
                || is_windows_device_name(seg)
            {
                return None;
            }
            segments.push(seg);
        }
        if segments.is_empty() {
            return None;
        }
        Some(format!("{drive}:\\{}", segments.join("\\")))
    }

    #[cfg(not(windows))]
    {
        if !raw.starts_with('/') || raw.starts_with("//") {
            return None;
        }
        let trimmed = raw.trim_end_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        let mut segments = Vec::new();
        for seg in trimmed[1..].split('/') {
            if seg.is_empty() || seg == "." || seg == ".." {
                return None;
            }
            segments.push(seg);
        }
        let first = *segments.first()?;
        if first == "dev" {
            return None;
        }
        #[cfg(target_os = "linux")]
        if first == "proc" || first == "sys" {
            return None;
        }
        Some(format!("/{}", segments.join("/")))
    }
}
