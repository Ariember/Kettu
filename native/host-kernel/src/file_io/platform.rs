//! Platform-specific filesystem metadata, positional I/O, permission checks,
//! symlink creation, macOS extended attributes, and Node-compatible errno mapping.

use std::fs::{self, File};
use std::io;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

impl EntryKind {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
            Self::Symlink => "symlink",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct EntryMetadata {
    /// `(dev, ino)` when reliably reported by the OS; `None` if unavailable.
    pub file_id: Option<(u64, u64)>,
    pub mode: u32,
    /// Hard-link count when reliably reported by the OS; `None` if unavailable so writers
    /// never mistake a multi-linked file for a single-link file.
    pub nlink: Option<u64>,
    pub size: u64,
    pub mtime_ms: f64,
    pub ctime_ms: f64,
    pub mtime_ns: i128,
    pub kind: EntryKind,
}

pub(crate) fn code_description(code: &'static str) -> &'static str {
    match code {
        "ENOENT" => "no such file or directory",
        "EACCES" => "permission denied",
        "EPERM" => "operation not permitted",
        "EISDIR" => "illegal operation on a directory",
        "ENOTDIR" => "not a directory",
        "EEXIST" => "file already exists",
        "EBUSY" => "resource busy or locked",
        "ELOOP" => "too many symbolic links encountered",
        "ENOSPC" => "no space left on device",
        "EROFS" => "read-only file system",
        "EXDEV" => "cross-device link not permitted",
        "ENAMETOOLONG" => "name too long",
        "EMFILE" => "too many open files",
        "ENFILE" => "file table overflow",
        "ENOMEM" => "not enough memory",
        "EINVAL" => "invalid argument",
        "EAGAIN" => "resource temporarily unavailable",
        "ENOTEMPTY" => "directory not empty",
        "EFBIG" => "file too large",
        "EDQUOT" => "disk quota exceeded",
        "ENXIO" => "no such device or address",
        "ENOTSUP" => "operation not supported on socket",
        "EOPNOTSUPP" => "operation not supported on socket",
        "ENOSYS" => "function not implemented",
        "EBADF" => "bad file descriptor",
        "EPIPE" => "broken pipe",
        "ESPIPE" => "invalid seek",
        "ABORT_ERR" => "The operation was aborted",
        _ => "i/o error",
    }
}

fn common_error_code(err: &io::Error) -> &'static str {
    match err.kind() {
        io::ErrorKind::NotFound => "ENOENT",
        io::ErrorKind::PermissionDenied => "EACCES",
        io::ErrorKind::AlreadyExists => "EEXIST",
        io::ErrorKind::InvalidInput => "EINVAL",
        io::ErrorKind::OutOfMemory => "ENOMEM",
        io::ErrorKind::WouldBlock => "EAGAIN",
        io::ErrorKind::NotADirectory => "ENOTDIR",
        io::ErrorKind::IsADirectory => "EISDIR",
        io::ErrorKind::ResourceBusy => "EBUSY",
        io::ErrorKind::Unsupported => "ENOTSUP",
        io::ErrorKind::BrokenPipe => "EPIPE",
        _ => "EIO",
    }
}

#[cfg(windows)]
pub(crate) fn os_error_code(err: &io::Error) -> &'static str {
    match err.raw_os_error() {
        Some(2 | 3 | 15) => "ENOENT",
        Some(4) => "EMFILE",
        Some(5 | 1920) => "EACCES",
        Some(6) => "EBADF",
        Some(8 | 14) => "ENOMEM",
        Some(16 | 32 | 33 | 108 | 170) => "EBUSY",
        Some(17) => "EXDEV",
        Some(19) => "EROFS",
        Some(39 | 112) => "ENOSPC",
        Some(50) => "ENOTSUP",
        Some(80 | 183) => "EEXIST",
        Some(87 | 123 | 161 | 4390) => "EINVAL",
        Some(109 | 232) => "EPIPE",
        Some(120) => "ENOSYS",
        Some(145) => "ENOTEMPTY",
        Some(206) => "ENAMETOOLONG",
        Some(223) => "EFBIG",
        Some(267) => "ENOTDIR",
        Some(1314) => "EPERM",
        Some(1921) => "ELOOP",
        _ => common_error_code(err),
    }
}

