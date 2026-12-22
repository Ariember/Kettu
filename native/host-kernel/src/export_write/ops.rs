//! Core atomic export write, copy, and streaming state machine.
//!
//! Production runs through [`RealExportFs`]; unit tests wrap or substitute
//! [`ExportFs`] to inject mid-write, sync, close, chmod, collision, and rename
//! faults through the exact same code path.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use crate::file_io::platform::{code_description, os_error_code};
use crate::file_io::write::{close_file, unique_hex_token};

const MAX_TEMP_ATTEMPTS: usize = 8;
const WIN_RENAME_RETRIES: u32 = 5;
const WIN_RENAME_BASE_DELAY: Duration = Duration::from_millis(20);
pub(crate) const WRITE_CHUNK_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const COPY_BUFFER_BYTES: usize = 256 * 1024;

// Windows scanners and search indexers can briefly hold a destination handle open during rename.
const WIN_RENAME_TRANSIENT: &[&str] = &["EPERM", "EACCES", "EBUSY"];

// Filesystems without POSIX mode support (e.g. FAT/exFAT, SMB/CIFS, WSL 9P, some FUSE mounts)
// reject fchmod on a freshly created temporary file.
const CHMOD_UNSUPPORTED: &[&str] = &["EPERM", "ENOTSUP", "EOPNOTSUPP", "EINVAL", "ENOSYS"];

pub type ExportResult<T> = std::result::Result<T, ExportWriteError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportWriteError {
    pub code: &'static str,
    pub syscall: &'static str,
    detail: String,
    raw_message: bool,
}

impl ExportWriteError {
    pub(crate) fn code(code: &'static str, syscall: &'static str) -> Self {
        Self {
            code,
            syscall,
            detail: code_description(code).to_string(),
            raw_message: false,
        }
    }

    pub(crate) fn from_io(syscall: &'static str, err: &io::Error) -> Self {
        Self::code(os_error_code(err), syscall)
    }

    fn short_write(message: String) -> Self {
        Self {
            code: "EIO",
            syscall: "write",
            detail: message,
            raw_message: true,
        }
    }

    pub(crate) fn cancelled() -> Self {
        Self {
            code: "ABORT_ERR",
            syscall: "cancel",
            detail: "The operation was aborted".to_string(),
            raw_message: true,
        }
    }

    pub(crate) fn closed(syscall: &'static str) -> Self {
        Self::code("EBADF", syscall)
    }

