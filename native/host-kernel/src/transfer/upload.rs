//! Non-blocking temporary upload files, streaming SHA-256 part writers, and atomic
//! collision-safe finalization for remote file transfers.

use napi::bindgen_prelude::{Buffer, Env, Error, PromiseRaw, Result, Uint8Array};
use napi_derive::napi;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::file_io::platform::{EntryKind, EntryMetadata, fstat_file, lstat_path, move_file_new};
use crate::file_io::read::open_resolved_file;
use crate::file_io::write::{close_file, open_exclusive_file, unique_hex_token};

use super::{
    FileWorker, MAX_UPLOAD_READ_BYTES, TransferError, TransferResult, os_error_code, parse_safe_u64,
};

const MAX_COLLISION_ATTEMPTS: usize = 10_000;
const MAX_FILENAME_UTF8_BYTES: usize = 255;
const TEMP_CREATE_RETRIES: usize = 8;
const EXPECTED_UNSET: u64 = u64::MAX;

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativePartWriterOptions {
    pub part_path: String,
    /// Optional exact byte size bound; chunks exceeding it fail with `TRANSFER_SIZE_OVERFLOW`.
    pub declared_size: Option<f64>,
    /// When true, computes a streaming SHA-256 digest while writing chunks.
    pub compute_sha256: Option<bool>,
    /// Unix file permissions (e.g. `0o600` or `0o644`). Ignored on Windows.
    pub mode: Option<u32>,
    /// When true, creates missing parent directories before creating `part_path`.
    pub create_parent_dir: Option<bool>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeTransferFinishResult {
    pub bytes_written: f64,
    pub sha256: Option<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCommitResult {
    pub saved_name: String,
    pub saved_path: String,
}

#[derive(Debug, Clone)]
pub(super) struct PartWriterParams {
    pub(super) part_path: PathBuf,
    pub(super) declared_size: Option<u64>,
    pub(super) compute_sha256: bool,
    pub(super) mode: u32,
    pub(super) create_parent_dir: bool,
}

/// Formats a collision-avoiding filename (`foo (1).ext`, `foo (2).ext`, ...) while
/// keeping UTF-8 byte length <= 255 and preserving the extension.
pub(super) fn format_collision_filename(safe_name: &str, index: usize) -> String {
    if index == 0 {
        return safe_name.to_string();
    }
    let suffix = format!(" ({index})");
    let last_dot = safe_name.rfind('.');
    let has_ext = last_dot.is_some_and(|idx| idx > 0 && idx < safe_name.len() - 1);
    let (stem, ext) = match (has_ext, last_dot) {
        (true, Some(idx)) => (&safe_name[..idx], &safe_name[idx..]),
        _ => (safe_name, ""),
    };
    let full = format!("{stem}{suffix}{ext}");
    if full.len() <= MAX_FILENAME_UTF8_BYTES {
        return full;
    }
    let reserve = suffix.len() + ext.len();
    let max_stem_bytes = MAX_FILENAME_UTF8_BYTES.saturating_sub(reserve).max(1);
    let mut truncated = String::new();
    let mut used = 0usize;
    for ch in stem.chars() {
        let len = ch.len_utf8();
        if used + len > max_stem_bytes {
            break;
        }
        truncated.push(ch);
        used += len;
    }
    let base = if truncated.is_empty() {
        "file"
    } else {
        truncated.as_str()
    };
    format!("{base}{suffix}{ext}")
}

pub(super) fn clear_uploads_sync(folder: &str) -> TransferResult<()> {
    if folder.is_empty() || folder.contains('\0') {
        return Err(TransferError::InvalidArg("Invalid uploads folder path"));
    }
    let dir = Path::new(folder);
    match fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(TransferError::from_io(
                &err,
                "Failed to clear uploads folder",
            ));
        }
    }
    fs::create_dir_all(dir)
        .map_err(|err| TransferError::from_io(&err, "Failed to create uploads folder"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|err| TransferError::from_io(&err, "Failed to set uploads folder mode"))?;
    }
    Ok(())
}

pub(super) struct WriterState {
    pub(super) part_path: PathBuf,
    file: Option<File>,
    file_id: (u64, u64),
    declared_size: Option<u64>,
    bytes_written: u64,
    hasher: Option<Sha256>,
    sha256_hex: Option<String>,
    finished: bool,
    committed: bool,
    cleaned_up: bool,
}