#[cfg(unix)]
pub(crate) fn os_error_code(err: &io::Error) -> &'static str {
    match err.raw_os_error() {
        Some(libc::ENOENT) => "ENOENT",
        Some(libc::EACCES) => "EACCES",
        Some(libc::EPERM) => "EPERM",
        Some(libc::EBADF) => "EBADF",
        Some(libc::EISDIR) => "EISDIR",
        Some(libc::ENOTDIR) => "ENOTDIR",
        Some(libc::EEXIST) => "EEXIST",
        Some(libc::EBUSY) => "EBUSY",
        Some(libc::ELOOP) => "ELOOP",
        Some(libc::ENOSPC) => "ENOSPC",
        Some(libc::EROFS) => "EROFS",
        Some(libc::EXDEV) => "EXDEV",
        Some(libc::ENAMETOOLONG) => "ENAMETOOLONG",
        Some(libc::EMFILE) => "EMFILE",
        Some(libc::ENFILE) => "ENFILE",
        Some(libc::ENOMEM) => "ENOMEM",
        Some(libc::EINVAL) => "EINVAL",
        Some(libc::EAGAIN) => "EAGAIN",
        Some(libc::ENOTEMPTY) => "ENOTEMPTY",
        Some(libc::EFBIG) => "EFBIG",
        Some(libc::EDQUOT) => "EDQUOT",
        Some(libc::ENXIO) => "ENXIO",
        Some(libc::ENOSYS) => "ENOSYS",
        Some(libc::EPIPE) => "EPIPE",
        Some(libc::ESPIPE) => "ESPIPE",
        Some(libc::EIO) => "EIO",
        Some(code) if code == libc::ENOTSUP || code == libc::EOPNOTSUPP => "ENOTSUP",
        _ => common_error_code(err),
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn os_error_code(err: &io::Error) -> &'static str {
    common_error_code(err)
}

pub(crate) fn is_gone_io(err: &io::Error) -> bool {
    matches!(os_error_code(err), "ENOENT" | "ENOTDIR")
}

pub(crate) fn is_taken_io(err: &io::Error) -> bool {
    os_error_code(err) == "EEXIST"
}

/// Prevent a concurrent creator from losing its data between the last stat and the move.
#[cfg(windows)]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from = wide(from);
    let to = wide(to);
    // Both paths are NUL-terminated. Omit MOVEFILE_REPLACE_EXISTING.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // Both C strings live until the synchronous syscall returns.
    #[cfg(target_os = "linux")]
    let status = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let status = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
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

/// Atomically publish a regular file without overwriting a concurrent writer.
#[cfg(windows)]
pub(crate) use rename_new as move_file_new;