    pub(crate) fn format_message(&self) -> String {
        if self.raw_message {
            self.detail.clone()
        } else {
            format!("{}: {}, {}", self.code, self.detail, self.syscall)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EntryInfo {
    pub kind: EntryKind,
    pub mode: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedDestination {
    destination: PathBuf,
    mode: Option<u32>,
    special: bool,
}

/// Filesystem seam shared by production writes and fault-injection tests.
pub(crate) trait ExportFs {
    type WriteHandle;
    type ReadHandle;

    fn is_windows(&self) -> bool;

    fn lstat(&mut self, path: &Path) -> ExportResult<EntryInfo>;
    fn stat(&mut self, path: &Path) -> ExportResult<EntryInfo>;
    fn realpath(&mut self, path: &Path) -> ExportResult<PathBuf>;

    fn open_exclusive(&mut self, path: &Path, mode: u32) -> ExportResult<Self::WriteHandle>;
    fn open_special_write(&mut self, path: &Path) -> ExportResult<Self::WriteHandle>;
    fn write_once(
        &mut self,
        handle: &mut Self::WriteHandle,
        bytes: &[u8],
        offset: Option<u64>,
    ) -> ExportResult<usize>;
    fn fchmod(&mut self, handle: &mut Self::WriteHandle, mode: u32) -> ExportResult<()>;
    fn sync(&mut self, handle: &mut Self::WriteHandle) -> ExportResult<()>;
    fn close_write(&mut self, handle: Self::WriteHandle) -> ExportResult<()>;

    fn open_read(&mut self, path: &Path) -> ExportResult<Self::ReadHandle>;
    fn read_once(&mut self, handle: &mut Self::ReadHandle, buf: &mut [u8]) -> ExportResult<usize>;
    fn close_read(&mut self, handle: Self::ReadHandle) -> ExportResult<()>;

    fn rename(&mut self, from: &Path, to: &Path) -> ExportResult<()>;
    fn unlink(&mut self, path: &Path) -> ExportResult<()>;

    fn random_hex(&mut self) -> String;
    fn sleep(&mut self, duration: Duration);
}

#[derive(Debug, Default)]
pub(crate) struct RealExportFs;

fn metadata_to_info(meta: &fs::Metadata, follow: bool) -> EntryInfo {
    let kind = if !follow && meta.file_type().is_symlink() {
        EntryKind::Symlink
    } else if meta.is_dir() {
        EntryKind::Directory
    } else if meta.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode = None;
    EntryInfo { kind, mode }
}

impl ExportFs for RealExportFs {
    type WriteHandle = File;
    type ReadHandle = File;

    fn is_windows(&self) -> bool {
        cfg!(windows)
    }

    fn lstat(&mut self, path: &Path) -> ExportResult<EntryInfo> {
        fs::symlink_metadata(path)
            .map(|meta| metadata_to_info(&meta, false))
            .map_err(|err| ExportWriteError::from_io("lstat", &err))
    }

    fn stat(&mut self, path: &Path) -> ExportResult<EntryInfo> {
        fs::metadata(path)
            .map(|meta| metadata_to_info(&meta, true))
            .map_err(|err| ExportWriteError::from_io("stat", &err))
    }

    fn realpath(&mut self, path: &Path) -> ExportResult<PathBuf> {
        fs::canonicalize(path).map_err(|err| ExportWriteError::from_io("realpath", &err))
    }

    fn open_exclusive(&mut self, path: &Path, mode: u32) -> ExportResult<File> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode & 0o777);
        }
        #[cfg(not(unix))]
        let _ = mode;
        options
            .open(path)
            .map_err(|err| ExportWriteError::from_io("open", &err))
    }

    fn open_special_write(&mut self, path: &Path) -> ExportResult<File> {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(|err| ExportWriteError::from_io("open", &err))
    }

    fn write_once(
        &mut self,
        handle: &mut File,
        bytes: &[u8],
        _offset: Option<u64>,
    ) -> ExportResult<usize> {
        loop {
            match handle.write(bytes) {
                Ok(n) => return Ok(n),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(ExportWriteError::from_io("write", &err)),
            }
        }
    }

    fn fchmod(&mut self, handle: &mut File, mode: u32) -> ExportResult<()> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: `handle` owns a live descriptor for the duration of this call.
            let rc = unsafe { libc::fchmod(handle.as_raw_fd(), (mode & 0o777) as libc::mode_t) };
            if rc == 0 {
                Ok(())
            } else {
                Err(ExportWriteError::from_io(
                    "fchmod",
                    &io::Error::last_os_error(),
                ))
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (handle, mode);
            Ok(())
        }
    }

    fn sync(&mut self, handle: &mut File) -> ExportResult<()> {
        handle
            .sync_all()
            .map_err(|err| ExportWriteError::from_io("fsync", &err))
    }

    fn close_write(&mut self, handle: File) -> ExportResult<()> {
        close_file(handle).map_err(|err| ExportWriteError::from_io("close", &err))
    }

    fn open_read(&mut self, path: &Path) -> ExportResult<File> {
        let raw = path.to_string_lossy();
        if raw.contains('\0') {
            return Err(ExportWriteError::code("EINVAL", "open"));
        }
        if raw.is_empty() {
            return Err(ExportWriteError::code("ENOENT", "open"));
        }
        let file = File::open(path).map_err(|err| {
            #[cfg(windows)]
            if err.raw_os_error() == Some(5) && fs::metadata(path).is_ok_and(|meta| meta.is_dir()) {
                return ExportWriteError::code("EISDIR", "read");
            }
            ExportWriteError::from_io("open", &err)
        })?;
        let meta = file
            .metadata()
            .map_err(|err| ExportWriteError::from_io("fstat", &err))?;
        if meta.is_dir() {
            let _ = close_file(file);
            return Err(ExportWriteError::code("EISDIR", "read"));
        }
        Ok(file)
    }