impl WriterState {
    fn new(
        part_path: PathBuf,
        file: File,
        declared_size: Option<u64>,
        compute_sha256: bool,
    ) -> TransferResult<Self> {
        let meta = fstat_file(&file)
            .map_err(|err| TransferError::from_io(&err, "Failed to identify transfer file"))?;
        let file_id = meta.file_id.ok_or(TransferError::RealpathMismatch)?;
        Ok(Self {
            part_path,
            file_id,
            file: Some(file),
            declared_size,
            bytes_written: 0,
            hasher: compute_sha256.then(Sha256::new),
            sha256_hex: None,
            finished: false,
            committed: false,
            cleaned_up: false,
        })
    }

    fn verify_part(&self, meta: &EntryMetadata) -> TransferResult<()> {
        if meta.kind != EntryKind::File
            || meta.file_id != Some(self.file_id)
            || meta.nlink != Some(1)
        {
            return Err(TransferError::RealpathMismatch);
        }
        Ok(())
    }

    fn verify_finished(&self) -> TransferResult<()> {
        if !self.finished || self.cleaned_up || self.committed {
            return Err(TransferError::Closed);
        }
        let meta = lstat_path(&self.part_path)
            .map_err(|err| TransferError::from_io(&err, "Failed to verify transfer file"))?;
        self.verify_part(&meta)?;
        if meta.size != self.bytes_written {
            return Err(TransferError::PersistedSizeMismatch {
                expected: self.bytes_written,
                actual: meta.size,
            });
        }
        Ok(())
    }

    pub(super) fn set_declared_size(&mut self, size: u64) -> TransferResult<()> {
        if self.bytes_written > size {
            return Err(TransferError::SizeOverflow);
        }
        self.declared_size = Some(size);
        Ok(())
    }

    pub(super) fn write_chunk(&mut self, data: &[u8]) -> TransferResult<u64> {
        if self.finished || self.cleaned_up {
            return Err(TransferError::Closed);
        }
        let next = self
            .bytes_written
            .checked_add(data.len() as u64)
            .ok_or(TransferError::SizeOverflow)?;
        if let Some(limit) = self.declared_size
            && next > limit
        {
            return Err(TransferError::SizeOverflow);
        }
        if !data.is_empty() {
            let Some(file) = self.file.as_mut() else {
                return Err(TransferError::Closed);
            };
            file.write_all(data)
                .map_err(|err| TransferError::from_io(&err, "Failed to write transfer chunk"))?;
            if let Some(hasher) = self.hasher.as_mut() {
                hasher.update(data);
            }
            self.bytes_written = next;
        }
        Ok(self.bytes_written)
    }

    pub(super) fn finish(&mut self, sync: bool) -> TransferResult<NativeTransferFinishResult> {
        if self.cleaned_up || self.committed {
            return Err(TransferError::Closed);
        }
        if let Some(expected) = self.declared_size
            && self.bytes_written != expected
        {
            return Err(TransferError::SizeMismatch {
                received: self.bytes_written,
                expected,
            });
        }
        if self.finished {
            return Ok(NativeTransferFinishResult {
                bytes_written: self.bytes_written as f64,
                sha256: self.sha256_hex.clone(),
            });
        }
        let Some(file) = self.file.take() else {
            return Err(TransferError::Closed);
        };
        if sync {
            file.sync_all()
                .map_err(|err| TransferError::from_io(&err, "Failed to sync transfer file"))?;
        }
        let meta = fstat_file(&file)
            .map_err(|err| TransferError::from_io(&err, "Failed to stat transfer file"))?;
        self.verify_part(&meta)?;
        if meta.size != self.bytes_written {
            return Err(TransferError::PersistedSizeMismatch {
                expected: self.bytes_written,
                actual: meta.size,
            });
        }
        close_file(file)
            .map_err(|err| TransferError::from_io(&err, "Failed to close transfer file"))?;

        if let Some(hasher) = self.hasher.take() {
            let digest = hasher.finalize();
            let mut hex = String::with_capacity(64);
            for byte in digest {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{byte:02x}");
            }
            self.sha256_hex = Some(hex);
        }
        self.finished = true;
        Ok(NativeTransferFinishResult {
            bytes_written: self.bytes_written as f64,
            sha256: self.sha256_hex.clone(),
        })
    }

