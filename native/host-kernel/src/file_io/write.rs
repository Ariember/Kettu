//! Atomic writes, hardlink in-place writes with bounded backup/rollback,
//! POSIX mode & macOS xattr preservation, file/folder creation, `save`, and `upload`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::platform::{
    EntryKind, copy_macos_xattrs, create_symlink, fchmod_raw, fstat_file,
    has_preservable_macos_xattrs, is_rename_refused, is_symlink_or_reparse, is_taken_io,
    lstat_path, preserve_file_mode_with, read_bytes_at, stat_path, write_once_at,
};
use super::read::{
    ensure_regular_file, file_stamp_sync, matches_version_sync, open_resolved_file, sha256_hex,
};
use super::{
    FileIoError, FileIoResult, NativeFileStamp, NativeWriteTextResult, PlatformKind,
    canonicalize_strip, editable_relative, folder_of, lock_key, make_folders_with_tracking,
    name_of, real_folder, remove_empty_folders, resolve_confined, within_paths,
};
use crate::host_paths::join_path;

const BACKUP_CHUNK_BYTES: usize = 64 * 1024;
const MAX_UPLOAD_DEPTH: usize = 256;

struct InPlaceBackup {
    bytes: Vec<u8>,
    complete: bool,
}

/// Low-level operations on an open file used during hardlink in-place overwrites.
/// Production uses [`RealInPlaceFile`]; tests wrap it to inject short writes and I/O faults.
pub(crate) trait InPlaceFileOps {
    fn file_len(&mut self) -> io::Result<u64>;
    fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Vec<u8>>;
    fn write_once(&mut self, offset: u64, data: &[u8]) -> io::Result<usize>;
    fn truncate(&mut self, len: u64) -> io::Result<()>;
    fn sync_all(&mut self) -> io::Result<()>;
}

struct RealInPlaceFile<'a>(&'a File);

impl InPlaceFileOps for RealInPlaceFile<'_> {
    fn file_len(&mut self) -> io::Result<u64> {
        Ok(self.0.metadata()?.len())
    }

    fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
        read_bytes_at(self.0, offset, len)
    }

    fn write_once(&mut self, offset: u64, data: &[u8]) -> io::Result<usize> {
        write_once_at(self.0, data, offset)
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.0.set_len(len)
    }

    fn sync_all(&mut self) -> io::Result<()> {
        self.0.sync_all()
    }
}

/// Side-effect seam for atomic temp-file replacement so production and fault-injection
/// tests execute the exact same `replace_atomic_with` code path.
pub(super) trait ReplaceOps {
    fn fchmod(&mut self, file: &File, bits: u32) -> io::Result<()>;
    fn has_macos_xattrs(&mut self, source: &Path) -> Result<bool, String>;
    fn copy_macos_xattrs(&mut self, source: &Path, temp: &Path) -> Result<(), String>;
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()>;
}

struct RealReplaceOps;

impl ReplaceOps for RealReplaceOps {
    fn fchmod(&mut self, file: &File, bits: u32) -> io::Result<()> {
        fchmod_raw(file, bits)
    }

    fn has_macos_xattrs(&mut self, source: &Path) -> Result<bool, String> {
        has_preservable_macos_xattrs(source)
    }

    fn copy_macos_xattrs(&mut self, source: &Path, temp: &Path) -> Result<(), String> {
        copy_macos_xattrs(source, temp)
    }

    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }
}

/// Returns true when the file has multiple hard links OR when its link count could not be
/// determined (e.g. a Windows volume where `GetFileInformationByHandle` failed). Never assume
/// a single link and replace via rename, which would break hard-linked sibling paths.
pub(crate) fn should_write_in_place(nlink: Option<u64>) -> bool {
    nlink != Some(1)
}