    fn read_once(&mut self, handle: &mut File, buf: &mut [u8]) -> ExportResult<usize> {
        loop {
            match handle.read(buf) {
                Ok(n) => return Ok(n),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(ExportWriteError::from_io("read", &err)),
            }
        }
    }

    fn close_read(&mut self, handle: File) -> ExportResult<()> {
        close_file(handle).map_err(|err| ExportWriteError::from_io("close", &err))
    }

    fn rename(&mut self, from: &Path, to: &Path) -> ExportResult<()> {
        fs::rename(from, to).map_err(|err| {
            // Windows reports EACCES when the destination is an existing directory;
            // fail fast as EISDIR instead of sleeping through transient retries.
            #[cfg(windows)]
            if os_error_code(&err) == "EACCES"
                && fs::symlink_metadata(to).is_ok_and(|meta| meta.is_dir())
            {
                return ExportWriteError::code("EISDIR", "rename");
            }
            ExportWriteError::from_io("rename", &err)
        })
    }

    fn unlink(&mut self, path: &Path) -> ExportResult<()> {
        fs::remove_file(path).map_err(|err| ExportWriteError::from_io("unlink", &err))
    }

    fn random_hex(&mut self) -> String {
        unique_hex_token(8)
    }

    fn sleep(&mut self, duration: Duration) {
        if !duration.is_zero() {
            thread::sleep(duration);
        }
    }
}

#[inline]
fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
}

fn join_temp_path(destination: &Path, temp_name: &str) -> PathBuf {
    match destination.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(temp_name),
        _ => PathBuf::from(temp_name),
    }
}

fn resolve_destination<F: ExportFs>(
    fs: &mut F,
    target_path: &Path,
) -> ExportResult<ResolvedDestination> {
    let raw = target_path.to_string_lossy();
    if raw.contains('\0') {
        return Err(ExportWriteError::code("EINVAL", "open"));
    }
    if raw.is_empty() {
        return Err(ExportWriteError::code("ENOENT", "lstat"));
    }
    let trailing_sep = raw.ends_with('/') || (fs.is_windows() && raw.ends_with('\\'));

    let link_info = match fs.lstat(target_path) {
        Ok(info) => info,
        Err(err) if err.code == "ENOENT" => {
            if trailing_sep {
                return Err(ExportWriteError::code("EISDIR", "open"));
            }
            return Ok(ResolvedDestination {
                destination: target_path.to_path_buf(),
                mode: None,
                special: false,
            });
        }
        Err(err) => return Err(err),
    };

    match link_info.kind {
        EntryKind::Directory => Err(ExportWriteError::code("EISDIR", "open")),
        EntryKind::Symlink => {
            let real_target = match fs.realpath(target_path) {
                Ok(real) => real,
                Err(err) if err.code == "ENOENT" => {
                    // Replace a dangling symlink in place rather than following it to a missing target.
                    return Ok(ResolvedDestination {
                        destination: target_path.to_path_buf(),
                        mode: None,
                        special: false,
                    });
                }
                Err(err) => return Err(err),
            };
            let real_info = fs.stat(&real_target)?;
            match real_info.kind {
                EntryKind::Directory => Err(ExportWriteError::code("EISDIR", "open")),
                EntryKind::File => Ok(ResolvedDestination {
                    destination: real_target,
                    mode: real_info.mode.map(|m| m & 0o777),
                    special: false,
                }),
                EntryKind::Symlink | EntryKind::Other => Ok(ResolvedDestination {
                    destination: real_target,
                    mode: None,
                    special: true,
                }),
            }
        }
        EntryKind::File => Ok(ResolvedDestination {
            destination: target_path.to_path_buf(),
            mode: link_info.mode.map(|m| m & 0o777),
            special: false,
        }),
        EntryKind::Other => Ok(ResolvedDestination {
            destination: target_path.to_path_buf(),
            mode: None,
            special: true,
        }),
    }
}

