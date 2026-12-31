//! Streaming constant-memory source file reader confined to a broker-authorized
//! root directory.
//!
//! Enforces symlink/reparse rejection, handle-identity verification, bounded
//! chunk frames, exact file version/conflict checks, cancellation, and sliding
//! idle timeouts.

use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};

use crate::transport::transfer::{
    DEFAULT_CHUNK_BYTES, MAX_CHUNK_BYTES, MAX_TRANSFER_BYTES, TransferError, finalize_sha256_hex,
    normalize_sha256_hex,
};

use super::fs_ops::{
    AuthorizedRoot, EntryKind, fstat_entry, lstat_entry, map_open_io_error, mtimes_match,
    open_resolved_file, path_key, read_once_at, resolve_existing_file, transfer_error_from_io,
};
use super::protocol::DEFAULT_IDLE_TIMEOUT;
use super::{StreamError, StreamResult};

/// Optional expected file version checked against the opened handle before
/// streaming begins. Any mismatch fails with [`StreamError::Conflict`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpectedFileVersion {
    pub size: Option<u64>,
    pub mtime_ms: Option<u64>,
    pub sha256: Option<String>,
}

/// Snapshot of the opened source file's identity and version captured at open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileVersionSnapshot {
    pub size: u64,
    pub mtime_ms: u64,
    pub file_id: (u64, u64),
}

/// Public metadata returned to the broker when a source reader opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMetadata {
    pub filename: String,
    pub size: u64,
    pub offset: u64,
    pub length: u64,
    pub mtime_ms: u64,
    pub version: FileVersionSnapshot,
}

#[derive(Debug, Clone)]
pub struct SourceOpenOptions {
    /// Relative POSIX-style path inside the broker-authorized root.
    pub relative_path: String,
    /// Optional start byte offset within the file (default 0).
    pub offset: u64,
    /// Optional byte length to stream (default `size - offset`).
    pub length: Option<u64>,
    /// Upper bound on streamed transfer length (default `MAX_TRANSFER_BYTES`).
    pub max_bytes: u64,
    /// Upper bound per chunk frame (default `MAX_CHUNK_BYTES`).
    pub max_chunk_bytes: usize,
    /// When true, rejects hardlinked source files (`nlink != 1`).
    pub require_single_link: bool,
    /// Optional expected file version enforced before streaming.
    pub expected_version: Option<ExpectedFileVersion>,
    /// Sliding idle timeout (defaults to `DEFAULT_IDLE_TIMEOUT`).
    pub idle_timeout: Option<Duration>,
}

impl SourceOpenOptions {
    pub fn new(relative_path: impl Into<String>) -> Self {
        Self {
            relative_path: relative_path.into(),
            offset: 0,
            length: None,
            max_bytes: MAX_TRANSFER_BYTES,
            max_chunk_bytes: MAX_CHUNK_BYTES,
            require_single_link: false,
            expected_version: None,
            idle_timeout: None,
        }
    }
}

pub struct SourceReader {
    file: File,
    filename: String,
    snapshot: FileVersionSnapshot,
    modified: Option<SystemTime>,
    offset: u64,
    length: u64,
    cursor: u64,
    max_chunk_bytes: usize,
    hasher: Option<Sha256>,
    finished_sha256: Option<String>,
    cancelled: Arc<AtomicBool>,
    idle_timeout: Duration,
    expires_at: Instant,
}

impl SourceReader {
    pub fn open(root: &AuthorizedRoot, options: SourceOpenOptions) -> StreamResult<Self> {
        Self::open_at(root, options, Instant::now())
    }