    pub(super) fn read_and_cleanup(&mut self) -> TransferResult<Vec<u8>> {
        self.verify_finished()?;
        let expected =
            usize::try_from(self.bytes_written).map_err(|_| TransferError::SizeOverflow)?;
        if expected > MAX_UPLOAD_READ_BYTES {
            self.cleanup_part_file()?;
            return Err(TransferError::SizeOverflow);
        }
        // Bound the read even if an external writer grows the file after finish.
        let mut bytes = Vec::with_capacity(expected);
        let read_result = (|| {
            let file = open_resolved_file(&self.part_path, false)
                .map_err(|err| TransferError::from_io(&err, "Failed to open completed upload"))?;
            let meta = fstat_file(&file).map_err(|err| {
                TransferError::from_io(&err, "Failed to identify completed upload")
            })?;
            self.verify_part(&meta)?;
            file.take(expected as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|err| TransferError::from_io(&err, "Failed to read completed upload"))
        })();
        self.cleanup_part_file()?;
        read_result?;
        if bytes.len() != expected {
            return Err(TransferError::SizeMismatch {
                received: bytes.len() as u64,
                expected: self.bytes_written,
            });
        }
        Ok(bytes)
    }

    pub(super) fn commit_to_path(&mut self, dest: &Path) -> TransferResult<()> {
        self.verify_finished()?;
        fs::rename(&self.part_path, dest)
            .map_err(|err| TransferError::from_io(&err, "Failed to finalize transfer file"))?;
        self.committed = true;
        Ok(())
    }

    pub(super) fn commit_to_dir(
        &mut self,
        target_dir: &Path,
        safe_name: &str,
        replace: bool,
    ) -> TransferResult<NativeCommitResult> {
        self.verify_finished()?;
        if safe_name.is_empty()
            || matches!(safe_name, "." | "..")
            || (cfg!(windows) && safe_name.contains(':'))
            || safe_name.contains('/')
            || safe_name.contains('\\')
            || safe_name.contains('\0')
        {
            return Err(TransferError::InvalidArg("Invalid destination filename"));
        }
        if replace {
            let dest = target_dir.join(safe_name);
            fs::rename(&self.part_path, &dest)
                .map_err(|err| TransferError::from_io(&err, "Failed to replace target file"))?;
            self.committed = true;
            return Ok(NativeCommitResult {
                saved_name: safe_name.to_string(),
                saved_path: dest.to_string_lossy().into_owned(),
            });
        }
        for attempt in 0..MAX_COLLISION_ATTEMPTS {
            let candidate = format_collision_filename(safe_name, attempt);
            let dest = target_dir.join(&candidate);
            match move_file_new(&self.part_path, &dest) {
                Ok(()) => {
                    self.committed = true;
                    return Ok(NativeCommitResult {
                        saved_name: candidate,
                        saved_path: dest.to_string_lossy().into_owned(),
                    });
                }
                Err(err) if os_error_code(&err) == "EEXIST" => continue,
                Err(err) => {
                    return Err(TransferError::from_io(
                        &err,
                        "Failed to finalize uploaded file",
                    ));
                }
            }
        }
        Err(TransferError::CollisionLimit)
    }

    pub(super) fn abort(&mut self) -> TransferResult<()> {
        self.file = None;
        self.hasher = None;
        self.cleanup_part_file()
    }

    fn cleanup_part_file(&mut self) -> TransferResult<()> {
        if self.cleaned_up || self.committed {
            return Ok(());
        }
        match lstat_path(&self.part_path) {
            Ok(meta) => self.verify_part(&meta)?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                self.cleaned_up = true;
                return Ok(());
            }
            Err(err) => {
                return Err(TransferError::from_io(
                    &err,
                    "Failed to verify transfer part file",
                ));
            }
        }
        match fs::remove_file(&self.part_path) {
            Ok(()) => (),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => {
                return Err(TransferError::from_io(
                    &err,
                    "Failed to remove transfer part file",
                ));
            }
        }
        self.cleaned_up = true;
        Ok(())
    }
}

impl Drop for WriterState {
    fn drop(&mut self) {
        let _ = self.abort();
    }
}