fn preserve_mode<F: ExportFs>(
    fs: &mut F,
    handle: &mut F::WriteHandle,
    mode: u32,
) -> ExportResult<()> {
    if fs.is_windows() {
        return Ok(());
    }
    let bits = mode & 0o777;
    if bits == 0 {
        return Ok(());
    }
    match fs.fchmod(handle, bits) {
        Ok(()) => Ok(()),
        Err(err) if CHMOD_UNSUPPORTED.contains(&err.code) => Ok(()),
        Err(err) => Err(err),
    }
}

fn write_all<F: ExportFs>(
    fs: &mut F,
    handle: &mut F::WriteHandle,
    bytes: &[u8],
    start_offset: Option<u64>,
    cancel: Option<&AtomicBool>,
) -> ExportResult<u64> {
    let mut written = 0usize;
    while written < bytes.len() {
        if is_cancelled(cancel) {
            return Err(ExportWriteError::cancelled());
        }
        let remaining = bytes.len() - written;
        let chunk_len = remaining.min(WRITE_CHUNK_BYTES);
        let position = start_offset.map(|base| base.saturating_add(written as u64));
        let n = fs.write_once(handle, &bytes[written..written + chunk_len], position)?;
        if n == 0 {
            let offset_display = position.unwrap_or(written as u64);
            return Err(ExportWriteError::short_write(format!(
                "Short write made no progress at offset {offset_display} ({remaining} bytes remaining)"
            )));
        }
        if n > chunk_len {
            let offset_display = position.unwrap_or(written as u64);
            return Err(ExportWriteError::short_write(format!(
                "Invalid bytesWritten ({n}) at offset {offset_display} ({remaining} bytes remaining)"
            )));
        }
        written += n;
    }
    Ok(written as u64)
}

fn open_exclusive_temp<F: ExportFs>(
    fs: &mut F,
    destination: &Path,
    open_mode: u32,
    cancel: Option<&AtomicBool>,
) -> ExportResult<(PathBuf, F::WriteHandle)> {
    for attempt in 0..MAX_TEMP_ATTEMPTS {
        if is_cancelled(cancel) {
            return Err(ExportWriteError::cancelled());
        }
        // Keep the temporary name short and ASCII so 255-byte multi-byte filenames never hit ENAMETOOLONG.
        let temp_name = format!(".kettu-export-{}.tmp", fs.random_hex());
        let temp_path = join_temp_path(destination, &temp_name);
        match fs.open_exclusive(&temp_path, open_mode) {
            Ok(handle) => return Ok((temp_path, handle)),
            Err(err) if err.code == "EEXIST" && attempt + 1 < MAX_TEMP_ATTEMPTS => continue,
            Err(err) => return Err(err),
        }
    }
    Err(ExportWriteError::code("EEXIST", "open"))
}

fn rename_into_place<F: ExportFs>(
    fs: &mut F,
    temp_path: &Path,
    destination: &Path,
    cancel: Option<&AtomicBool>,
) -> ExportResult<()> {
    for attempt in 0..=WIN_RENAME_RETRIES {
        if is_cancelled(cancel) {
            return Err(ExportWriteError::cancelled());
        }
        match fs.rename(temp_path, destination) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let transient = fs.is_windows() && WIN_RENAME_TRANSIENT.contains(&err.code);
                if !transient || attempt >= WIN_RENAME_RETRIES {
                    return Err(err);
                }
                if is_cancelled(cancel) {
                    return Err(ExportWriteError::cancelled());
                }
                let wait = WIN_RENAME_BASE_DELAY.saturating_mul(attempt + 1);
                fs.sleep(wait);
            }
        }
    }
    Err(ExportWriteError::code("EIO", "rename"))
}