#[cfg(not(windows))]
pub(crate) fn move_file_new(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    match rename_new(from, to) {
        Err(err)
            if matches!(
                os_error_code(&err),
                "ENOSYS" | "ENOTSUP" | "EOPNOTSUPP" | "EINVAL"
            ) => {}
        result => return result,
    }

    // Older file systems may not support an exclusive rename. A hard link
    // also publishes the complete file only if the name is still free.
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

pub(super) fn is_rename_refused(err: &io::Error) -> bool {
    matches!(os_error_code(err), "EPERM" | "EACCES" | "EBUSY")
}

pub(super) fn is_chmod_unsupported(err: &io::Error) -> bool {
    matches!(
        os_error_code(err),
        "EPERM" | "ENOTSUP" | "EOPNOTSUPP" | "EINVAL" | "ENOSYS"
    )
}

pub(super) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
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

#[cfg(unix)]
fn unix_timespec_ms(sec: i64, nsec: i64) -> f64 {
    (sec as f64) * 1000.0 + (nsec as f64) / 1_000_000.0
}

#[cfg(unix)]
fn metadata_to_entry(meta: &fs::Metadata) -> EntryMetadata {
    use std::os::unix::fs::MetadataExt;

    let mtime_ms = unix_timespec_ms(meta.mtime(), meta.mtime_nsec());
    let ctime_ms = unix_timespec_ms(meta.ctime(), meta.ctime_nsec());
    let mtime_ns = (meta.mtime() as i128) * 1_000_000_000 + (meta.mtime_nsec() as i128);

    EntryMetadata {
        file_id: Some((meta.dev(), meta.ino())),
        mode: meta.mode(),
        nlink: Some(meta.nlink()),
        size: meta.size(),
        mtime_ms,
        ctime_ms,
        mtime_ns,
        kind: entry_kind(meta),
    }
}

#[cfg(unix)]
pub(crate) fn stat_path(path: &Path) -> io::Result<EntryMetadata> {
    let meta = fs::metadata(path)?;
    Ok(metadata_to_entry(&meta))
}

#[cfg(unix)]
pub(crate) fn lstat_path(path: &Path) -> io::Result<EntryMetadata> {
    let meta = fs::symlink_metadata(path)?;
    Ok(metadata_to_entry(&meta))
}

#[cfg(unix)]
pub(crate) fn fstat_file(file: &File) -> io::Result<EntryMetadata> {
    let meta = file.metadata()?;
    Ok(metadata_to_entry(&meta))
}

#[cfg(windows)]
fn filetime_to_unix_timespec(ft: u64) -> (i64, i64, i128) {
    // Windows FILETIME ticks (100ns) between 1601-01-01 and 1970-01-01.
    const EPOCH_DIFF_100NS: i128 = 116_444_736_000_000_000;
    let unix_100ns = (ft as i128) - EPOCH_DIFF_100NS;
    let sec = unix_100ns.div_euclid(10_000_000) as i64;
    let nsec = (unix_100ns.rem_euclid(10_000_000) * 100) as i64;
    let total_ns = unix_100ns * 100;
    (sec, nsec, total_ns)
}

#[cfg(windows)]
fn filetime_ms(ft: u64) -> f64 {
    let (sec, nsec, _) = filetime_to_unix_timespec(ft);
    (sec as f64) * 1000.0 + (nsec as f64) / 1_000_000.0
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
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FileBasicInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };

    let kind = entry_kind(meta);
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is an open file/directory handle and `info` is valid writable storage.
    let have_info = unsafe { GetFileInformationByHandle(handle, &mut info) } != 0;

    let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is open and `basic` matches `FileBasicInfo` layout and size.
    let have_basic = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    } != 0;

    let (file_id, nlink, size, attrs, mtime_ft) = if have_info {
        let combine_u64 = |hi: u32, lo: u32| ((hi as u64) << 32) | (lo as u64);
        let dev = info.dwVolumeSerialNumber as u64;
        let ino = combine_u64(info.nFileIndexHigh, info.nFileIndexLow);
        let id = (dev != 0 || ino != 0).then_some((dev, ino));
        let links = (info.nNumberOfLinks > 0).then_some(info.nNumberOfLinks as u64);
        (
            id,
            links,
            combine_u64(info.nFileSizeHigh, info.nFileSizeLow),
            info.dwFileAttributes,
            combine_u64(
                info.ftLastWriteTime.dwHighDateTime,
                info.ftLastWriteTime.dwLowDateTime,
            ),
        )
    } else {
        (
            None,
            None,
            meta.len(),
            meta.file_attributes(),
            meta.last_write_time(),
        )
    };

    let ctime_ft = if have_basic && basic.ChangeTime > 0 {
        basic.ChangeTime as u64
    } else {
        mtime_ft
    };
    let (_, _, mtime_ns) = filetime_to_unix_timespec(mtime_ft);

    EntryMetadata {
        file_id,
        mode: windows_mode_from_attrs(kind, attrs),
        nlink,
        size,
        mtime_ms: filetime_ms(mtime_ft),
        ctime_ms: filetime_ms(ctime_ft),
        mtime_ns,
        kind,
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
        // SAFETY: `wide` is NUL-terminated UTF-16; returned handle is checked against INVALID_HANDLE_VALUE.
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

    // Do not assume `nlink = 1` when the handle query fails; leave `nlink` and `file_id` unknown.
    let kind = entry_kind(&meta);
    let mtime_ft = meta.last_write_time();
    let (_, _, mtime_ns) = filetime_to_unix_timespec(mtime_ft);
    Ok(EntryMetadata {
        file_id: None,
        mode: windows_mode_from_attrs(kind, meta.file_attributes()),
        nlink: None,
        size: meta.len(),
        mtime_ms: filetime_ms(mtime_ft),
        ctime_ms: filetime_ms(mtime_ft),
        mtime_ns,
        kind,
    })
}

