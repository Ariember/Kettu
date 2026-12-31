//! Streaming constant-memory receiver/writer with exclusive temporary staging,
//! incremental SHA-256 hashing, exact version conflict checks, and atomic
//! publication confined to a broker-authorized root directory.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::transport::transfer::{
    MAX_CHUNK_BYTES, MAX_COLLISION_ATTEMPTS, MAX_TRANSFER_BYTES, TransferError,
    finalize_sha256_hex, format_collision_filename, join_single_child_name, normalize_sha256_hex,
};

use super::fs_ops::{
    AuthorizedRoot, EntryKind, STREAM_PART_PREFIX, close_file, fstat_entry, is_taken_io,
    lstat_entry, map_open_io_error, mtimes_match, open_exclusive_file, open_resolved_file,
    os_error_code, rename_new, resolve_or_create_subdir, safe_remove_owned_file,
    strip_windows_prefix, transfer_error_from_io, unique_hex_token, validate_destination_filename,
    verify_dir_unchanged,
};
use super::protocol::DEFAULT_IDLE_TIMEOUT;
use super::reader::stream_hash_range;
use super::{StreamError, StreamResult};

const TEMP_CREATE_RETRIES: usize = 8;
const DEFAULT_STAGING_MODE: u32 = 0o600;

/// Publication strategy applied atomically after size, fsync, and SHA-256 checks succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishMode {
    /// Atomic exclusive creation; fails with [`StreamError::Conflict`] if destination exists.
    CreateNew,
    /// Collision-safe no-overwrite publication (`foo (1).ext`, ...), matching inbox and rename push.
    RenameOnCollision,
    /// Replaces an existing regular single-link file only if its on-disk SHA-256 matches
    /// `expected_sha256`; fails with [`StreamError::Conflict`] on mismatch or
    /// `TransferError::NotFound` if missing.
    ReplaceExactVersion { expected_sha256: String },
    /// Atomically replaces an existing regular single-link file (or creates it if absent).
    /// Rejects directories, symlinks, reparse points, and hardlinked targets.
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteProgress {
    pub bytes_written: u64,
    pub declared_size: Option<u64>,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishOutcome {
    pub saved_name: String,
    pub saved_path: PathBuf,
    pub display_path: String,
    pub bytes_written: u64,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct WriterOpenOptions {
    /// Single-segment target filename inside the authorized target directory.
    pub filename: String,
    /// Optional relative POSIX-style subdirectory inside the authorized root.
    pub target_subdir: Option<String>,
    /// When true, creates missing segments of `target_subdir` strictly inside the root.
    pub create_subdir: bool,
    /// Optional exact byte size declared upfront.
    pub declared_size: Option<u64>,
    /// Optional expected 64-char hex SHA-256 checked before atomic publication.
    pub expected_sha256: Option<String>,
    /// Maximum total bytes accepted (defaults to `MAX_TRANSFER_BYTES`).
    pub max_bytes: u64,
    /// Maximum chunk size per `write_chunk` call (defaults to `MAX_CHUNK_BYTES`).
    pub max_chunk_bytes: usize,
    /// Unix permission mode for the staged file (defaults to `0o600`).
    pub mode: u32,
    /// Whether to `sync_all()` the staged file before atomic publication (default `true`).
    pub sync_on_finish: bool,
    /// Sliding idle timeout (defaults to `DEFAULT_IDLE_TIMEOUT`).
    pub idle_timeout: Option<Duration>,
}

impl WriterOpenOptions {
    pub fn new(filename: impl Into<String>) -> Self {
        Self {
            filename: filename.into(),
            target_subdir: None,
            create_subdir: false,
            declared_size: None,
            expected_sha256: None,
            max_bytes: MAX_TRANSFER_BYTES,
            max_chunk_bytes: MAX_CHUNK_BYTES,
            mode: DEFAULT_STAGING_MODE,
            sync_on_finish: true,
            idle_timeout: None,
        }
    }
}

pub struct TransferWriter {
    root: AuthorizedRoot,
    target_dir: PathBuf,
    target_dir_id: Option<(u64, u64)>,
    filename: String,
    part_path: PathBuf,
    part_file_id: (u64, u64),
    file: Option<File>,
    declared_size: Option<u64>,
    expected_sha256: Option<String>,
    max_bytes: u64,
    max_chunk_bytes: usize,
    sync_on_finish: bool,
    bytes_written: u64,
    hasher: Option<Sha256>,
    committed: bool,
    cleaned_up: bool,
    cancelled: Arc<AtomicBool>,
    idle_timeout: Duration,
    expires_at: Instant,
}

impl TransferWriter {
    pub fn open(root: &AuthorizedRoot, options: WriterOpenOptions) -> StreamResult<Self> {
        Self::open_at(root, options, Instant::now())
    }

    pub fn open_at(
        root: &AuthorizedRoot,
        options: WriterOpenOptions,
        now: Instant,
    ) -> StreamResult<Self> {
        if options.max_chunk_bytes == 0 || options.max_chunk_bytes > MAX_CHUNK_BYTES {
            return Err(TransferError::InvalidArg("Invalid max_chunk_bytes limit").into());
        }
        if options.max_bytes > MAX_TRANSFER_BYTES {
            return Err(TransferError::InvalidArg("max_bytes exceeds MAX_TRANSFER_BYTES").into());
        }
        if let Some(declared) = options.declared_size
            && declared > options.max_bytes
        {
            return Err(TransferError::SizeOverflow.into());
        }

        let filename = validate_destination_filename(&options.filename)?;
        let expected_sha256 = match options.expected_sha256.as_deref() {
            Some(raw) => Some(normalize_sha256_hex(raw)?),
            None => None,
        };

        let (target_dir, target_dir_id) = resolve_or_create_subdir(
            root,
            options.target_subdir.as_deref(),
            options.create_subdir,
        )?;
        // Validate the destination joins as a single direct child of `target_dir`.
        if join_single_child_name(&target_dir, &filename).is_none() {
            return Err(TransferError::OutsideProject.into());
        }

        let (part_path, file) = create_staging_part(&target_dir, options.mode)?;
        let open_meta = match fstat_entry(&file) {
            Ok(meta) => meta,
            Err(err) => {
                drop(file);
                let _ = fs::remove_file(&part_path);
                return Err(transfer_error_from_io(&err, "Failed to stat staging file").into());
            }
        };
        if open_meta.kind != EntryKind::File || open_meta.nlink != Some(1) {
            drop(file);
            return Err(TransferError::RealpathMismatch.into());
        }
        let Some(part_file_id) = open_meta.file_id else {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(TransferError::RealpathMismatch.into());
        };

        let idle_timeout = options.idle_timeout.unwrap_or(DEFAULT_IDLE_TIMEOUT);
        Ok(Self {
            root: root.clone(),
            target_dir,
            target_dir_id,
            filename,
            part_path,
            part_file_id,
            file: Some(file),
            declared_size: options.declared_size,
            expected_sha256,
            max_bytes: options.max_bytes,
            max_chunk_bytes: options.max_chunk_bytes,
            sync_on_finish: options.sync_on_finish,
            bytes_written: 0,
            hasher: Some(Sha256::new()),
            committed: false,
            cleaned_up: false,
            cancelled: Arc::new(AtomicBool::new(false)),
            idle_timeout,
            expires_at: now + idle_timeout,
        })
    }

    pub fn part_path(&self) -> &Path {
        &self.part_path
    }

    pub fn filename(&self) -> &str {
        &self.filename
    }

    pub fn progress(&self) -> WriteProgress {
        WriteProgress {
            bytes_written: self.bytes_written,
            declared_size: self.declared_size,
            max_bytes: self.max_bytes,
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    pub fn expires_at(&self) -> Instant {
        self.expires_at
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        now >= self.expires_at
    }

    pub fn set_expected_size(&mut self, expected_size: u64) -> StreamResult<()> {
        self.set_expected_size_at(expected_size, Instant::now())
    }

    pub fn set_expected_size_at(&mut self, expected_size: u64, now: Instant) -> StreamResult<()> {
        self.check_writable(now)?;
        if expected_size > self.max_bytes || self.bytes_written > expected_size {
            return Err(TransferError::SizeOverflow.into());
        }
        self.declared_size = Some(expected_size);
        self.touch(now);
        Ok(())
    }

    pub fn write_chunk(&mut self, data: &[u8]) -> StreamResult<WriteProgress> {
        self.write_chunk_at(data, Instant::now())
    }

    /// Streams one bounded frame directly to the temporary staging file while
    /// updating the incremental SHA-256 digest.
    pub fn write_chunk_at(&mut self, data: &[u8], now: Instant) -> StreamResult<WriteProgress> {
        self.check_writable(now)?;
        if data.len() > self.max_chunk_bytes {
            return Err(StreamError::FrameTooLarge {
                received: data.len(),
                limit: self.max_chunk_bytes,
            });
        }
        let next = self
            .bytes_written
            .checked_add(data.len() as u64)
            .ok_or(TransferError::SizeOverflow)?;
        if next > self.max_bytes {
            return Err(TransferError::SizeOverflow.into());
        }
        if let Some(declared) = self.declared_size
            && next > declared
        {
            return Err(TransferError::SizeOverflow.into());
        }
        if !data.is_empty() {
            let Some(file) = self.file.as_mut() else {
                return Err(TransferError::Closed.into());
            };
            file.write_all(data)
                .map_err(|err| transfer_error_from_io(&err, "Failed to write staging chunk"))?;
            if let Some(hasher) = self.hasher.as_mut() {
                hasher.update(data);
            }
            self.bytes_written = next;
        }
        self.touch(now);
        Ok(self.progress())
    }

    pub fn finish_and_publish(&mut self, publish: PublishMode) -> StreamResult<PublishOutcome> {
        self.finish_and_publish_at(publish, Instant::now())
    }

    /// Flushes/syncs the staging file, verifies declared size, persisted disk
    /// size, file identity, and final SHA-256 digest, then atomically publishes
    /// the file according to `publish`. Cleans up the staging file on error.
    pub fn finish_and_publish_at(
        &mut self,
        publish: PublishMode,
        now: Instant,
    ) -> StreamResult<PublishOutcome> {
        self.check_writable(now)?;

        if let Some(expected) = self.declared_size
            && self.bytes_written != expected
        {
            let _ = self.abort();
            return Err(TransferError::SizeMismatch {
                received: self.bytes_written,
                expected,
            }
            .into());
        }

        let Some(file) = self.file.take() else {
            return Err(TransferError::Closed.into());
        };
        let Some(hasher) = self.hasher.take() else {
            drop(file);
            return Err(TransferError::Closed.into());
        };

        let verify_handle = (|| -> StreamResult<()> {
            if self.sync_on_finish {
                file.sync_all()
                    .map_err(|err| transfer_error_from_io(&err, "Failed to sync staging file"))?;
            }
            let meta = fstat_entry(&file)
                .map_err(|err| transfer_error_from_io(&err, "Failed to stat staging file"))?;
            if meta.kind != EntryKind::File
                || meta.file_id != Some(self.part_file_id)
                || meta.nlink != Some(1)
            {
                return Err(TransferError::RealpathMismatch.into());
            }
            if meta.size != self.bytes_written {
                return Err(TransferError::PersistedSizeMismatch {
                    expected: self.bytes_written,
                    actual: meta.size,
                }
                .into());
            }
            Ok(())
        })();

        if let Err(err) = verify_handle {
            drop(file);
            let _ = self.cleanup_staging();
            return Err(err);
        }

        if let Err(err) = close_file(file) {
            let _ = self.cleanup_staging();
            return Err(transfer_error_from_io(&err, "Failed to close staging file").into());
        }

        let actual_sha256 = finalize_sha256_hex(hasher);
        if let Some(ref expected) = self.expected_sha256
            && &actual_sha256 != expected
        {
            let _ = self.cleanup_staging();
            return Err(StreamError::HashMismatch);
        }

        if self.is_cancelled() {
            let _ = self.cleanup_staging();
            return Err(StreamError::Cancelled);
        }

        let publish_res = self.publish_staged(&publish);
        match publish_res {
            Ok((saved_name, saved_path)) => {
                self.committed = true;
                self.cleaned_up = true;
                let raw_display = saved_path.to_string_lossy().into_owned();
                let display_path = if cfg!(windows) {
                    strip_windows_prefix(&raw_display)
                } else {
                    raw_display
                };
                Ok(PublishOutcome {
                    saved_name,
                    saved_path,
                    display_path,
                    bytes_written: self.bytes_written,
                    sha256: actual_sha256,
                })
            }
            Err(err) => {
                let _ = self.cleanup_staging();
                Err(err)
            }
        }
    }

    /// Cancels this writer, closes the file handle, and safely removes the
    /// uncommitted staging file if it still matches our created file identity.
    pub fn abort(&mut self) -> StreamResult<()> {
        self.cancel();
        self.file = None;
        self.hasher = None;
        self.cleanup_staging()
    }

    fn check_writable(&self, now: Instant) -> StreamResult<()> {
        if self.committed || self.cleaned_up {
            return Err(TransferError::Closed.into());
        }
        if self.is_cancelled() {
            return Err(StreamError::Cancelled);
        }
        if self.is_expired(now) {
            return Err(StreamError::TimedOut);
        }
        Ok(())
    }

    fn touch(&mut self, now: Instant) {
        self.expires_at = now + self.idle_timeout;
    }

    fn verify_staging_on_disk(&self) -> StreamResult<()> {
        verify_dir_unchanged(&self.root, &self.target_dir, self.target_dir_id)?;
        let meta = lstat_entry(&self.part_path)
            .map_err(|err| transfer_error_from_io(&err, "Failed to verify staging file"))?;
        if meta.kind != EntryKind::File
            || meta.file_id != Some(self.part_file_id)
            || meta.nlink != Some(1)
        {
            return Err(TransferError::RealpathMismatch.into());
        }
        if meta.size != self.bytes_written {
            return Err(TransferError::PersistedSizeMismatch {
                expected: self.bytes_written,
                actual: meta.size,
            }
            .into());
        }
        Ok(())
    }

    fn publish_staged(&self, publish: &PublishMode) -> StreamResult<(String, PathBuf)> {
        self.verify_staging_on_disk()?;
        match publish {
            PublishMode::CreateNew => {
                let dest = join_single_child_name(&self.target_dir, &self.filename)
                    .ok_or(TransferError::OutsideProject)?;
                if fs::symlink_metadata(&dest).is_ok() {
                    return Err(StreamError::Conflict("Destination file already exists"));
                }
                match rename_new(&self.part_path, &dest) {
                    Ok(()) => Ok((self.filename.clone(), dest)),
                    Err(err)
                        if is_taken_io(&err)
                            || (cfg!(windows)
                                && os_error_code(&err) == "EACCES"
                                && fs::symlink_metadata(&dest).is_ok()) =>
                    {
                        Err(StreamError::Conflict("Destination file already exists"))
                    }
                    Err(err) => {
                        Err(transfer_error_from_io(&err, "Failed to publish staged file").into())
                    }
                }
            }
            PublishMode::RenameOnCollision => {
                for attempt in 0..MAX_COLLISION_ATTEMPTS {
                    let candidate = format_collision_filename(&self.filename, attempt);
                    let dest = join_single_child_name(&self.target_dir, &candidate)
                        .ok_or(TransferError::OutsideProject)?;
                    if fs::symlink_metadata(&dest).is_ok() {
                        continue;
                    }
                    match rename_new(&self.part_path, &dest) {
                        Ok(()) => return Ok((candidate, dest)),
                        Err(err) if is_taken_io(&err) => continue,
                        Err(err)
                            if cfg!(windows)
                                && os_error_code(&err) == "EACCES"
                                && fs::symlink_metadata(&dest).is_ok() =>
                        {
                            continue;
                        }
                        Err(err) => {
                            return Err(transfer_error_from_io(
                                &err,
                                "Failed to publish staged file",
                            )
                            .into());
                        }
                    }
                }
                Err(TransferError::CollisionLimit.into())
            }
            PublishMode::ReplaceExactVersion { expected_sha256 } => {
                let expected = normalize_sha256_hex(expected_sha256)?;
                let dest = join_single_child_name(&self.target_dir, &self.filename)
                    .ok_or(TransferError::OutsideProject)?;
                let (dest_id, dest_size, dest_modified) = verify_existing_target_version(
                    &dest,
                    &expected,
                    self.max_bytes,
                    &self.cancelled,
                )?;

                // Re-verify both staging file and target identity immediately before atomic swap.
                self.verify_staging_on_disk()?;
                let latest = lstat_entry(&dest)
                    .map_err(|err| map_open_io_error(&err, "re-stat versioned destination"))?;
                if latest.kind != EntryKind::File || latest.nlink != Some(1) {
                    return Err(StreamError::PathRejected(
                        "Destination is not a regular single-link file",
                    ));
                }
                if latest.file_id != dest_id
                    || latest.size != dest_size
                    || !mtimes_match(latest.modified, dest_modified)
                {
                    return Err(StreamError::Conflict(
                        "Destination file changed before atomic replace",
                    ));
                }
                fs::rename(&self.part_path, &dest).map_err(|err| {
                    transfer_error_from_io(&err, "Failed to replace destination file")
                })?;
                Ok((self.filename.clone(), dest))
            }
            PublishMode::Replace => {
                let dest = join_single_child_name(&self.target_dir, &self.filename)
                    .ok_or(TransferError::OutsideProject)?;
                match lstat_entry(&dest) {
                    Ok(meta) => match meta.kind {
                        EntryKind::Symlink => {
                            return Err(StreamError::PathRejected(
                                "Refusing to replace symlink or reparse point",
                            ));
                        }
                        EntryKind::Directory => return Err(TransferError::IsDirectory.into()),
                        EntryKind::Other => return Err(TransferError::NotFile.into()),
                        EntryKind::File if meta.nlink != Some(1) => {
                            return Err(StreamError::PathRejected(
                                "Refusing to replace hardlinked target file",
                            ));
                        }
                        EntryKind::File => {}
                    },
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => return Err(map_open_io_error(&err, "stat replace target")),
                }
                fs::rename(&self.part_path, &dest).map_err(|err| {
                    transfer_error_from_io(&err, "Failed to replace destination file")
                })?;
                Ok((self.filename.clone(), dest))
            }
        }
    }

    fn cleanup_staging(&mut self) -> StreamResult<()> {
        if self.cleaned_up || self.committed {
            return Ok(());
        }
        let res = safe_remove_owned_file(&self.part_path, self.part_file_id);
        if res.is_ok() {
            self.cleaned_up = true;
        }
        res
    }
}

impl Drop for TransferWriter {
    fn drop(&mut self) {
        let _ = self.abort();
    }
}

fn create_staging_part(dir: &Path, mode: u32) -> StreamResult<(PathBuf, File)> {
    for _ in 0..TEMP_CREATE_RETRIES {
        let name = format!("{STREAM_PART_PREFIX}{}.part", unique_hex_token(12));
        let candidate = join_single_child_name(dir, &name).ok_or(TransferError::OutsideProject)?;
        match open_exclusive_file(&candidate, mode) {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if is_taken_io(&err) => continue,
            Err(err) => {
                return Err(transfer_error_from_io(&err, "Failed to create staging file").into());
            }
        }
    }
    Err(TransferError::CollisionLimit.into())
}

fn verify_existing_target_version(
    dest: &Path,
    expected_sha256: &str,
    max_bytes: u64,
    cancelled: &AtomicBool,
) -> StreamResult<(Option<(u64, u64)>, u64, Option<std::time::SystemTime>)> {
    let pre = lstat_entry(dest).map_err(|err| map_open_io_error(&err, "stat destination"))?;
    match pre.kind {
        EntryKind::Symlink => {
            return Err(StreamError::PathRejected(
                "Refusing to replace symlink or reparse point",
            ));
        }
        EntryKind::Directory => return Err(TransferError::IsDirectory.into()),
        EntryKind::Other => return Err(TransferError::NotFile.into()),
        EntryKind::File if pre.nlink != Some(1) => {
            return Err(StreamError::PathRejected(
                "Refusing to replace hardlinked destination file",
            ));
        }
        EntryKind::File => {}
    }
    let file = open_resolved_file(dest, false)
        .map_err(|err| map_open_io_error(&err, "open destination for version check"))?;
    let opened = fstat_entry(&file)
        .map_err(|err| map_open_io_error(&err, "fstat destination for version check"))?;
    if opened.kind != EntryKind::File || opened.nlink != Some(1) {
        drop(file);
        return Err(StreamError::PathRejected(
            "Destination is not a regular single-link file",
        ));
    }
    if opened.file_id != pre.file_id {
        drop(file);
        return Err(StreamError::Conflict(
            "Destination identity changed during version check",
        ));
    }
    if opened.size > max_bytes {
        drop(file);
        return Err(StreamError::Conflict(
            "Destination exceeds version check size limit",
        ));
    }
    let actual_sha = stream_hash_range(&file, 0, opened.size, cancelled)?;
    let after = fstat_entry(&file)
        .map_err(|err| map_open_io_error(&err, "re-fstat destination after version hash"))?;
    close_file(file)
        .map_err(|err| transfer_error_from_io(&err, "Failed to close destination handle"))?;

    if after.size != opened.size || !mtimes_match(after.modified, opened.modified) {
        return Err(StreamError::Conflict(
            "Destination file changed during version check",
        ));
    }
    if actual_sha != expected_sha256 {
        return Err(StreamError::Conflict(
            "Destination file SHA-256 does not match expected version",
        ));
    }
    Ok((opened.file_id, opened.size, opened.modified))
}