enum StreamTarget<W> {
    Regular {
        destination: PathBuf,
        temp_path: PathBuf,
        mode: Option<u32>,
        handle: Option<W>,
        offset: u64,
    },
    Special {
        handle: Option<W>,
    },
}

/// Staged export stream supporting incremental chunk writes, explicit commit,
/// and automatic temp-file cleanup on error, abort, or drop.
pub(crate) struct ActiveExportStream<F: ExportFs> {
    fs: F,
    target: Option<StreamTarget<F::WriteHandle>>,
}

impl<F: ExportFs> ActiveExportStream<F> {
    pub(crate) fn open(
        fs: F,
        target_path: &Path,
        cancel: Option<&AtomicBool>,
    ) -> ExportResult<Self> {
        Self::try_open(fs, target_path, cancel).map_err(|(_, err)| err)
    }

    pub(crate) fn try_open(
        mut fs: F,
        target_path: &Path,
        cancel: Option<&AtomicBool>,
    ) -> std::result::Result<Self, (F, ExportWriteError)> {
        if is_cancelled(cancel) {
            return Err((fs, ExportWriteError::cancelled()));
        }
        let resolved = match resolve_destination(&mut fs, target_path) {
            Ok(resolved) => resolved,
            Err(err) => return Err((fs, err)),
        };
        if is_cancelled(cancel) {
            return Err((fs, ExportWriteError::cancelled()));
        }
        if resolved.special {
            let handle = match fs.open_special_write(&resolved.destination) {
                Ok(handle) => handle,
                Err(err) => return Err((fs, err)),
            };
            return Ok(Self {
                fs,
                target: Some(StreamTarget::Special {
                    handle: Some(handle),
                }),
            });
        }

        let open_mode = if fs.is_windows() {
            0o666
        } else {
            resolved.mode.unwrap_or(0o666)
        };
        let (temp_path, handle) =
            match open_exclusive_temp(&mut fs, &resolved.destination, open_mode, cancel) {
                Ok(opened) => opened,
                Err(err) => return Err((fs, err)),
            };
        Ok(Self {
            fs,
            target: Some(StreamTarget::Regular {
                destination: resolved.destination,
                temp_path,
                mode: resolved.mode,
                handle: Some(handle),
                offset: 0,
            }),
        })
    }

    pub(crate) fn fs_mut(&mut self) -> &mut F {
        &mut self.fs
    }

    pub(crate) fn write_chunk(
        &mut self,
        bytes: &[u8],
        cancel: Option<&AtomicBool>,
    ) -> ExportResult<u64> {
        if is_cancelled(cancel) {
            self.abort();
            return Err(ExportWriteError::cancelled());
        }
        let result = match self.target.as_mut() {
            None => return Err(ExportWriteError::closed("write")),
            Some(StreamTarget::Special { handle }) => {
                let Some(file) = handle.as_mut() else {
                    return Err(ExportWriteError::closed("write"));
                };
                write_all(&mut self.fs, file, bytes, None, cancel)
            }
            Some(StreamTarget::Regular { handle, offset, .. }) => {
                let Some(file) = handle.as_mut() else {
                    return Err(ExportWriteError::closed("write"));
                };
                let written = write_all(&mut self.fs, file, bytes, Some(*offset), cancel);
                if let Ok(n) = written {
                    *offset = offset.saturating_add(n);
                }
                written
            }
        };

        match result {
            Ok(written) => Ok(written),
            Err(err) => {
                self.abort();
                Err(err)
            }
        }
    }