    pub fn open_at(
        root: &AuthorizedRoot,
        options: SourceOpenOptions,
        now: Instant,
    ) -> StreamResult<Self> {
        if options.max_chunk_bytes == 0 || options.max_chunk_bytes > MAX_CHUNK_BYTES {
            return Err(TransferError::InvalidArg("Invalid max_chunk_bytes limit").into());
        }
        if options.max_bytes > MAX_TRANSFER_BYTES {
            return Err(TransferError::InvalidArg("max_bytes exceeds MAX_TRANSFER_BYTES").into());
        }

        let (canonical, pre_meta) = resolve_existing_file(root, &options.relative_path)?;
        if options.require_single_link && pre_meta.nlink != Some(1) {
            return Err(StreamError::PathRejected(
                "Refusing to stream hardlinked source file",
            ));
        }

        let file = open_resolved_file(&canonical, false)
            .map_err(|err| map_open_io_error(&err, "open source file"))?;
        let post_meta =
            fstat_entry(&file).map_err(|err| map_open_io_error(&err, "fstat source file"))?;
        if post_meta.kind != EntryKind::File {
            return Err(TransferError::NotFile.into());
        }
        if options.require_single_link && post_meta.nlink != Some(1) {
            return Err(StreamError::PathRejected(
                "Refusing to stream hardlinked source file",
            ));
        }

        // Re-verify canonical path and lstat identity after opening to close TOCTOU swaps.
        let current_lstat = lstat_entry(&canonical).map_err(|_| TransferError::RealpathMismatch)?;
        let current_canon =
            fs::canonicalize(&canonical).map_err(|_| TransferError::RealpathMismatch)?;
        let file_id = post_meta.file_id.ok_or(TransferError::RealpathMismatch)?;
        if path_key(&current_canon) != path_key(&canonical)
            || pre_meta.file_id != Some(file_id)
            || current_lstat.file_id != Some(file_id)
        {
            return Err(TransferError::RealpathMismatch.into());
        }

        if options.offset > post_meta.size {
            return Err(TransferError::OffsetExceedsSize.into());
        }
        let available = post_meta.size - options.offset;
        let length = options.length.map_or(available, |req| req.min(available));
        if length > options.max_bytes {
            return Err(TransferError::SizeOverflow.into());
        }

        let snapshot = FileVersionSnapshot {
            size: post_meta.size,
            mtime_ms: post_meta.mtime_ms,
            file_id,
        };
        let filename = extract_filename(&canonical)?;
        let idle_timeout = options.idle_timeout.unwrap_or(DEFAULT_IDLE_TIMEOUT);
        let cancelled = Arc::new(AtomicBool::new(false));

        if let Some(expected) = options.expected_version {
            verify_expected_version(&file, &snapshot, post_meta.modified, &expected, &cancelled)?;
        }

        Ok(Self {
            file,
            filename,
            snapshot,
            modified: post_meta.modified,
            offset: options.offset,
            length,
            cursor: 0,
            max_chunk_bytes: options.max_chunk_bytes,
            hasher: Some(Sha256::new()),
            finished_sha256: None,
            cancelled,
            idle_timeout,
            expires_at: now + idle_timeout,
        })
    }

    pub fn metadata(&self) -> SourceMetadata {
        SourceMetadata {
            filename: self.filename.clone(),
            size: self.snapshot.size,
            offset: self.offset,
            length: self.length,
            mtime_ms: self.snapshot.mtime_ms,
            version: self.snapshot,
        }
    }

    pub fn cursor(&self) -> u64 {
        self.cursor
    }

    pub fn length(&self) -> u64 {
        self.length
    }

