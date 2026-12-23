//! Non-blocking bounded file reader and streaming SHA-256 hasher for remote downloads.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use sha2::{Digest, Sha256};

use crate::file_io::platform::{EntryKind, fstat_file, lstat_path, read_once_at, stat_path};
use crate::file_io::read::open_resolved_file;
use crate::host_paths::{
    is_absolute_for_platform, open_nonblocking_readonly, path_key, strip_windows_prefix, within_key,
};

use super::{
    DEFAULT_CHUNK_BYTES, FileWorker, MAX_CHUNK_BYTES, TransferError, TransferResult,
    canonicalize_strip, os_error_code, parse_safe_u64,
};

#[napi(object)]
#[derive(Debug, Clone, Default)]
pub struct NativeDownloadOpenOptions {
    /// Start byte offset within the file (default 0).
    pub offset: Option<f64>,
    /// Optional byte length to read (default `size - offset`).
    pub length: Option<f64>,
    /// When true, confirms `realpath(path) == path` before opening (used by `media.read`).
    pub verify_exact_realpath: Option<bool>,
    /// Optional project root used to enforce symlink containment for relative `raw_path`.
    pub project_path: Option<String>,
    /// Caller-supplied raw path paired with `project_path` to check whether it is relative.
    pub raw_path: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct DownloadOpenParams {
    pub(super) offset: u64,
    pub(super) length: Option<u64>,
    pub(super) verify_exact_realpath: bool,
    pub(super) project_path: Option<String>,
    pub(super) raw_path: Option<String>,
}

impl DownloadOpenParams {
    fn from_options(options: Option<NativeDownloadOpenOptions>) -> TransferResult<Self> {
        let Some(opts) = options else {
            return Ok(Self::default());
        };
        let offset = match opts.offset {
            Some(v) => parse_safe_u64(v, "offset must be a non-negative safe integer")?,
            None => 0,
        };
        let length = match opts.length {
            Some(v) => Some(parse_safe_u64(
                v,
                "length must be a non-negative safe integer",
            )?),
            None => None,
        };
        Ok(Self {
            offset,
            length,
            verify_exact_realpath: opts.verify_exact_realpath.unwrap_or(false),
            project_path: opts.project_path,
            raw_path: opts.raw_path,
        })
    }
}

pub(super) fn is_raw_path_relative(raw_path: &str, is_windows: bool) -> bool {
    if raw_path.is_empty() || raw_path.contains('\0') {
        return false;
    }
    !(raw_path == "~"
        || raw_path.starts_with("~/")
        || raw_path.starts_with("~\\")
        || raw_path.starts_with('/')
        || (is_windows && raw_path.starts_with('\\'))
        || is_absolute_for_platform(raw_path, is_windows))
}

fn map_open_io_error(err: &io::Error, detail: &'static str) -> TransferError {
    match os_error_code(err) {
        "ENOENT" | "ENOTDIR" => TransferError::NotFound,
        "EACCES" | "EPERM" => TransferError::Forbidden,
        "EISDIR" => TransferError::IsDirectory,
        _ => TransferError::from_io(err, detail),
    }
}

#[derive(Debug)]
pub(super) struct DownloadState {
    file: File,
    pub(super) fs_path: String,
    pub(super) size: u64,
    pub(super) mtime_ms: f64,
    pub(super) ctime_ms: f64,
    pub(super) offset: u64,
    pub(super) length: u64,
    cursor: u64,
}

impl DownloadState {
    pub(super) fn open(path: &str, params: DownloadOpenParams) -> TransferResult<Self> {
        if path.is_empty() || path.contains('\0') {
            return Err(TransferError::InvalidArg("Invalid download file path"));
        }
        let is_windows = cfg!(windows);
        let mut target_path = path.to_string();
        let mut restricted = params.verify_exact_realpath;

        if params.verify_exact_realpath {
            let canonical = canonicalize_strip(Path::new(path))
                .map_err(|e| map_open_io_error(&e, "realpath"))?;
            let expected = if is_windows {
                strip_windows_prefix(path)
            } else {
                path.to_string()
            };
            if canonical != expected {
                return Err(TransferError::RealpathMismatch);
            }
            target_path = canonical;
        } else if let (Some(project_path), Some(raw_path)) =
            (params.project_path.as_deref(), params.raw_path.as_deref())
        {
            let trimmed_project = project_path.trim();
            if !trimmed_project.is_empty() && is_raw_path_relative(raw_path, is_windows) {
                let canonical_root =
                    canonicalize_strip(Path::new(trimmed_project)).map_err(|e| {
                        if matches!(os_error_code(&e), "ENOENT" | "ENOTDIR") {
                            TransferError::NotFound
                        } else {
                            TransferError::OutsideProject
                        }
                    })?;
                let canonical_target = canonicalize_strip(Path::new(path)).map_err(|e| {
                    if matches!(os_error_code(&e), "ENOENT" | "ENOTDIR") {
                        TransferError::NotFound
                    } else {
                        TransferError::OutsideProject
                    }
                })?;
                let root_key = path_key(&canonical_root, is_windows);
                let target_key = path_key(&canonical_target, is_windows);
                if !within_key(&root_key, &target_key, is_windows) {
                    return Err(TransferError::OutsideProject);
                }
                target_path = canonical_target;
                restricted = true;
            }
        }

        // Stat first so directories are classified consistently across Windows and Unix
        // before attempting to open the handle.
        let target = Path::new(&target_path);
        let pre_meta = if restricted {
            lstat_path(target)
        } else {
            stat_path(target)
        }
        .map_err(|e| map_open_io_error(&e, "stat"))?;
        match pre_meta.kind {
            EntryKind::Directory => return Err(TransferError::IsDirectory),
            EntryKind::Symlink => return Err(TransferError::RealpathMismatch),
            EntryKind::Other => return Err(TransferError::NotFile),
            EntryKind::File => {}
        }
        let file = if restricted {
            open_resolved_file(target, false)
        } else {
            open_nonblocking_readonly(target)
        }
        .map_err(|e| map_open_io_error(&e, "open"))?;
        let meta = fstat_file(&file).map_err(|e| map_open_io_error(&e, "fstat"))?;
        if meta.kind != EntryKind::File {
            return Err(TransferError::NotFile);
        }
        if restricted {
            // A parent may also have been swapped between authorization and open.
            let real = canonicalize_strip(target).map_err(|_| TransferError::RealpathMismatch)?;
            let current = lstat_path(target).map_err(|_| TransferError::RealpathMismatch)?;
            if real != target_path
                || meta.file_id.is_none()
                || meta.file_id != pre_meta.file_id
                || meta.file_id != current.file_id
            {
                return Err(TransferError::RealpathMismatch);
            }
        }

        if params.offset > meta.size {
            return Err(TransferError::OffsetExceedsSize);
        }
        let available = meta.size - params.offset;
        let length = params.length.map_or(available, |req| req.min(available));

        Ok(Self {
            file,
            fs_path: target_path,
            size: meta.size,
            mtime_ms: meta.mtime_ms,
            ctime_ms: meta.ctime_ms,
            offset: params.offset,
            length,
            cursor: 0,
        })
    }