pub(crate) fn unique_hex_token(byte_len: usize) -> String {
    use std::hash::{BuildHasher, RandomState};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    let mut hasher = Sha256::new();
    hasher.update(pid.to_le_bytes());
    hasher.update(nanos.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(RandomState::new().hash_one(seq).to_le_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(byte_len * 2);
    for byte in &digest[..byte_len.min(digest.len())] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Explicitly closes a file descriptor/handle so delayed writeback errors (e.g. NFS/FUSE
/// `ENOSPC` or `EIO` returned on `close`) are surfaced before atomic rename.
pub(crate) fn close_file(file: File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::IntoRawFd;
        let fd = file.into_raw_fd();
        // SAFETY: `fd` is uniquely owned here and `file` has relinquished ownership.
        let rc = unsafe { libc::close(fd) };
        if rc == 0 {
            Ok(())
        } else {
            // Never retry close; the fd may already have been recycled.
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::IntoRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        let handle = file.into_raw_handle();
        // SAFETY: `handle` is uniquely owned here and `file` has relinquished ownership.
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

fn write_all_ops(ops: &mut dyn InPlaceFileOps, data: &[u8], start_offset: u64) -> io::Result<()> {
    let mut written = 0usize;
    while written < data.len() {
        let remaining = data.len() - written;
        let offset = start_offset + written as u64;
        let n = ops.write_once(offset, &data[written..])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                format!(
                    "Short write made no progress at offset {offset} ({remaining} bytes remaining)"
                ),
            ));
        }
        if n > remaining {
            return Err(io::Error::other(format!(
                "Invalid bytesWritten ({n}) at offset {offset} ({remaining} bytes remaining)"
            )));
        }
        written += n;
    }
    Ok(())
}

fn read_in_place_backup(
    ops: &mut dyn InPlaceFileOps,
    write_len: usize,
    max_backup_bytes: usize,
) -> io::Result<InPlaceBackup> {
    let before_size = ops.file_len()?;
    let max_backup_u64 = max_backup_bytes as u64;
    if before_size <= max_backup_u64 {
        let cap = max_backup_bytes.saturating_add(1);
        let first_len = ((before_size as usize).saturating_add(1)).min(cap);
        let mut buf = ops.read_at(0, first_len)?;
        if (buf.len() as u64) <= before_size {
            return Ok(InPlaceBackup {
                bytes: buf,
                complete: true,
            });
        }
        if buf.len() >= cap {
            buf.truncate(write_len.min(buf.len()));
            return Ok(InPlaceBackup {
                bytes: buf,
                complete: false,
            });
        }
        while buf.len() < cap {
            let want = BACKUP_CHUNK_BYTES.min(cap - buf.len());
            let chunk = ops.read_at(buf.len() as u64, want)?;
            if chunk.is_empty() {
                break;
            }
            buf.extend_from_slice(&chunk);
        }
        if buf.len() <= max_backup_bytes {
            return Ok(InPlaceBackup {
                bytes: buf,
                complete: true,
            });
        }
        buf.truncate(write_len.min(buf.len()));
        return Ok(InPlaceBackup {
            bytes: buf,
            complete: false,
        });
    }

    let prefix_len = (write_len as u64).min(before_size) as usize;
    if prefix_len == 0 {
        return Ok(InPlaceBackup {
            bytes: Vec::new(),
            complete: false,
        });
    }
    let bytes = ops.read_at(0, prefix_len)?;
    let complete = bytes.len() < prefix_len;
    Ok(InPlaceBackup { bytes, complete })
}

fn rollback_in_place(ops: &mut dyn InPlaceFileOps, backup: &InPlaceBackup) {
    let mut needs_final_truncate = backup.complete;
    if backup.complete
        && let Ok(current_len) = ops.file_len()
    {
        needs_final_truncate = false;
        if current_len > backup.bytes.len() as u64 {
            // Trim excess growth first so recovery has room even after ENOSPC.
            if ops.truncate(backup.bytes.len() as u64).is_err() {
                needs_final_truncate = true;
            }
        }
    }
    let _ = write_all_ops(ops, &backup.bytes, 0);
    if needs_final_truncate {
        let _ = ops.truncate(backup.bytes.len() as u64);
    }
    let _ = ops.sync_all();
}

pub(crate) fn write_in_place_with(
    ops: &mut dyn InPlaceFileOps,
    bytes: &[u8],
    max_backup_bytes: u64,
) -> FileIoResult<(String, u64)> {
    let backup_cap = usize::try_from(max_backup_bytes).unwrap_or(usize::MAX - 1);
    let backup = read_in_place_backup(ops, bytes.len(), backup_cap)
        .map_err(|err| FileIoError::from_os("read", &err))?;

    let mut truncated = false;
    let commit = (|| -> FileIoResult<u64> {
        write_all_ops(ops, bytes, 0).map_err(|err| {
            if err.kind() == io::ErrorKind::WriteZero || err.raw_os_error().is_none() {
                FileIoError::internal(err.to_string())
            } else {
                FileIoError::from_os("write", &err)
            }
        })?;
        ops.truncate(bytes.len() as u64)
            .map_err(|err| FileIoError::from_os("ftruncate", &err))?;
        truncated = true;
        ops.sync_all()
            .map_err(|err| FileIoError::from_os("fsync", &err))?;
        let synced_len = ops
            .file_len()
            .map_err(|err| FileIoError::from_os("fstat", &err))?;
        if synced_len != bytes.len() as u64 {
            return Err(FileIoError::internal(format!(
                "In-place write size mismatch: expected {} bytes, got {}",
                bytes.len(),
                synced_len
            )));
        }
        Ok(synced_len)
    })();

    match commit {
        Ok(size) => Ok((sha256_hex(bytes), size)),
        Err(err) => {
            if backup.complete || !truncated {
                rollback_in_place(ops, &backup);
            }
            Err(err)
        }
    }
}

pub(crate) fn write_in_place(
    real: &Path,
    bytes: &[u8],
    max_backup_bytes: u64,
) -> FileIoResult<(String, u64)> {
    let file = open_resolved_file(real, true).map_err(|err| FileIoError::from_os("open", &err))?;
    let meta = fstat_file(&file).map_err(|err| FileIoError::from_os("fstat", &err))?;
    ensure_regular_file(&meta, &real.to_string_lossy())?;
    let mut ops = RealInPlaceFile(&file);
    write_in_place_with(&mut ops, bytes, max_backup_bytes)
}

fn create_sibling_temp_replace(real: &str, open_mode: u32) -> io::Result<(PathBuf, File)> {
    let path = Path::new(real);
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    for _ in 0..8 {
        let name = format!(".kettu-{}.kettu-tmp", unique_hex_token(8));
        let candidate = parent.join(name);
        match open_exclusive_file(&candidate, open_mode) {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if is_taken_io(&err) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique temporary file",
    ))
}

pub(super) fn replace_atomic_with(
    real: &str,
    bytes: &[u8],
    mode: u32,
    max_backup_bytes: u64,
    platform: PlatformKind,
    ops: &mut dyn ReplaceOps,
) -> FileIoResult<(String, u64)> {
    let is_windows = platform.is_windows();
    let file_mode = mode & 0o7777;
    let preserve_xattrs = if platform == PlatformKind::Darwin {
        ops.has_macos_xattrs(Path::new(real))
            .map_err(FileIoError::xattr)?
    } else {
        false
    };
    let base_mode = if file_mode == 0 { 0o666 } else { file_mode };
    let open_mode = if preserve_xattrs {
        base_mode | 0o600
    } else {
        base_mode
    };

    let (temp_path, mut handle) = create_sibling_temp_replace(real, open_mode)
        .map_err(|err| FileIoError::from_os("open", &err))?;

    let write_res = (|| -> FileIoResult<()> {
        if preserve_xattrs {
            let handle_meta =
                fstat_file(&handle).map_err(|err| FileIoError::from_os("fstat", &err))?;
            if (handle_meta.mode & 0o600) != 0o600 {
                preserve_file_mode_with(open_mode, is_windows, |bits| ops.fchmod(&handle, bits))
                    .map_err(|err| FileIoError::from_os("fchmod", &err))?;
            }
            ops.copy_macos_xattrs(Path::new(real), &temp_path)
                .map_err(FileIoError::xattr)?;
            let handle_after =
                fstat_file(&handle).map_err(|err| FileIoError::from_os("fstat", &err))?;
            let temp_after =
                lstat_path(&temp_path).map_err(|err| FileIoError::from_os("lstat", &err))?;
            if temp_after.kind != EntryKind::File
                || handle_after.file_id.is_none()
                || temp_after.file_id != handle_after.file_id
            {
                return Err(FileIoError::internal(format!(
                    "Temporary file identity changed while preserving extended attributes: {}",
                    temp_path.display()
                )));
            }
            handle
                .set_len(0)
                .map_err(|err| FileIoError::from_os("ftruncate", &err))?;
            let mut in_place = RealInPlaceFile(&handle);
            write_all_ops(&mut in_place, bytes, 0)
                .map_err(|err| FileIoError::from_os("write", &err))?;
        } else {
            handle
                .write_all(bytes)
                .map_err(|err| FileIoError::from_os("write", &err))?;
        }
        preserve_file_mode_with(file_mode, is_windows, |bits| ops.fchmod(&handle, bits))
            .map_err(|err| FileIoError::from_os("fchmod", &err))?;
        handle
            .sync_all()
            .map_err(|err| FileIoError::from_os("fsync", &err))?;
        Ok(())
    })();

    drop(handle);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = ops.rename(&temp_path, Path::new(real)) {
        let _ = fs::remove_file(&temp_path);
        if is_windows && is_rename_refused(&err) {
            return write_in_place(Path::new(real), bytes, max_backup_bytes);
        }
        return Err(FileIoError::from_os("rename", &err));
    }

    Ok((sha256_hex(bytes), bytes.len() as u64))
}

pub(crate) fn replace_atomic(
    real: &str,
    bytes: &[u8],
    mode: u32,
    max_backup_bytes: u64,
    platform: PlatformKind,
) -> FileIoResult<(String, u64)> {
    let mut ops = RealReplaceOps;
    replace_atomic_with(real, bytes, mode, max_backup_bytes, platform, &mut ops)
}

pub(super) fn write_text_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
    expected_lock_key: &str,
    expected_version: Option<&str>,
    limit: u64,
    bytes: &[u8],
) -> FileIoResult<NativeWriteTextResult> {
    let relative = editable_relative(relative_path, platform)?;
    if (bytes.len() as u64) > limit {
        return Err(FileIoError::domain_limit(
            "text_too_large",
            &relative,
            limit,
        ));
    }

    let current_real = resolve_confined(root, &relative, platform, true)?;
    if lock_key(&current_real, platform) != expected_lock_key {
        return Ok(NativeWriteTextResult {
            status: "relock".to_string(),
            version: None,
            size: None,
        });
    }

    let mut info = stat_path(Path::new(&current_real))
        .map_err(|err| FileIoError::from_fs("stat", &err, &relative))?;
    ensure_regular_file(&info, &relative)?;

    // On Windows, if the path-based handle query could not read `nlink`, try via a regular
    // read handle before falling back to the hardlink-safe in-place write path.
    if info.nlink.is_none()
        && let Ok(file) = open_resolved_file(Path::new(&current_real), false)
        && let Ok(handle_info) = fstat_file(&file)
        && handle_info.nlink.is_some()
    {
        info.nlink = handle_info.nlink;
    }

    if let Some(version) = expected_version
        && !matches_version_sync(&current_real, &relative, version, limit)?
    {
        return Err(FileIoError::domain("changed_since_read", &relative));
    }

    // A rename would leave the other names of a hard-linked file with the old text.
    let (version, size) = if should_write_in_place(info.nlink) {
        write_in_place(Path::new(&current_real), bytes, limit)?
    } else {
        replace_atomic(&current_real, bytes, info.mode, limit, platform)?
    };

    Ok(NativeWriteTextResult {
        status: "written".to_string(),
        version: Some(version),
        size: Some(size as f64),
    })
}

pub(super) fn create_entry_sync(
    root: &str,
    relative_path: &str,
    kind: &str,
    platform: PlatformKind,
) -> FileIoResult<()> {
    let relative = editable_relative(relative_path, platform)?;
    let (parent, created) = make_folders_with_tracking(root, folder_of(&relative), platform)?;
    let target = join_path(&parent, name_of(&relative), platform.is_windows());
    let target_path = Path::new(&target);
    let res = match kind {
        "folder" => fs::create_dir(target_path),
        "file" => open_exclusive_file(target_path, 0o666).map(|_| ()),
        _ => {
            remove_empty_folders(&created);
            return Err(FileIoError::internal("invalid create kind"));
        }
    };
    res.map_err(|err| {
        remove_empty_folders(&created);
        if is_taken_io(&err) {
            FileIoError::domain("already_exists", &relative)
        } else {
            FileIoError::from_os(if kind == "folder" { "mkdir" } else { "open" }, &err)
        }
    })
}

fn write_new_bytes(at: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = open_exclusive_file(at, 0o666)?;
    if let Err(err) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(at);
        return Err(err);
    }
    Ok(())
}

fn copy_new_file(from: &Path, at: &Path) -> io::Result<()> {
    let mut src = File::open(from)?;
    let mut dst = open_exclusive_file(at, 0o666)?;
    if let Err(err) = io::copy(&mut src, &mut dst) {
        drop(dst);
        let _ = fs::remove_file(at);
        return Err(err);
    }
    Ok(())
}

fn unique_put_temp_path(parent: &str, is_windows: bool) -> String {
    join_path(
        parent,
        &format!(".kettu-{}.kettu-tmp", unique_hex_token(8)),
        is_windows,
    )
}

fn put_file_with<F, T>(
    parent: &str,
    name: &str,
    relative: &str,
    replace: bool,
    platform: PlatformKind,
    make: F,
    expected: Option<(&str, f64, f64)>,
) -> FileIoResult<T>
where
    F: Fn(&Path) -> io::Result<T>,
{
    let is_windows = platform.is_windows();
    let target = join_path(parent, name, is_windows);
    let target_path = Path::new(&target);

    if expected.is_none() {
        match make(target_path) {
            Ok(written) => return Ok(written),
            // Windows CREATE_NEW can report access denied for an existing directory.
            // Only classify that case as a collision after verifying the entry itself.
            Err(err)
                if is_taken_io(&err)
                    || (cfg!(windows)
                        && err.kind() == io::ErrorKind::PermissionDenied
                        && lstat_path(target_path)
                            .is_ok_and(|m| m.kind == EntryKind::Directory)) =>
            {
                if !replace {
                    return Err(FileIoError::domain("already_exists", relative));
                }
            }
            Err(err) => return Err(FileIoError::from_os("open", &err)),
        }
    } else if !replace {
        return Err(FileIoError::domain("already_exists", relative));
    }

    if let Ok(there) = lstat_path(target_path)
        && there.kind == EntryKind::Directory
    {
        return Err(FileIoError::domain("folder_in_the_way", relative));
    }

    let check_expected = || -> FileIoResult<()> {
        if let Some((root, exp_mtime, exp_size)) = expected {
            let current = file_stamp_sync(root, relative, platform)?;
            let matches =
                current.is_some_and(|stamp| stamp.size == exp_size && stamp.mtime == exp_mtime);
            if !matches {
                return Err(FileIoError::domain("changed_outside", relative));
            }
        }
        Ok(())
    };

    check_expected()?;

    let mut created = None;
    for _ in 0..8 {
        let candidate = PathBuf::from(unique_put_temp_path(parent, is_windows));
        match make(&candidate) {
            Ok(written) => {
                created = Some((candidate, written));
                break;
            }
            Err(err) if is_taken_io(&err) => continue,
            Err(err) => return Err(FileIoError::from_os("open", &err)),
        }
    }
    let Some((temp_path, written)) = created else {
        return Err(FileIoError::internal(
            "could not allocate unique temporary file",
        ));
    };

    let result = (|| -> FileIoResult<()> {
        check_expected()?;
        fs::rename(&temp_path, target_path).map_err(|err| FileIoError::from_os("rename", &err))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result.map(|()| written)
}

pub(super) fn save_bytes_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
    bytes: &[u8],
    replace: bool,
    expected_stamp: Option<(f64, f64)>,
) -> FileIoResult<NativeFileStamp> {
    let relative = editable_relative(relative_path, platform)?;
    let (parent, created) = make_folders_with_tracking(root, folder_of(&relative), platform)?;
    let expected = expected_stamp.map(|(mtime, size)| (root, mtime, size));
    let res = put_file_with(
        &parent,
        name_of(&relative),
        &relative,
        replace,
        platform,
        |at| {
            write_new_bytes(at, bytes)?;
            // Record the file we wrote, before a replacement becomes visible to outside editors.
            let info = stat_path(at).inspect_err(|_| {
                let _ = fs::remove_file(at);
            })?;
            Ok(NativeFileStamp {
                mtime: info.mtime_ms,
                size: info.size as f64,
            })
        },
        expected,
    );
    if res.is_err() {
        remove_empty_folders(&created);
    }
    res
}

pub(super) fn upload_bytes_sync(
    root: &str,
    relative_path: &str,
    platform: PlatformKind,
    bytes: &[u8],
    replace: bool,
) -> FileIoResult<()> {
    let relative = editable_relative(relative_path, platform)?;
    let parent = real_folder(root, folder_of(&relative), platform)?;
    put_file_with(
        &parent,
        name_of(&relative),
        &relative,
        replace,
        platform,
        |at| write_new_bytes(at, bytes),
        None,
    )
}

fn put_folder(
    from: &str,
    parent: &str,
    name: &str,
    relative: &str,
    replace: bool,
    platform: PlatformKind,
    depth: usize,
) -> FileIoResult<()> {
    if depth > MAX_UPLOAD_DEPTH {
        return Err(FileIoError::from_os(
            "mkdir",
            &io::Error::new(io::ErrorKind::InvalidInput, "directory nesting too deep"),
        ));
    }
    let is_windows = platform.is_windows();
    let target = join_path(parent, name, is_windows);
    let target_path = Path::new(&target);
    match fs::create_dir(target_path) {
        Ok(()) => {}
        Err(err) if is_taken_io(&err) => {
            if !replace {
                return Err(FileIoError::domain("already_exists", relative));
            }
            let there = lstat_path(target_path).map_err(|e| FileIoError::from_os("lstat", &e))?;
            if there.kind != EntryKind::Directory {
                return Err(FileIoError::domain("file_in_the_way", relative));
            }
        }
        Err(err) => return Err(FileIoError::from_os("mkdir", &err)),
    }

    let entries =
        fs::read_dir(Path::new(from)).map_err(|err| FileIoError::from_os("readdir", &err))?;
    for entry_res in entries {
        let entry = entry_res.map_err(|err| FileIoError::from_os("readdir", &err))?;
        let os_name = entry.file_name();
        let Some(entry_name) = os_name.to_str() else {
            continue;
        };
        if super::git_segment(entry_name, platform) {
            continue;
        }
        let source = join_path(from, entry_name, is_windows);
        let child_rel = format!("{relative}/{entry_name}");
        let meta = fs::symlink_metadata(Path::new(&source))
            .map_err(|err| FileIoError::from_os("lstat", &err))?;
        let ft = meta.file_type();
        if is_symlink_or_reparse(&meta) {
            let link_target = fs::read_link(Path::new(&source))
                .map_err(|err| FileIoError::from_os("readlink", &err))?;
            put_file_with(
                &target,
                entry_name,
                &child_rel,
                true,
                platform,
                |at| create_symlink(&link_target, at, &meta),
                None,
            )?;
        } else if ft.is_dir() {
            put_folder(
                &source,
                &target,
                entry_name,
                &child_rel,
                true,
                platform,
                depth + 1,
            )?;
        } else if ft.is_file() {
            let src_path = Path::new(&source);
            put_file_with(
                &target,
                entry_name,
                &child_rel,
                true,
                platform,
                |at| copy_new_file(src_path, at),
                None,
            )?;
        }
    }
    Ok(())
}

pub(super) fn upload_path_sync(
    root: &str,
    relative_path: &str,
    source_path: &str,
    replace: bool,
    platform: PlatformKind,
) -> FileIoResult<()> {
    let relative = editable_relative(relative_path, platform)?;
    let parent = real_folder(root, folder_of(&relative), platform)?;
    let name = name_of(&relative);
    let info = stat_path(Path::new(source_path))
        .map_err(|err| FileIoError::from_fs("stat", &err, name))?;
    if info.kind == EntryKind::Directory {
        let real_from = canonicalize_strip(source_path, platform)
            .map_err(|err| FileIoError::from_fs("realpath", &err, name))?;
        let dest = join_path(&parent, name, platform.is_windows());
        if within_paths(&real_from, &dest, platform) {
            return Err(FileIoError::domain("copy_into_itself", name));
        }
        return put_folder(source_path, &parent, name, &relative, replace, platform, 0);
    }
    if info.kind != EntryKind::File {
        return Err(FileIoError::domain("not_file_or_folder", name));
    }
    let from_path = Path::new(source_path);
    put_file_with(
        &parent,
        name,
        &relative,
        replace,
        platform,
        |at| copy_new_file(from_path, at),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::super::platform::{
        has_preservable_xattr_in_nul_list, is_xattr_unsupported_code, validate_cp_xattr_output,
    };
    use super::*;

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let raw = std::env::temp_dir().join(format!(
                "kettu-file-io-write-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&raw).unwrap();
            let plat = if cfg!(windows) {
                PlatformKind::Win32
            } else if cfg!(target_os = "macos") {
                PlatformKind::Darwin
            } else {
                PlatformKind::Linux
            };
            let canonical = canonicalize_strip(raw.to_str().unwrap(), plat).unwrap();
            Self {
                path: PathBuf::from(canonical),
            }
        }

        fn join(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }

        fn entry_names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.path)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn os_errno(code: &str) -> io::Error {
        #[cfg(unix)]
        {
            let raw = match code {
                "EPERM" => libc::EPERM,
                "EACCES" => libc::EACCES,
                "EBUSY" => libc::EBUSY,
                "ENOTSUP" => libc::ENOTSUP,
                "EOPNOTSUPP" => libc::EOPNOTSUPP,
                "EINVAL" => libc::EINVAL,
                "ENOSYS" => libc::ENOSYS,
                "ENOSPC" => libc::ENOSPC,
                "EBADF" => libc::EBADF,
                _ => libc::EIO,
            };
            io::Error::from_raw_os_error(raw)
        }
        #[cfg(windows)]
        {
            let raw = match code {
                "EPERM" => 1314,
                "EACCES" => 5,
                "EBUSY" => 32,
                "ENOTSUP" | "EOPNOTSUPP" => 50,
                "EINVAL" => 87,
                "ENOSYS" => 120,
                "ENOSPC" => 112,
                "EBADF" => 6,
                _ => 1117, // ERROR_IO_DEVICE -> EIO
            };
            io::Error::from_raw_os_error(raw)
        }
        #[cfg(not(any(unix, windows)))]
        {
            io::Error::other(code)
        }
    }

    fn open_rw(path: &Path) -> File {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap()
    }

    type WriteHook = Box<dyn FnMut(usize, u64, &[u8], &File) -> io::Result<usize>>;
    type FileHook<A, T> = Box<dyn FnMut(A, &File) -> io::Result<T>>;
    struct FaultInPlace<'a> {
        file: &'a File,
        chunk_limit: Option<usize>,
        events: Vec<String>,
        chunks_written: Vec<usize>,
        read_bytes_total: usize,
        write_calls: usize,
        stat_calls: usize,
        sync_calls: usize,
        on_write: WriteHook,
        on_truncate: FileHook<u64, ()>,
        on_sync: FileHook<usize, ()>,
        on_stat: FileHook<usize, u64>,
    }

    impl<'a> FaultInPlace<'a> {
        fn new(file: &'a File) -> Self {
            Self {
                file,
                chunk_limit: None,
                events: Vec::new(),
                chunks_written: Vec::new(),
                read_bytes_total: 0,
                write_calls: 0,
                stat_calls: 0,
                sync_calls: 0,
                on_write: Box::new(|_call, offset, data, file| write_once_at(file, data, offset)),
                on_truncate: Box::new(|len, file| file.set_len(len)),
                on_sync: Box::new(|_call, file| file.sync_all()),
                on_stat: Box::new(|_call, file| Ok(file.metadata()?.len())),
            }
        }
    }

    impl InPlaceFileOps for FaultInPlace<'_> {
        fn file_len(&mut self) -> io::Result<u64> {
            self.stat_calls += 1;
            (self.on_stat)(self.stat_calls, self.file)
        }

        fn read_at(&mut self, offset: u64, len: usize) -> io::Result<Vec<u8>> {
            let bytes = read_bytes_at(self.file, offset, len)?;
            self.read_bytes_total += bytes.len();
            Ok(bytes)
        }

        fn write_once(&mut self, offset: u64, data: &[u8]) -> io::Result<usize> {
            self.write_calls += 1;
            let slice = match self.chunk_limit {
                Some(cap) => &data[..data.len().min(cap)],
                None => data,
            };
            let n = (self.on_write)(self.write_calls, offset, slice, self.file)?;
            self.chunks_written.push(n);
            self.events.push(format!("write:{n}@{offset}"));
            Ok(n)
        }

        fn truncate(&mut self, len: u64) -> io::Result<()> {
            self.events.push(format!("truncate:{len}"));
            (self.on_truncate)(len, self.file)
        }

        fn sync_all(&mut self) -> io::Result<()> {
            self.sync_calls += 1;
            self.events.push("sync".to_string());
            (self.on_sync)(self.sync_calls, self.file)
        }
    }

    type ChmodHook = Box<dyn FnMut(&File, u32) -> io::Result<()>>;
    type CheckAttributesHook = Box<dyn FnMut(&Path) -> Result<bool, String>>;
    type PathHook<E> = Box<dyn FnMut(&Path, &Path) -> Result<(), E>>;
    struct FaultReplaceOps {
        chmod_calls: usize,
        seen_modes: Vec<u32>,
        has_xattr_calls: usize,
        copy_xattr_calls: usize,
        on_chmod: ChmodHook,
        on_has_xattrs: CheckAttributesHook,
        on_copy_xattrs: PathHook<String>,
        on_rename: PathHook<io::Error>,
    }

    impl FaultReplaceOps {
        fn new() -> Self {
            Self {
                chmod_calls: 0,
                seen_modes: Vec::new(),
                has_xattr_calls: 0,
                copy_xattr_calls: 0,
                on_chmod: Box::new(fchmod_raw),
                on_has_xattrs: Box::new(|_| Ok(false)),
                on_copy_xattrs: Box::new(|_, _| Ok(())),
                on_rename: Box::new(|from, to| fs::rename(from, to)),
            }
        }
    }

    impl ReplaceOps for FaultReplaceOps {
        fn fchmod(&mut self, file: &File, bits: u32) -> io::Result<()> {
            self.chmod_calls += 1;
            self.seen_modes.push(bits);
            (self.on_chmod)(file, bits)
        }

        fn has_macos_xattrs(&mut self, source: &Path) -> Result<bool, String> {
            self.has_xattr_calls += 1;
            (self.on_has_xattrs)(source)
        }

        fn copy_macos_xattrs(&mut self, source: &Path, temp: &Path) -> Result<(), String> {
            self.copy_xattr_calls += 1;
            (self.on_copy_xattrs)(source, temp)
        }

        fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
            (self.on_rename)(from, to)
        }
    }

    #[test]
    fn unknown_or_multi_nlink_always_routes_to_in_place_write() {
        assert!(!should_write_in_place(Some(1)));
        assert!(should_write_in_place(Some(2)));
        assert!(should_write_in_place(Some(10)));
        assert!(should_write_in_place(Some(0)));
        assert!(should_write_in_place(None));
    }

    #[test]
    fn replace_mode_preservation_ignores_unsupported_errors_and_propagates_real_io_errors() {
        let dir = TestDir::new("chmod");
        let target = dir.join("README.md");
        fs::write(&target, "# Initial\n").unwrap();
        let target_str = target.to_str().unwrap();

        // Unsupported filesystem fchmod errors succeed without deleting target or leaking temps.
        for code in ["EPERM", "ENOTSUP", "EOPNOTSUPP", "EINVAL", "ENOSYS"] {
            let mut ops = FaultReplaceOps::new();
            ops.on_chmod = Box::new(move |_, _| Err(os_errno(code)));
            let next = format!("# Updated after {code}\n");
            let (_, size) = replace_atomic_with(
                target_str,
                next.as_bytes(),
                0o100644,
                1024,
                PlatformKind::Linux,
                &mut ops,
            )
            .unwrap();
            assert_eq!(size as usize, next.len());
            assert_eq!(ops.seen_modes, vec![0o644]);
            assert_eq!(fs::read_to_string(&target).unwrap(), next);
            assert_eq!(dir.entry_names(), vec!["README.md"]);
        }

        // Win32 skips fchmod completely.
        let mut win_ops = FaultReplaceOps::new();
        win_ops.on_chmod = Box::new(|_, _| Err(os_errno("EIO")));
        replace_atomic_with(
            target_str,
            b"win-data",
            0o100644,
            1024,
            PlatformKind::Win32,
            &mut win_ops,
        )
        .unwrap();
        assert_eq!(win_ops.chmod_calls, 0);
        assert_eq!(fs::read_to_string(&target).unwrap(), "win-data");

        // Zero permission bits skips fchmod.
        let mut zero_ops = FaultReplaceOps::new();
        replace_atomic_with(
            target_str,
            b"zero-bits",
            0o100000,
            1024,
            PlatformKind::Linux,
            &mut zero_ops,
        )
        .unwrap();
        assert_eq!(zero_ops.chmod_calls, 0);

        // Real I/O fchmod errors propagate, leaving target intact and zero temp leftovers.
        fs::write(&target, "original content\n").unwrap();
        for code in ["EIO", "ENOSPC", "EBADF", "EACCES"] {
            let mut ops = FaultReplaceOps::new();
            ops.on_chmod = Box::new(move |_, _| Err(os_errno(code)));
            let err = replace_atomic_with(
                target_str,
                b"updated content\n",
                0o100644,
                1024,
                PlatformKind::Linux,
                &mut ops,
            )
            .unwrap_err();
            assert_eq!(err.os_code(), Some(code));
            assert_eq!(fs::read_to_string(&target).unwrap(), "original content\n");
            assert_eq!(dir.entry_names(), vec!["README.md"]);
        }
    }

    #[test]
    fn windows_rename_refused_falls_back_to_in_place_and_cleans_temp() {
        let dir = TestDir::new("win-fallback");
        let target = dir.join("locked.txt");
        fs::write(&target, "before").unwrap();
        let target_str = target.to_str().unwrap();

        for code in ["EPERM", "EACCES", "EBUSY"] {
            let mut ops = FaultReplaceOps::new();
            ops.on_rename = Box::new(move |_, _| Err(os_errno(code)));
            let next = format!("after-{code}");
            let (version, size) = replace_atomic_with(
                target_str,
                next.as_bytes(),
                0o644,
                1024,
                PlatformKind::Win32,
                &mut ops,
            )
            .unwrap();
            assert_eq!(size as usize, next.len());
            assert_eq!(version, sha256_hex(next.as_bytes()));
            assert_eq!(fs::read_to_string(&target).unwrap(), next);
            assert_eq!(dir.entry_names(), vec!["locked.txt"]);
        }

        // POSIX does not fall back to in-place write on rename EPERM.
        fs::write(&target, "kept").unwrap();
        let mut posix_ops = FaultReplaceOps::new();
        posix_ops.on_rename = Box::new(|_, _| Err(os_errno("EPERM")));
        let err = replace_atomic_with(
            target_str,
            b"nope",
            0o644,
            1024,
            PlatformKind::Linux,
            &mut posix_ops,
        )
        .unwrap_err();
        assert_eq!(err.os_code(), Some("EPERM"));
        assert_eq!(fs::read_to_string(&target).unwrap(), "kept");
        assert_eq!(dir.entry_names(), vec!["locked.txt"]);
    }

    #[test]
    fn positional_short_writes_continue_at_the_actual_offset() {
        let dir = TestDir::new("short-write");
        let path = dir.join("file.txt");
        fs::write(&path, "head").unwrap();
        let file = open_rw(&path);
        let mut ops = FaultInPlace::new(&file);
        ops.chunk_limit = Some(3);
        write_all_ops(&mut ops, b"", 10).unwrap();
        assert!(ops.events.is_empty());
        write_all_ops(&mut ops, b"abcdefgh", 4).unwrap();
        assert_eq!(ops.events, ["write:3@4", "write:3@7", "write:2@10"]);
        assert_eq!(fs::read(path).unwrap(), b"headabcdefgh");
    }

    #[test]
    fn in_place_hardlink_chunked_short_shorter_and_empty_writes_preserve_inode() {
        let dir = TestDir::new("inplace-chunked");
        let path_a = dir.join("a.txt");
        let path_b = dir.join("b.txt");
        fs::write(&path_a, "old").unwrap();
        fs::hard_link(&path_a, &path_b).unwrap();

        let before_a = stat_path(&path_a).unwrap();
        let before_b = stat_path(&path_b).unwrap();
        assert!(before_a.file_id.is_some());
        assert_eq!(before_a.file_id, before_b.file_id);
        assert_eq!(before_a.nlink, Some(2));

        // 3 + 3 + 2 chunked growing write.
        let file = open_rw(&path_a);
        let mut ops = FaultInPlace::new(&file);
        ops.chunk_limit = Some(3);
        let (ver, size) = write_in_place_with(&mut ops, b"abcdefgh", 1024).unwrap();
        assert_eq!(ops.chunks_written, vec![3, 3, 2]);
        assert_eq!(
            ops.events,
            vec!["write:3@0", "write:3@3", "write:2@6", "truncate:8", "sync"]
        );
        assert_eq!(size, 8);
        assert_eq!(ver, sha256_hex(b"abcdefgh"));
        drop(file);
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "abcdefgh");
        assert_eq!(fs::read_to_string(&path_b).unwrap(), "abcdefgh");
        assert_eq!(stat_path(&path_a).unwrap().file_id, before_a.file_id);
        assert_eq!(stat_path(&path_b).unwrap().file_id, before_a.file_id);
        assert_eq!(stat_path(&path_a).unwrap().nlink, Some(2));

        // 1-byte chunked shorter overwrite ('abcdefgh' -> 'xy').
        let file = open_rw(&path_a);
        let mut ops = FaultInPlace::new(&file);
        ops.chunk_limit = Some(1);
        let (ver_short, size_short) = write_in_place_with(&mut ops, b"xy", 1024).unwrap();
        assert_eq!(ops.chunks_written, vec![1, 1]);
        assert_eq!(size_short, 2);
        assert_eq!(ver_short, sha256_hex(b"xy"));
        drop(file);
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "xy");
        assert_eq!(fs::read_to_string(&path_b).unwrap(), "xy");
        assert_eq!(stat_path(&path_a).unwrap().file_id, before_a.file_id);

        // Empty overwrite ('xy' -> '').
        let file = open_rw(&path_a);
        let mut ops = FaultInPlace::new(&file);
        let (ver_empty, size_empty) = write_in_place_with(&mut ops, b"", 1024).unwrap();
        assert_eq!(size_empty, 0);
        assert_eq!(ver_empty, sha256_hex(b""));
        drop(file);
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "");
        assert_eq!(fs::read_to_string(&path_b).unwrap(), "");
        assert_eq!(stat_path(&path_a).unwrap().file_id, before_a.file_id);
    }

    #[test]
    fn in_place_rejects_zero_progress_and_out_of_range_and_rolls_back_hardlinks() {
        let dir = TestDir::new("inplace-zero");
        let path_a = dir.join("zero-a.txt");
        let path_b = dir.join("zero-b.txt");
        fs::write(&path_a, "original-data").unwrap();
        fs::hard_link(&path_a, &path_b).unwrap();
        let original_id = stat_path(&path_a).unwrap().file_id;

        // Permanent zero-progress: original bytes are never pre-truncated.
        let file = open_rw(&path_a);
        let mut ops = FaultInPlace::new(&file);
        ops.on_write = Box::new(|_, _, _, _| Ok(0));
        let err = write_in_place_with(&mut ops, b"abcdefgh", 1024).unwrap_err();
        assert!(err.format_message().to_lowercase().contains("no progress"));
        drop(file);
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "original-data");
        assert_eq!(fs::read_to_string(&path_b).unwrap(), "original-data");
        assert_eq!(stat_path(&path_a).unwrap().file_id, original_id);

        // Out-of-range bytesWritten > remaining is rejected.
        let file = open_rw(&path_a);
        let mut ops = FaultInPlace::new(&file);
        ops.on_write = Box::new(|_, _, data, _| Ok(data.len() + 1));
        let err = write_in_place_with(&mut ops, b"abcdefgh", 1024).unwrap_err();
        assert!(err.format_message().contains("Invalid bytesWritten"));
        drop(file);
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "original-data");

        // Partial write (3B) followed by one-shot zero-progress rolls back to original.
        let file = open_rw(&path_a);
        let mut ops = FaultInPlace::new(&file);
        ops.chunk_limit = Some(3);
        ops.on_write = Box::new(|call, offset, data, file| {
            if call == 2 {
                return Ok(0);
            }
            write_once_at(file, data, offset)
        });
        let err = write_in_place_with(&mut ops, b"abcdefgh", 1024).unwrap_err();
        assert!(err.format_message().to_lowercase().contains("no progress"));
        drop(file);
        assert_eq!(fs::read_to_string(&path_a).unwrap(), "original-data");
        assert_eq!(fs::read_to_string(&path_b).unwrap(), "original-data");
        assert_eq!(stat_path(&path_a).unwrap().file_id, original_id);
    }

    #[test]
    fn in_place_rolls_back_mid_write_sync_truncate_empty_mismatch_and_never_masks_error() {
        let dir = TestDir::new("inplace-rollback");

        // 1. Mid-write EIO rollback across hardlinks, plus recovery retry, plus persistent rollback fault.
        let fail_a = dir.join("fail-a.txt");
        let fail_b = dir.join("fail-b.txt");
        fs::write(&fail_a, "original-content").unwrap();
        fs::hard_link(&fail_a, &fail_b).unwrap();
        let original_id = stat_path(&fail_a).unwrap().file_id;

        let file = open_rw(&fail_a);
        let mut ops = FaultInPlace::new(&file);
        ops.chunk_limit = Some(3);
        ops.on_write = Box::new(|call, offset, data, file| {
            if call == 2 {
                return Err(os_errno("EIO"));
            }
            write_once_at(file, data, offset)
        });
        let err = write_in_place_with(&mut ops, b"abcdefgh", 1024).unwrap_err();
        assert_eq!(err.os_code(), Some("EIO"));
        drop(file);
        assert_eq!(fs::read_to_string(&fail_a).unwrap(), "original-content");
        assert_eq!(fs::read_to_string(&fail_b).unwrap(), "original-content");
        assert_eq!(stat_path(&fail_a).unwrap().file_id, original_id);

        // Retry succeeds once fault clears.
        let (_, size) = write_in_place(&fail_a, b"abcdefgh", 1024).unwrap();
        assert_eq!(size, 8);
        assert_eq!(fs::read_to_string(&fail_b).unwrap(), "abcdefgh");

        // When rollback also fails, original ENOSPC save error is never masked by rollback EIO.
        let file = open_rw(&fail_a);
        let mut ops = FaultInPlace::new(&file);
        ops.chunk_limit = Some(3);
        ops.on_write = Box::new(|call, offset, data, file| {
            if call == 1 {
                return write_once_at(file, data, offset);
            }
            if call == 2 {
                return Err(os_errno("ENOSPC"));
            }
            Err(os_errno("EIO"))
        });
        let err = write_in_place_with(&mut ops, b"12345678", 1024).unwrap_err();
        assert_eq!(err.os_code(), Some("ENOSPC"));
        drop(file);

        // 2. Shorter overwrite failing on sync after truncate(2) restores full 8-byte original.
        let short_a = dir.join("sync-short-a.txt");
        let short_b = dir.join("sync-short-b.txt");
        fs::write(&short_a, "abcdefgh").unwrap();
        fs::hard_link(&short_a, &short_b).unwrap();
        let file = open_rw(&short_a);
        let mut ops = FaultInPlace::new(&file);
        ops.on_sync = Box::new(|call, file| {
            if call == 1 {
                return Err(os_errno("EIO"));
            }
            file.sync_all()
        });
        assert_eq!(
            write_in_place_with(&mut ops, b"xy", 1024)
                .unwrap_err()
                .os_code(),
            Some("EIO")
        );
        drop(file);
        assert_eq!(fs::read_to_string(&short_a).unwrap(), "abcdefgh");
        assert_eq!(fs::read_to_string(&short_b).unwrap(), "abcdefgh");

        // 3. Growing overwrite failing on sync restores shorter original and trims excess bytes.
        let grow_a = dir.join("sync-grow-a.txt");
        let grow_b = dir.join("sync-grow-b.txt");
        fs::write(&grow_a, "tiny").unwrap();
        fs::hard_link(&grow_a, &grow_b).unwrap();
        let file = open_rw(&grow_a);
        let mut ops = FaultInPlace::new(&file);
        ops.on_sync = Box::new(|call, file| {
            if call == 1 {
                return Err(os_errno("EIO"));
            }
            file.sync_all()
        });
        assert_eq!(
            write_in_place_with(&mut ops, b"much-longer-payload", 1024)
                .unwrap_err()
                .os_code(),
            Some("EIO")
        );
        drop(file);
        assert_eq!(fs::read_to_string(&grow_a).unwrap(), "tiny");
        assert_eq!(fs::read_to_string(&grow_b).unwrap(), "tiny");

        // 4. Truncate failure after shorter write restores original content.
        let trunc_a = dir.join("trunc-a.txt");
        let trunc_b = dir.join("trunc-b.txt");
        fs::write(&trunc_a, "abcdefgh").unwrap();
        fs::hard_link(&trunc_a, &trunc_b).unwrap();
        let file = open_rw(&trunc_a);
        let mut ops = FaultInPlace::new(&file);
        ops.on_truncate = Box::new(|_, _| Err(os_errno("EIO")));
        assert_eq!(
            write_in_place_with(&mut ops, b"xy", 1024)
                .unwrap_err()
                .os_code(),
            Some("EIO")
        );
        drop(file);
        assert_eq!(fs::read_to_string(&trunc_a).unwrap(), "abcdefgh");
        assert_eq!(fs::read_to_string(&trunc_b).unwrap(), "abcdefgh");

        // 5. Empty file failing mid-write rolls back cleanly to 0 bytes.
        let empty_a = dir.join("empty-a.txt");
        let empty_b = dir.join("empty-b.txt");
        fs::write(&empty_a, "").unwrap();
        fs::hard_link(&empty_a, &empty_b).unwrap();
        let file = open_rw(&empty_a);
        let mut ops = FaultInPlace::new(&file);
        ops.chunk_limit = Some(3);
        ops.on_write = Box::new(|call, offset, data, file| {
            if call == 2 {
                return Err(os_errno("EIO"));
            }
            write_once_at(file, data, offset)
        });
        assert_eq!(
            write_in_place_with(&mut ops, b"abcdefgh", 1024)
                .unwrap_err()
                .os_code(),
            Some("EIO")
        );
        drop(file);
        assert_eq!(fs::read_to_string(&empty_a).unwrap(), "");
        assert_eq!(fs::read_to_string(&empty_b).unwrap(), "");

        // 6. Post-sync on-disk size mismatch fails and rolls back instead of returning assumed metadata.
        let mis_a = dir.join("mismatch-a.txt");
        let mis_b = dir.join("mismatch-b.txt");
        fs::write(&mis_a, "original").unwrap();
        fs::hard_link(&mis_a, &mis_b).unwrap();
        let file = open_rw(&mis_a);
        let mut ops = FaultInPlace::new(&file);
        ops.on_stat = Box::new(|call, file| {
            if call == 2 {
                return Ok(3);
            }
            Ok(file.metadata()?.len())
        });
        let err = write_in_place_with(&mut ops, b"abcdefgh", 1024).unwrap_err();
        assert!(
            err.format_message()
                .to_lowercase()
                .contains("size mismatch")
        );
        drop(file);
        assert_eq!(fs::read_to_string(&mis_a).unwrap(), "original");
        assert_eq!(fs::read_to_string(&mis_b).unwrap(), "original");
    }

    #[test]
    fn in_place_bounds_backup_memory_on_oversized_file_and_restores_mid_write_failure() {
        let dir = TestDir::new("inplace-bounded");
        let big_a = dir.join("big-a.txt");
        let big_b = dir.join("big-b.txt");
        let original = "0123456789abcdefghijklmnopqrstuvwxyzABCD";
        fs::write(&big_a, original).unwrap();
        fs::hard_link(&big_a, &big_b).unwrap();

        let file = open_rw(&big_a);
        let mut ops = FaultInPlace::new(&file);
        ops.chunk_limit = Some(3);
        ops.on_write = Box::new(|call, offset, data, file| {
            if call == 2 {
                return Err(os_errno("EIO"));
            }
            write_once_at(file, data, offset)
        });
        let err = write_in_place_with(&mut ops, b"abcdefgh", 16).unwrap_err();
        assert_eq!(err.os_code(), Some("EIO"));
        // Only the 8-byte overwritten prefix was buffered, never the full 40-byte file.
        assert_eq!(ops.read_bytes_total, 8);
        drop(file);
        assert_eq!(fs::read_to_string(&big_a).unwrap(), original);
        assert_eq!(fs::read_to_string(&big_b).unwrap(), original);
    }

    #[test]
    fn macos_xattr_parsing_unsupported_codes_and_cp_validation_match_contract() {
        assert!(!has_preservable_xattr_in_nul_list(b""));
        assert!(!has_preservable_xattr_in_nul_list(
            b"com.apple.provenance\0"
        ));
        assert!(has_preservable_xattr_in_nul_list(
            b"com.apple.provenance\0com.apple.metadata:_kMDItemUserTags\0"
        ));
        assert!(has_preservable_xattr_in_nul_list(
            b"com.apple.ResourceFork\0com.apple.FinderInfo\0-leading-dash\0user.keep trailing \0"
        ));

        for code in ["ENOTSUP", "EOPNOTSUPP", "ENOSYS"] {
            assert!(is_xattr_unsupported_code(code));
        }
        assert!(!is_xattr_unsupported_code("EACCES"));
        assert!(!is_xattr_unsupported_code("EIO"));

        assert!(validate_cp_xattr_output(true, "exit status 0", b"").is_ok());
        assert!(
            validate_cp_xattr_output(
                true,
                "exit status 0",
                b"cp: /tmp/src.txt: could not copy extended attributes: No space left\n"
            )
            .unwrap_err()
            .contains("could not copy extended attributes")
        );
        assert!(
            validate_cp_xattr_output(false, "exit status 1", b"cp: Input/output error\n")
                .unwrap_err()
                .contains("Input/output error")
        );
    }

    #[test]
    fn macos_xattr_hooks_skipped_off_darwin_and_abort_safely_on_copy_error_or_inode_swap() {
        let dir = TestDir::new("xattr-seams");
        let target = dir.join("sample.txt");
        let target_str = target.to_str().unwrap();

        // Non-darwin platforms never inspect or copy macOS xattrs.
        for plat in [PlatformKind::Linux, PlatformKind::Win32] {
            fs::write(&target, "before").unwrap();
            let mut ops = FaultReplaceOps::new();
            ops.on_has_xattrs = Box::new(|_| Ok(true));
            ops.on_copy_xattrs = Box::new(|_, _| Err("should not run".to_string()));
            replace_atomic_with(target_str, b"after", 0o644, 1024, plat, &mut ops).unwrap();
            assert_eq!(ops.has_xattr_calls, 0);
            assert_eq!(ops.copy_xattr_calls, 0);
            assert_eq!(fs::read_to_string(&target).unwrap(), "after");
        }

        // On darwin fast path (no user xattrs), copy is skipped and save completes.
        fs::write(&target, "before").unwrap();
        let mut fast_ops = FaultReplaceOps::new();
        fast_ops.on_has_xattrs = Box::new(|_| Ok(false));
        replace_atomic_with(
            target_str,
            b"fast-after",
            0o644,
            1024,
            PlatformKind::Darwin,
            &mut fast_ops,
        )
        .unwrap();
        assert_eq!(fast_ops.has_xattr_calls, 1);
        assert_eq!(fast_ops.copy_xattr_calls, 0);
        assert_eq!(fs::read_to_string(&target).unwrap(), "fast-after");

        // On darwin copy failure, aborts before rename, keeps target intact, cleans temp file.
        fs::write(&target, "before").unwrap();
        let mut fail_ops = FaultReplaceOps::new();
        fail_ops.on_has_xattrs = Box::new(|_| Ok(true));
        fail_ops.on_copy_xattrs = Box::new(|_, _| Err("simulated xattr copy failure".to_string()));
        let err = replace_atomic_with(
            target_str,
            b"after",
            0o644,
            1024,
            PlatformKind::Darwin,
            &mut fail_ops,
        )
        .unwrap_err();
        assert!(
            err.format_message()
                .contains("simulated xattr copy failure")
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "before");
        assert_eq!(dir.entry_names(), vec!["sample.txt"]);

        // On Unix darwin path, if copy swaps tempPath to another inode, replace aborts cleanly.
        #[cfg(unix)]
        {
            fs::write(&target, "before").unwrap();
            let mut swap_ops = FaultReplaceOps::new();
            swap_ops.on_has_xattrs = Box::new(|_| Ok(true));
            swap_ops.on_copy_xattrs = Box::new(|_, temp| {
                fs::remove_file(temp).map_err(|e| e.to_string())?;
                fs::write(temp, "swapped-inode").map_err(|e| e.to_string())
            });
            let err = replace_atomic_with(
                target_str,
                b"after",
                0o644,
                1024,
                PlatformKind::Darwin,
                &mut swap_ops,
            )
            .unwrap_err();
            assert!(
                err.format_message()
                    .to_lowercase()
                    .contains("identity changed")
            );
            assert_eq!(fs::read_to_string(&target).unwrap(), "before");
            assert_eq!(dir.entry_names(), vec!["sample.txt"]);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_real_xattrs_remain_intact_when_copy_fails_before_rename() {
        use std::process::Command;

        let dir = TestDir::new("xattr-real-fail");
        let target = dir.join("protected.txt");
        fs::write(&target, "before").unwrap();
        let target_str = target.to_str().unwrap();

        let status = Command::new("/usr/bin/xattr")
            .args(["-w", "--", "user.kettu_test", "keep-me", target_str])
            .status()
            .unwrap();
        assert!(status.success());

        let mut ops = FaultReplaceOps::new();
        ops.on_has_xattrs = Box::new(has_preservable_macos_xattrs);
        ops.on_copy_xattrs = Box::new(|_, _| Err("disk full while copying xattrs".to_string()));

        let err = replace_atomic_with(
            target_str,
            b"after",
            0o644,
            1024,
            PlatformKind::Darwin,
            &mut ops,
        )
        .unwrap_err();
        assert!(
            err.format_message()
                .contains("disk full while copying xattrs")
        );
        assert_eq!(ops.has_xattr_calls, 1);
        assert_eq!(ops.copy_xattr_calls, 1);
        assert_eq!(fs::read_to_string(&target).unwrap(), "before");
        assert_eq!(dir.entry_names(), vec!["protected.txt"]);
        assert!(has_preservable_macos_xattrs(&target).unwrap());
    }
}