#[cfg(windows)]
pub(crate) fn stat_path(path: &Path) -> io::Result<EntryMetadata> {
    windows_stat_inner(path, true)
}

#[cfg(windows)]
pub(crate) fn lstat_path(path: &Path) -> io::Result<EntryMetadata> {
    windows_stat_inner(path, false)
}

#[cfg(windows)]
pub(crate) fn fstat_file(file: &File) -> io::Result<EntryMetadata> {
    use std::os::windows::io::AsRawHandle;
    let meta = file.metadata()?;
    Ok(windows_entry_from_handle(file.as_raw_handle(), &meta))
}

#[cfg(not(any(unix, windows)))]
fn fallback_entry(meta: &fs::Metadata) -> EntryMetadata {
    use std::time::UNIX_EPOCH;
    let to_ms = |res: io::Result<std::time::SystemTime>| -> (f64, i128) {
        match res.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
            Some(dur) => (
                (dur.as_secs() as f64) * 1000.0 + (dur.subsec_nanos() as f64) / 1_000_000.0,
                (dur.as_secs() as i128) * 1_000_000_000 + (dur.subsec_nanos() as i128),
            ),
            None => (0.0, 0),
        }
    };
    let (mtime_ms, mtime_ns) = to_ms(meta.modified());
    EntryMetadata {
        file_id: None,
        mode: 0,
        nlink: None,
        size: meta.len(),
        mtime_ms,
        ctime_ms: mtime_ms,
        mtime_ns,
        kind: entry_kind(meta),
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn stat_path(path: &Path) -> io::Result<EntryMetadata> {
    Ok(fallback_entry(&fs::metadata(path)?))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn lstat_path(path: &Path) -> io::Result<EntryMetadata> {
    Ok(fallback_entry(&fs::symlink_metadata(path)?))
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn fstat_file(file: &File) -> io::Result<EntryMetadata> {
    Ok(fallback_entry(&file.metadata()?))
}

pub(crate) fn read_bytes_at(file: &File, position: u64, length: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; length];
    let mut filled = 0usize;
    while filled < length {
        let read = read_once_at(file, &mut buf[filled..], position + filled as u64)?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    buf.truncate(filled);
    Ok(buf)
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

pub(crate) fn write_once_at(file: &File, src: &[u8], offset: u64) -> io::Result<usize> {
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

pub(super) fn fchmod_raw(file: &File, bits: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: `file` owns a live descriptor.
        let rc = unsafe { libc::fchmod(file.as_raw_fd(), bits as libc::mode_t) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (file, bits);
        Ok(())
    }
}

pub(super) fn preserve_file_mode_with<F>(mode: u32, is_windows: bool, chmod_fn: F) -> io::Result<()>
where
    F: FnOnce(u32) -> io::Result<()>,
{
    if is_windows {
        return Ok(());
    }
    let bits = mode & 0o7777;
    if bits == 0 {
        return Ok(());
    }
    match chmod_fn(bits) {
        Ok(()) => Ok(()),
        Err(err) if is_chmod_unsupported(&err) => Ok(()),
        Err(err) => Err(err),
    }
}

pub(crate) fn preserve_file_mode_fd(file: &File, mode: u32, is_windows: bool) -> io::Result<()> {
    preserve_file_mode_with(mode, is_windows, |bits| fchmod_raw(file, bits))
}

pub(super) fn set_dir_mode(path: &Path, mode: u32, is_windows: bool) -> io::Result<()> {
    if is_windows {
        return Ok(());
    }
    let bits = mode & 0o7777;
    if bits == 0 {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match fs::set_permissions(path, fs::Permissions::from_mode(bits)) {
            Ok(()) => Ok(()),
            Err(err) if is_chmod_unsupported(&err) => Ok(()),
            Err(err) => Err(err),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

pub(super) fn make_dir_writable(path: &Path, is_windows: bool) {
    if is_windows {
        return;
    }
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
    is_windows: bool,
) -> io::Result<()> {
    if is_windows {
        return Ok(());
    }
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
            "symlinks are not supported on this platform",
        ))
    }
}

/// Checks whether a NUL-separated `listxattr` buffer contains any attribute that requires
/// migration onto a replacement temp file, excluding kernel-managed `com.apple.provenance`.
#[cfg(any(target_os = "macos", test))]
pub(super) fn has_preservable_xattr_in_nul_list(buf: &[u8]) -> bool {
    buf.split(|&b| b == 0)
        .any(|name| !name.is_empty() && name != b"com.apple.provenance")
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn is_xattr_unsupported_code(code: &str) -> bool {
    matches!(code, "ENOTSUP" | "EOPNOTSUPP" | "ENOSYS")
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn validate_cp_xattr_output(
    success: bool,
    status_desc: &str,
    stderr: &[u8],
) -> Result<(), String> {
    let stderr_str = String::from_utf8_lossy(stderr);
    let trimmed = stderr_str.trim();
    if !success {
        let detail = if trimmed.is_empty() {
            status_desc.to_string()
        } else {
            trimmed.to_string()
        };
        return Err(format!(
            "Unable to preserve macOS extended attributes before replacing file: {detail}"
        ));
    }
    if !trimmed.is_empty() {
        return Err(format!(
            "Unable to preserve macOS extended attributes before replacing file: macOS extended attributes copy reported a warning: {trimmed}"
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(super) fn has_preservable_macos_xattrs(path: &Path) -> Result<bool, String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        "Unable to inspect macOS extended attributes before replacing file: path contains NUL"
            .to_string()
    })?;

    for _ in 0..4 {
        // SAFETY: `c_path` is NUL-terminated; null buffer queries required byte length.
        let needed = unsafe {
            libc::listxattr(
                c_path.as_ptr(),
                std::ptr::null_mut(),
                0,
                libc::XATTR_NOFOLLOW,
            )
        };
        if needed < 0 {
            let err = io::Error::last_os_error();
            if is_xattr_unsupported_code(os_error_code(&err)) {
                return Ok(false);
            }
            return Err(format!(
                "Unable to inspect macOS extended attributes before replacing file: {err}"
            ));
        }
        if needed == 0 {
            return Ok(false);
        }
        let mut buf = vec![0u8; needed as usize];
        // SAFETY: `buf` provides `buf.len()` writable bytes.
        let read = unsafe {
            libc::listxattr(
                c_path.as_ptr(),
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                libc::XATTR_NOFOLLOW,
            )
        };
        if read < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            if is_xattr_unsupported_code(os_error_code(&err)) {
                return Ok(false);
            }
            return Err(format!(
                "Unable to inspect macOS extended attributes before replacing file: {err}"
            ));
        }
        return Ok(has_preservable_xattr_in_nul_list(&buf[..read as usize]));
    }

    Err(
        "Unable to inspect macOS extended attributes before replacing file: attribute list changed concurrently"
            .to_string(),
    )
}

#[cfg(not(target_os = "macos"))]
pub(super) fn has_preservable_macos_xattrs(_path: &Path) -> Result<bool, String> {
    Ok(false)
}

#[cfg(target_os = "macos")]
pub(super) fn copy_macos_xattrs(source: &Path, temp: &Path) -> Result<(), String> {
    use std::process::Command;

    let output = Command::new("/bin/cp")
        .arg("--")
        .arg(source)
        .arg(temp)
        .env("LC_ALL", "C")
        .output()
        .map_err(|err| {
            format!("Unable to preserve macOS extended attributes before replacing file: {err}")
        })?;
    validate_cp_xattr_output(
        output.status.success(),
        &format!("exit status {}", output.status),
        &output.stderr,
    )
}

#[cfg(not(target_os = "macos"))]
pub(super) fn copy_macos_xattrs(_source: &Path, _temp: &Path) -> Result<(), String> {
    Ok(())
}