    pub(super) fn read_at(
        &self,
        relative_offset: u64,
        count: usize,
        cancelled: &AtomicBool,
    ) -> TransferResult<Vec<u8>> {
        if cancelled.load(Ordering::Acquire) {
            return Err(TransferError::Closed);
        }
        if relative_offset >= self.length || count == 0 {
            return Ok(Vec::new());
        }
        let want = (self.length - relative_offset)
            .min(count as u64)
            .min(MAX_CHUNK_BYTES as u64) as usize;
        let file_offset = self
            .offset
            .checked_add(relative_offset)
            .ok_or(TransferError::OffsetExceedsSize)?;
        let mut buf = vec![0u8; want];
        let mut filled = 0usize;
        while filled < want {
            if cancelled.load(Ordering::Acquire) {
                return Err(TransferError::Closed);
            }
            let n = read_once_at(&self.file, &mut buf[filled..], file_offset + filled as u64)
                .map_err(|e| TransferError::from_io(&e, "Failed to read file chunk"))?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buf.truncate(filled);
        Ok(buf)
    }

    pub(super) fn read_next(
        &mut self,
        max_bytes: usize,
        cancelled: &AtomicBool,
    ) -> TransferResult<Option<Vec<u8>>> {
        if cancelled.load(Ordering::Acquire) {
            return Err(TransferError::Closed);
        }
        if self.cursor >= self.length {
            return Ok(None);
        }
        let want =
            (self.length - self.cursor).min(max_bytes.clamp(1, MAX_CHUNK_BYTES) as u64) as usize;
        let chunk = self.read_at(self.cursor, want, cancelled)?;
        if chunk.len() < want {
            return Err(TransferError::EndedEarly {
                sent: self.cursor + chunk.len() as u64,
                expected: self.length,
            });
        }
        self.cursor += chunk.len() as u64;
        Ok(Some(chunk))
    }

    pub(super) fn hash_sha256(&self, cancelled: &AtomicBool) -> TransferResult<String> {
        let mut hasher = Sha256::new();
        let mut scratch = vec![0u8; DEFAULT_CHUNK_BYTES];
        let mut remaining = self.length;
        let mut pos = self.offset;
        while remaining > 0 {
            if cancelled.load(Ordering::Acquire) {
                return Err(TransferError::Closed);
            }
            let want = remaining.min(scratch.len() as u64) as usize;
            let n = read_once_at(&self.file, &mut scratch[..want], pos)
                .map_err(|e| TransferError::from_io(&e, "Failed to hash file"))?;
            if n == 0 {
                return Err(TransferError::EndedEarly {
                    sent: self.length - remaining,
                    expected: self.length,
                });
            }
            hasher.update(&scratch[..n]);
            pos += n as u64;
            remaining -= n as u64;
        }
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        Ok(hex)
    }
}

struct ReaderShared {
    size: u64,
    mtime_ms: f64,
    ctime_ms: f64,
    offset: u64,
    length: u64,
    fs_path: String,
    worker: FileWorker<DownloadState>,
}

impl ReaderShared {
    fn new(state: DownloadState) -> Self {
        Self {
            size: state.size,
            mtime_ms: state.mtime_ms,
            ctime_ms: state.ctime_ms,
            offset: state.offset,
            length: state.length,
            fs_path: state.fs_path.clone(),
            worker: FileWorker::new(state),
        }
    }