    pub fn finished_sha256(&self) -> Option<&str> {
        self.finished_sha256.as_deref()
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

    pub fn read_next(&mut self, max_bytes: usize) -> StreamResult<Option<Vec<u8>>> {
        self.read_next_at(max_bytes, Instant::now())
    }

    /// Reads the next bounded sequential chunk from the authorized range,
    /// incrementally updating the streaming SHA-256 digest and verifying that
    /// the source file was neither truncated nor modified mid-stream.
    pub fn read_next_at(
        &mut self,
        max_bytes: usize,
        now: Instant,
    ) -> StreamResult<Option<Vec<u8>>> {
        self.check_active(now)?;
        if max_bytes == 0 {
            return Err(TransferError::InvalidArg("max_bytes must be positive").into());
        }
        if max_bytes > self.max_chunk_bytes {
            return Err(StreamError::FrameTooLarge {
                received: max_bytes,
                limit: self.max_chunk_bytes,
            });
        }
        if self.cursor >= self.length {
            self.finalize_digest_if_done()?;
            self.touch(now);
            return Ok(None);
        }

        let want = (self.length - self.cursor).min(max_bytes as u64) as usize;
        let file_offset = self
            .offset
            .checked_add(self.cursor)
            .ok_or(TransferError::OffsetExceedsSize)?;
        let chunk = read_exact_window(&self.file, file_offset, want, &self.cancelled)?;
        if chunk.len() < want {
            return Err(TransferError::EndedEarly {
                sent: self.cursor + chunk.len() as u64,
                expected: self.length,
            }
            .into());
        }
        self.verify_file_unchanged()?;

        if let Some(hasher) = self.hasher.as_mut() {
            hasher.update(&chunk);
        }
        self.cursor += chunk.len() as u64;
        if self.cursor == self.length {
            self.finalize_digest_if_done()?;
        }
        self.touch(now);
        Ok(Some(chunk))
    }

    pub fn read_at(&mut self, relative_offset: u64, count: usize) -> StreamResult<Vec<u8>> {
        self.read_at_time(relative_offset, count, Instant::now())
    }

    /// Reads a bounded slice at `relative_offset` within the authorized range.
    pub fn read_at_time(
        &mut self,
        relative_offset: u64,
        count: usize,
        now: Instant,
    ) -> StreamResult<Vec<u8>> {
        self.check_active(now)?;
        if count > self.max_chunk_bytes {
            return Err(StreamError::FrameTooLarge {
                received: count,
                limit: self.max_chunk_bytes,
            });
        }
        if relative_offset >= self.length || count == 0 {
            self.touch(now);
            return Ok(Vec::new());
        }
        let want = (self.length - relative_offset).min(count as u64) as usize;
        let file_offset = self
            .offset
            .checked_add(relative_offset)
            .ok_or(TransferError::OffsetExceedsSize)?;
        let chunk = read_exact_window(&self.file, file_offset, want, &self.cancelled)?;
        if chunk.len() < want {
            return Err(TransferError::EndedEarly {
                sent: relative_offset + chunk.len() as u64,
                expected: self.length,
            }
            .into());
        }
        self.verify_file_unchanged()?;
        self.touch(now);
        Ok(chunk)
    }

    pub fn hash_sha256(&mut self) -> StreamResult<String> {
        self.hash_sha256_at(Instant::now())
    }

    /// Streams the entire authorized range through SHA-256 using a fixed 64 KiB
    /// buffer, verifying that the file does not change while hashing.
    pub fn hash_sha256_at(&mut self, now: Instant) -> StreamResult<String> {
        self.check_active(now)?;
        let digest = stream_hash_range(&self.file, self.offset, self.length, &self.cancelled)?;
        self.verify_file_unchanged()?;
        self.touch(now);
        Ok(digest)
    }

    fn check_active(&self, now: Instant) -> StreamResult<()> {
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

    fn finalize_digest_if_done(&mut self) -> StreamResult<()> {
        if self.finished_sha256.is_none()
            && self.cursor == self.length
            && let Some(hasher) = self.hasher.take()
        {
            self.finished_sha256 = Some(finalize_sha256_hex(hasher));
        }
        Ok(())
    }

    fn verify_file_unchanged(&self) -> StreamResult<()> {
        let meta =
            fstat_entry(&self.file).map_err(|err| map_open_io_error(&err, "fstat source file"))?;
        if meta.kind != EntryKind::File || meta.file_id != Some(self.snapshot.file_id) {
            return Err(TransferError::RealpathMismatch.into());
        }
        if meta.size != self.snapshot.size || !mtimes_match(meta.modified, self.modified) {
            return Err(StreamError::Conflict("Source file changed during transfer"));
        }
        Ok(())
    }
}

fn extract_filename(canonical: &Path) -> StreamResult<String> {
    canonical
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or(StreamError::PathRejected(
            "Source filename is not valid UTF-8",
        ))
}

fn verify_expected_version(
    file: &File,
    snapshot: &FileVersionSnapshot,
    modified: Option<SystemTime>,
    expected: &ExpectedFileVersion,
    cancelled: &AtomicBool,
) -> StreamResult<()> {
    if let Some(expected_size) = expected.size
        && snapshot.size != expected_size
    {
        return Err(StreamError::Conflict(
            "Source file size does not match expected version",
        ));
    }
    if let Some(expected_mtime) = expected.mtime_ms
        && snapshot.mtime_ms != expected_mtime
    {
        return Err(StreamError::Conflict(
            "Source file mtime does not match expected version",
        ));
    }
    if let Some(ref raw_sha) = expected.sha256 {
        let normalized = normalize_sha256_hex(raw_sha)?;
        let actual = stream_hash_range(file, 0, snapshot.size, cancelled)?;
        let after =
            fstat_entry(file).map_err(|err| map_open_io_error(&err, "fstat source after hash"))?;
        if after.size != snapshot.size || !mtimes_match(after.modified, modified) {
            return Err(StreamError::Conflict(
                "Source file changed during version check",
            ));
        }
        if actual != normalized {
            return Err(StreamError::Conflict(
                "Source file SHA-256 does not match expected version",
            ));
        }
    }
    Ok(())
}

fn read_exact_window(
    file: &File,
    file_offset: u64,
    want: usize,
    cancelled: &AtomicBool,
) -> StreamResult<Vec<u8>> {
    let mut buf = vec![0u8; want];
    let mut filled = 0usize;
    while filled < want {
        if cancelled.load(Ordering::Acquire) {
            return Err(StreamError::Cancelled);
        }
        let n = read_once_at(file, &mut buf[filled..], file_offset + filled as u64)
            .map_err(|err| transfer_error_from_io(&err, "Failed to read source file chunk"))?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    Ok(buf)
}

pub(crate) fn stream_hash_range(
    file: &File,
    offset: u64,
    length: u64,
    cancelled: &AtomicBool,
) -> StreamResult<String> {
    let mut hasher = Sha256::new();
    let mut scratch = [0u8; DEFAULT_CHUNK_BYTES];
    let mut remaining = length;
    let mut pos = offset;
    while remaining > 0 {
        if cancelled.load(Ordering::Acquire) {
            return Err(StreamError::Cancelled);
        }
        let want = remaining.min(scratch.len() as u64) as usize;
        let n = read_once_at(file, &mut scratch[..want], pos)
            .map_err(|err| transfer_error_from_io(&err, "Failed to hash file"))?;
        if n == 0 {
            return Err(TransferError::EndedEarly {
                sent: length - remaining,
                expected: length,
            }
            .into());
        }
        hasher.update(&scratch[..n]);
        pos += n as u64;
        remaining -= n as u64;
    }
    Ok(finalize_sha256_hex(hasher))
}