pub(super) fn open_upload_temp_sync(
    folder: &str,
    declared_size: u64,
) -> TransferResult<WriterState> {
    if folder.is_empty() || folder.contains('\0') {
        return Err(TransferError::InvalidArg("Invalid uploads folder path"));
    }
    let dir = Path::new(folder);
    for _ in 0..TEMP_CREATE_RETRIES {
        let part_path = dir.join(format!("{}.part", unique_hex_token(16)));
        match open_exclusive_file(&part_path, 0o600) {
            Ok(file) => {
                return WriterState::new(part_path, file, Some(declared_size), false);
            }
            Err(err) if os_error_code(&err) == "EEXIST" => continue,
            Err(err) => {
                return Err(TransferError::from_io(
                    &err,
                    "Failed to create upload temp file",
                ));
            }
        }
    }
    Err(TransferError::CollisionLimit)
}

pub(super) fn open_part_writer_sync(params: PartWriterParams) -> TransferResult<WriterState> {
    if params.part_path.as_os_str().is_empty() || params.part_path.to_string_lossy().contains('\0')
    {
        return Err(TransferError::InvalidArg("Invalid part file path"));
    }
    if params.create_parent_dir
        && let Some(parent) = params.part_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| TransferError::from_io(&err, "Failed to create destination folder"))?;
    }
    let file = open_exclusive_file(&params.part_path, params.mode)
        .map_err(|err| TransferError::from_io(&err, "Failed to open transfer part file"))?;
    WriterState::new(
        params.part_path,
        file,
        params.declared_size,
        params.compute_sha256,
    )
}

struct WriterShared {
    part_path_str: String,
    bytes_written: AtomicU64,
    expected_size: AtomicU64,
    file: FileWorker<WriterState>,
}

impl WriterShared {
    fn new(state: WriterState) -> Self {
        Self {
            part_path_str: state.part_path.to_string_lossy().into_owned(),
            bytes_written: AtomicU64::new(state.bytes_written),
            expected_size: AtomicU64::new(state.declared_size.unwrap_or(EXPECTED_UNSET)),
            file: FileWorker::new(state),
        }
    }

    fn set_expected_size(&self, size: u64) -> TransferResult<()> {
        if self.bytes_written.load(Ordering::Acquire) > size {
            return Err(TransferError::SizeOverflow);
        }
        self.expected_size.store(size, Ordering::Release);
        Ok(())
    }

    async fn write_chunk(&self, bytes: Vec<u8>) -> Result<f64> {
        let expected = self.expected_size.load(Ordering::Acquire);
        let total = self
            .file
            .run(false, move |state, _| {
                if expected != EXPECTED_UNSET {
                    state.set_declared_size(expected)?;
                }
                state.write_chunk(&bytes)
            })
            .await?;
        self.bytes_written.fetch_max(total, Ordering::Release);
        Ok(total as f64)
    }

    async fn finish(&self, sync: bool) -> Result<NativeTransferFinishResult> {
        let expected = self.expected_size.load(Ordering::Acquire);
        self.file
            .run(false, move |state, _| {
                if expected != EXPECTED_UNSET {
                    state.set_declared_size(expected)?;
                }
                state.finish(sync)
            })
            .await
    }
}

#[napi]
pub struct NativeTransferWriter {
    inner: Arc<WriterShared>,
}

#[napi]
impl NativeTransferWriter {
    #[napi(getter)]
    pub fn bytes_written(&self) -> f64 {
        self.inner.bytes_written.load(Ordering::Acquire) as f64
    }

    #[napi(getter)]
    pub fn part_path(&self) -> String {
        self.inner.part_path_str.clone()
    }

    #[napi]
    pub fn set_expected_size(&self, size: f64) -> Result<()> {
        let parsed = parse_safe_u64(size, "expectedSize must be a non-negative safe integer")
            .map_err(TransferError::into_napi)?;
        self.inner
            .set_expected_size(parsed)
            .map_err(TransferError::into_napi)
    }