    pub(crate) fn commit(&mut self, cancel: Option<&AtomicBool>) -> ExportResult<()> {
        if is_cancelled(cancel) {
            self.abort();
            return Err(ExportWriteError::cancelled());
        }
        let Some(target) = self.target.take() else {
            return Err(ExportWriteError::closed("close"));
        };
        match target {
            StreamTarget::Special { mut handle } => {
                if let Some(file) = handle.take() {
                    self.fs.close_write(file)?;
                }
                Ok(())
            }
            StreamTarget::Regular {
                destination,
                temp_path,
                mode,
                mut handle,
                ..
            } => {
                if let Some(mut file) = handle.take() {
                    if let Some(target_mode) = mode
                        && let Err(err) = preserve_mode(&mut self.fs, &mut file, target_mode)
                    {
                        let _ = self.fs.close_write(file);
                        let _ = self.fs.unlink(&temp_path);
                        return Err(err);
                    }
                    if is_cancelled(cancel) {
                        let _ = self.fs.close_write(file);
                        let _ = self.fs.unlink(&temp_path);
                        return Err(ExportWriteError::cancelled());
                    }
                    if let Err(err) = self.fs.sync(&mut file) {
                        let _ = self.fs.close_write(file);
                        let _ = self.fs.unlink(&temp_path);
                        return Err(err);
                    }
                    if let Err(err) = self.fs.close_write(file) {
                        let _ = self.fs.unlink(&temp_path);
                        return Err(err);
                    }
                }
                if is_cancelled(cancel) {
                    let _ = self.fs.unlink(&temp_path);
                    return Err(ExportWriteError::cancelled());
                }
                if let Err(err) = rename_into_place(&mut self.fs, &temp_path, &destination, cancel)
                {
                    let _ = self.fs.unlink(&temp_path);
                    return Err(err);
                }
                Ok(())
            }
        }
    }

    pub(crate) fn abort(&mut self) {
        let Some(target) = self.target.take() else {
            return;
        };
        match target {
            StreamTarget::Special { mut handle } => {
                if let Some(file) = handle.take() {
                    let _ = self.fs.close_write(file);
                }
            }
            StreamTarget::Regular {
                temp_path,
                mut handle,
                ..
            } => {
                if let Some(file) = handle.take() {
                    let _ = self.fs.close_write(file);
                }
                let _ = self.fs.unlink(&temp_path);
            }
        }
    }
}

impl<F: ExportFs> Drop for ActiveExportStream<F> {
    fn drop(&mut self) {
        self.abort();
    }
}

pub(crate) fn write_export_with<F: ExportFs>(
    fs: F,
    target_path: &Path,
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> ExportResult<()> {
    let mut stream = ActiveExportStream::open(fs, target_path, cancel)?;
    stream.write_chunk(bytes, cancel)?;
    stream.commit(cancel)
}

pub(crate) fn copy_export_with<F: ExportFs>(
    mut fs: F,
    source_path: &Path,
    target_path: &Path,
    cancel: Option<&AtomicBool>,
) -> ExportResult<()> {
    if is_cancelled(cancel) {
        return Err(ExportWriteError::cancelled());
    }
    let src_handle = fs.open_read(source_path)?;
    let mut stream = match ActiveExportStream::try_open(fs, target_path, cancel) {
        Ok(stream) => stream,
        Err((mut fs, err)) => {
            let _ = fs.close_read(src_handle);
            return Err(err);
        }
    };

    let mut buf = vec![0u8; COPY_BUFFER_BYTES];
    let copy_result = (|| -> ExportResult<()> {
        let mut handle = src_handle;
        loop {
            if is_cancelled(cancel) {
                let _ = stream.fs_mut().close_read(handle);
                return Err(ExportWriteError::cancelled());
            }
            let bytes_read = match stream.fs_mut().read_once(&mut handle, &mut buf) {
                Ok(n) => n,
                Err(err) => {
                    let _ = stream.fs_mut().close_read(handle);
                    return Err(err);
                }
            };
            if bytes_read == 0 {
                break;
            }
            if let Err(err) = stream.write_chunk(&buf[..bytes_read], cancel) {
                let _ = stream.fs_mut().close_read(handle);
                return Err(err);
            }
        }
        // Windows cannot replace an open destination when copying a file onto itself.
        stream.fs_mut().close_read(handle)?;
        Ok(())
    })();

    if let Err(err) = copy_result {
        stream.abort();
        return Err(err);
    }
    stream.commit(cancel)
}