    async fn read_at(&self, relative_offset: u64, count: usize) -> Result<Buffer> {
        self.worker
            .run(false, move |state, cancel| {
                state.read_at(relative_offset, count, cancel)
            })
            .await
            .map(Buffer::from)
    }

    async fn read_next(&self, max_bytes: Option<u32>) -> Result<Option<Buffer>> {
        let want = max_bytes.map_or(DEFAULT_CHUNK_BYTES, |n| n as usize);
        self.worker
            .run(false, move |state, cancel| state.read_next(want, cancel))
            .await
            .map(|chunk| chunk.map(Buffer::from))
    }

    async fn hash_sha256(&self) -> Result<String> {
        self.worker
            .run(false, |state, cancel| state.hash_sha256(cancel))
            .await
    }
}

#[napi]
pub struct NativeTransferReader {
    inner: Arc<ReaderShared>,
}

#[napi]
impl NativeTransferReader {
    #[napi(getter)]
    pub fn size(&self) -> f64 {
        self.inner.size as f64
    }

    #[napi(getter)]
    pub fn mtime_ms(&self) -> f64 {
        self.inner.mtime_ms
    }

    #[napi(getter)]
    pub fn ctime_ms(&self) -> f64 {
        self.inner.ctime_ms
    }

    #[napi(getter)]
    pub fn offset(&self) -> f64 {
        self.inner.offset as f64
    }

    #[napi(getter)]
    pub fn length(&self) -> f64 {
        self.inner.length as f64
    }

    #[napi(getter)]
    pub fn fs_path(&self) -> String {
        self.inner.fs_path.clone()
    }

    #[napi]
    pub fn read_at<'env>(
        &self,
        env: &'env Env,
        relative_offset: f64,
        count: u32,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let rel = parse_safe_u64(
            relative_offset,
            "relativeOffset must be a non-negative safe integer",
        )
        .map_err(TransferError::into_napi)?;
        let want = (count as usize).min(MAX_CHUNK_BYTES);
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.read_at(rel, want).await })
    }

    #[napi]
    pub fn read_next<'env>(
        &self,
        env: &'env Env,
        max_bytes: Option<u32>,
    ) -> Result<PromiseRaw<'env, Option<Buffer>>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.read_next(max_bytes).await })
    }

    #[napi]
    pub fn hash_sha256<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, String>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.hash_sha256().await })
    }

    #[napi]
    pub fn cancel(&self) {
        self.inner.worker.cancel();
    }

    #[napi]
    pub fn close<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.worker.close(|_| Ok(())).await })
    }
}

#[napi]
pub fn transfer_open_download_file<'env>(
    env: &'env Env,
    path: String,
    options: Option<NativeDownloadOpenOptions>,
) -> Result<PromiseRaw<'env, NativeTransferReader>> {
    let params = DownloadOpenParams::from_options(options).map_err(TransferError::into_napi)?;
    env.spawn_future(async move {
        let state = tokio::task::spawn_blocking(move || DownloadState::open(&path, params))
            .await
            .map_err(|_| Error::from_reason("TRANSFER_IO:EIO: Download open task failed"))?
            .map_err(TransferError::into_napi)?;
        Ok(NativeTransferReader {
            inner: Arc::new(ReaderShared::new(state)),
        })
    })
}