    #[napi]
    pub fn write_chunk<'env>(
        &self,
        env: &'env Env,
        data: Uint8Array,
    ) -> Result<PromiseRaw<'env, f64>> {
        if self.inner.file.is_cancelled() {
            return Err(TransferError::Closed.into_napi());
        }
        let bytes = data.as_ref().to_vec();
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.write_chunk(bytes).await })
    }

    #[napi]
    pub fn finish<'env>(
        &self,
        env: &'env Env,
        sync: Option<bool>,
    ) -> Result<PromiseRaw<'env, NativeTransferFinishResult>> {
        let inner = Arc::clone(&self.inner);
        let do_sync = sync.unwrap_or(false);
        env.spawn_future(async move { inner.finish(do_sync).await })
    }

    #[napi]
    pub fn read_and_cleanup<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, Buffer>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move {
            inner
                .file
                .run(true, |state, _| state.read_and_cleanup())
                .await
                .map(Buffer::from)
        })
    }

    #[napi]
    pub fn commit_to_path<'env>(
        &self,
        env: &'env Env,
        dest_path: String,
    ) -> Result<PromiseRaw<'env, ()>> {
        if dest_path.is_empty() || dest_path.contains('\0') {
            return Err(TransferError::InvalidArg("Invalid destination path").into_napi());
        }
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move {
            inner
                .file
                .run(true, move |state, _| {
                    state.commit_to_path(Path::new(&dest_path))
                })
                .await
        })
    }

    #[napi]
    pub fn commit_to_dir<'env>(
        &self,
        env: &'env Env,
        target_dir: String,
        safe_name: String,
        replace: bool,
    ) -> Result<PromiseRaw<'env, NativeCommitResult>> {
        if target_dir.is_empty() || target_dir.contains('\0') {
            return Err(TransferError::InvalidArg("Invalid target directory").into_napi());
        }
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move {
            inner
                .file
                .run(true, move |state, _| {
                    state.commit_to_dir(Path::new(&target_dir), &safe_name, replace)
                })
                .await
        })
    }

    #[napi]
    pub fn cancel(&self) {
        self.inner.file.cancel();
    }

    #[napi]
    pub fn abort<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        inner.file.cancel();
        env.spawn_future(async move { inner.file.close(WriterState::abort).await })
    }
}

#[napi]
pub fn transfer_clear_uploads<'env>(
    env: &'env Env,
    folder: String,
) -> Result<PromiseRaw<'env, ()>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || clear_uploads_sync(&folder))
            .await
            .map_err(|_| Error::from_reason("TRANSFER_IO:EIO: Clear uploads task failed"))?
            .map_err(TransferError::into_napi)
    })
}

#[napi]
pub fn transfer_open_upload_temp<'env>(
    env: &'env Env,
    folder: String,
    declared_size: f64,
) -> Result<PromiseRaw<'env, NativeTransferWriter>> {
    let size = parse_safe_u64(
        declared_size,
        "declaredSize must be a non-negative safe integer",
    )
    .map_err(TransferError::into_napi)?;
    env.spawn_future(async move {
        let state = tokio::task::spawn_blocking(move || open_upload_temp_sync(&folder, size))
            .await
            .map_err(|_| Error::from_reason("TRANSFER_IO:EIO: Upload open task failed"))?
            .map_err(TransferError::into_napi)?;
        Ok(NativeTransferWriter {
            inner: Arc::new(WriterShared::new(state)),
        })
    })
}

#[napi]
pub fn transfer_open_part_writer<'env>(
    env: &'env Env,
    options: NativePartWriterOptions,
) -> Result<PromiseRaw<'env, NativeTransferWriter>> {
    let declared_size = match options.declared_size {
        Some(v) => Some(
            parse_safe_u64(v, "declaredSize must be a non-negative safe integer")
                .map_err(TransferError::into_napi)?,
        ),
        None => None,
    };
    let params = PartWriterParams {
        part_path: PathBuf::from(options.part_path),
        declared_size,
        compute_sha256: options.compute_sha256.unwrap_or(false),
        mode: options.mode.unwrap_or(0o600),
        create_parent_dir: options.create_parent_dir.unwrap_or(false),
    };
    env.spawn_future(async move {
        let state = tokio::task::spawn_blocking(move || open_part_writer_sync(params))
            .await
            .map_err(|_| Error::from_reason("TRANSFER_IO:EIO: Part writer open task failed"))?
            .map_err(TransferError::into_napi)?;
        Ok(NativeTransferWriter {
            inner: Arc::new(WriterShared::new(state)),
        })
    })
}
