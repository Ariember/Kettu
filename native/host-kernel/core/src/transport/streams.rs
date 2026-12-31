//! Streaming native file transfer state for desktop `hostFiles`, `inbox`, and
//! `hostTransfer` routes.
//!
//! Provides bounded, constant-memory source readers and atomic temporary-file
//! receivers/writers keyed by `(host_id, generation, transfer_id)`. Every
//! filesystem operation stays confined to a broker-authorized root directory,
//! rejects symlinks/reparse points and parent escapes, enforces bounded frames,
//! cancellation, idle timeouts, final SHA-256 verification, and exact file
//! version checks, and cleans up temporary staging files on abort, timeout,
//! drop, or host generation invalidation.

mod fs_ops;
pub mod protocol;
mod reader;
mod writer;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::transport::transfer::{MAX_SAFE_JS_INT, TransferError, is_valid_transfer_id};

pub use fs_ops::AuthorizedRoot;
pub use protocol::{
    ControlFrameDecoder, DEFAULT_IDLE_TIMEOUT, FileTransferMeta, HostTransferPhase,
    HostTransferView, InboxCompleteErrorCode, InboxCompleteReply, InboxOffer, InboxOfferErrorCode,
    InboxOfferReply, MAX_ARCHIVE_PATHS, MAX_CONTROL_FRAME_BYTES, MAX_UPLOAD_REPLY_BUDGET_BYTES,
    PullArchiveAck, PullArchiveMeta, PullFileAck, PullFileMeta, PushFileAck, PushFileDone,
    PushFileMeta, PushOverwriteMode, TransferErrorFrame, encode_ndjson_frame,
    parse_file_transfer_meta, parse_inbox_complete_reply, parse_inbox_offer,
    parse_inbox_offer_reply, parse_pull_archive_ack, parse_pull_file_ack, parse_push_file_ack,
    parse_push_file_done,
};
pub use reader::{
    ExpectedFileVersion, FileVersionSnapshot, SourceMetadata, SourceOpenOptions, SourceReader,
};
pub use writer::{PublishMode, PublishOutcome, TransferWriter, WriteProgress, WriterOpenOptions};

pub const DEFAULT_MAX_ACTIVE_STREAMS: usize = 64;
pub const DEFAULT_MAX_STREAMS_PER_HOST: usize = 16;

const MAX_HOST_ID_BYTES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamError {
    Transfer(TransferError),
    InvalidKey(&'static str),
    PathRejected(&'static str),
    FrameTooLarge { received: usize, limit: usize },
    HashMismatch,
    Conflict(&'static str),
    Cancelled,
    TimedOut,
    GenerationInvalidated,
    CapacityExceeded,
    Protocol(&'static str),
}

impl StreamError {
    /// Maps the error onto the desktop wire `SafeErrorCode` taxonomy without
    /// leaking filesystem paths or payload bytes.
    pub fn safe_code(&self) -> &'static str {
        match self {
            Self::InvalidKey(_)
            | Self::Protocol(_)
            | Self::Transfer(
                TransferError::InvalidArg(_)
                | TransferError::OffsetExceedsSize
                | TransferError::IsDirectory
                | TransferError::NotFile,
            ) => "invalid_request",
            Self::PathRejected(_)
            | Self::FrameTooLarge { .. }
            | Self::Transfer(
                TransferError::OutsideProject
                | TransferError::RealpathMismatch
                | TransferError::Forbidden
                | TransferError::SizeOverflow,
            ) => "operation_restricted",
            Self::Transfer(TransferError::NotFound) => "not_found",
            Self::Conflict(_) | Self::Transfer(TransferError::CollisionLimit) => "conflict",
            Self::Cancelled
            | Self::TimedOut
            | Self::GenerationInvalidated
            | Self::Transfer(TransferError::Closed) => "session_closed",
            Self::CapacityExceeded => "session_busy",
            Self::HashMismatch
            | Self::Transfer(
                TransferError::SizeMismatch { .. }
                | TransferError::EndedEarly { .. }
                | TransferError::PersistedSizeMismatch { .. }
                | TransferError::Io { .. },
            ) => "request_failed",
        }
    }

    /// Formats a sanitized error reason without raw filesystem paths or payload data.
    pub fn reason(&self) -> String {
        match self {
            Self::Transfer(err) => err.reason(),
            Self::InvalidKey(msg) => format!("STREAM_INVALID_KEY: {msg}"),
            Self::PathRejected(msg) => format!("STREAM_PATH_REJECTED: {msg}"),
            Self::FrameTooLarge { received, limit } => {
                format!("STREAM_FRAME_TOO_LARGE: Frame of {received} bytes exceeds limit {limit}")
            }
            Self::HashMismatch => {
                "STREAM_HASH_MISMATCH: Final SHA-256 digest did not match expected value"
                    .to_string()
            }
            Self::Conflict(msg) => format!("STREAM_CONFLICT: {msg}"),
            Self::Cancelled => "STREAM_CANCELLED: Transfer was cancelled".to_string(),
            Self::TimedOut => "STREAM_TIMED_OUT: Transfer exceeded idle timeout".to_string(),
            Self::GenerationInvalidated => {
                "STREAM_GENERATION_INVALIDATED: Host generation changed".to_string()
            }
            Self::CapacityExceeded => {
                "STREAM_CAPACITY_EXCEEDED: Too many concurrent active transfers".to_string()
            }
            Self::Protocol(msg) => format!("STREAM_PROTOCOL: {msg}"),
        }
    }
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason())
    }
}

impl std::error::Error for StreamError {}

impl From<TransferError> for StreamError {
    fn from(err: TransferError) -> Self {
        Self::Transfer(err)
    }
}

pub type StreamResult<T> = Result<T, StreamError>;

/// Validated composite identifier binding a streaming transfer to a specific
/// host connection generation and transfer id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TransferKey {
    host_id: String,
    generation: u64,
    transfer_id: String,
}

impl TransferKey {
    pub fn new(
        host_id: impl Into<String>,
        generation: u64,
        transfer_id: impl Into<String>,
    ) -> StreamResult<Self> {
        let host_id = host_id.into();
        let transfer_id = transfer_id.into();
        if host_id.is_empty()
            || host_id.len() > MAX_HOST_ID_BYTES
            || host_id.trim() != host_id
            || fs_ops::has_unsafe_control_chars(&host_id)
        {
            return Err(StreamError::InvalidKey("Invalid hostId"));
        }
        if generation == 0 || generation > MAX_SAFE_JS_INT {
            return Err(StreamError::InvalidKey(
                "generation must be a positive safe integer",
            ));
        }
        if !is_valid_transfer_id(&transfer_id) {
            return Err(StreamError::InvalidKey("Invalid transferId"));
        }
        Ok(Self {
            host_id,
            generation,
            transfer_id,
        })
    }

    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn transfer_id(&self) -> &str {
        &self.transfer_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryConfig {
    pub max_active_streams: usize,
    pub max_streams_per_host: usize,
    pub idle_timeout: Duration,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self {
            max_active_streams: DEFAULT_MAX_ACTIVE_STREAMS,
            max_streams_per_host: DEFAULT_MAX_STREAMS_PER_HOST,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
        }
    }
}

/// Broker-owned registry of active streaming readers and writers keyed by
/// `(host_id, generation, transfer_id)`.
pub struct TransferStreamRegistry {
    config: RegistryConfig,
    readers: HashMap<TransferKey, SourceReader>,
    writers: HashMap<TransferKey, TransferWriter>,
}

impl Default for TransferStreamRegistry {
    fn default() -> Self {
        Self::new(RegistryConfig::default())
    }
}

impl TransferStreamRegistry {
    pub fn new(config: RegistryConfig) -> Self {
        Self {
            config,
            readers: HashMap::new(),
            writers: HashMap::new(),
        }
    }

    pub fn config(&self) -> RegistryConfig {
        self.config
    }

    /// Returns `(active_readers, active_writers)`.
    pub fn active_counts(&self) -> (usize, usize) {
        (self.readers.len(), self.writers.len())
    }

    pub fn contains(&self, key: &TransferKey) -> bool {
        self.readers.contains_key(key) || self.writers.contains_key(key)
    }

    /// Returns a clone of the stream's atomic cancellation flag for out-of-band abort.
    pub fn cancel_handle(&self, key: &TransferKey) -> Option<Arc<AtomicBool>> {
        self.readers
            .get(key)
            .map(SourceReader::cancel_handle)
            .or_else(|| self.writers.get(key).map(TransferWriter::cancel_handle))
    }

    pub fn open_reader(
        &mut self,
        key: TransferKey,
        root: &AuthorizedRoot,
        options: SourceOpenOptions,
    ) -> StreamResult<SourceMetadata> {
        self.open_reader_at(key, root, options, Instant::now())
    }

    pub fn open_reader_at(
        &mut self,
        key: TransferKey,
        root: &AuthorizedRoot,
        mut options: SourceOpenOptions,
        now: Instant,
    ) -> StreamResult<SourceMetadata> {
        let _ = self.expire_idle(now);
        self.check_insert_allowed(&key)?;
        if options.idle_timeout.is_none() {
            options.idle_timeout = Some(self.config.idle_timeout);
        }
        let reader = SourceReader::open_at(root, options, now)?;
        let meta = reader.metadata();
        self.readers.insert(key, reader);
        Ok(meta)
    }

    pub fn read_next(
        &mut self,
        key: &TransferKey,
        max_bytes: usize,
    ) -> StreamResult<Option<Vec<u8>>> {
        self.read_next_at(key, max_bytes, Instant::now())
    }

    pub fn read_next_at(
        &mut self,
        key: &TransferKey,
        max_bytes: usize,
        now: Instant,
    ) -> StreamResult<Option<Vec<u8>>> {
        let Some(reader) = self.readers.get_mut(key) else {
            return Err(TransferError::Closed.into());
        };
        let res = reader.read_next_at(max_bytes, now);
        if matches!(
            res,
            Err(StreamError::TimedOut
                | StreamError::Cancelled
                | StreamError::GenerationInvalidated)
        ) {
            self.readers.remove(key);
        }
        res
    }

    pub fn read_at(
        &mut self,
        key: &TransferKey,
        relative_offset: u64,
        count: usize,
    ) -> StreamResult<Vec<u8>> {
        self.read_at_time(key, relative_offset, count, Instant::now())
    }

    pub fn read_at_time(
        &mut self,
        key: &TransferKey,
        relative_offset: u64,
        count: usize,
        now: Instant,
    ) -> StreamResult<Vec<u8>> {
        let Some(reader) = self.readers.get_mut(key) else {
            return Err(TransferError::Closed.into());
        };
        let res = reader.read_at_time(relative_offset, count, now);
        if matches!(
            res,
            Err(StreamError::TimedOut
                | StreamError::Cancelled
                | StreamError::GenerationInvalidated)
        ) {
            self.readers.remove(key);
        }
        res
    }

    pub fn hash_reader_sha256(&mut self, key: &TransferKey) -> StreamResult<String> {
        self.hash_reader_sha256_at(key, Instant::now())
    }

    pub fn hash_reader_sha256_at(
        &mut self,
        key: &TransferKey,
        now: Instant,
    ) -> StreamResult<String> {
        let Some(reader) = self.readers.get_mut(key) else {
            return Err(TransferError::Closed.into());
        };
        let res = reader.hash_sha256_at(now);
        if matches!(
            res,
            Err(StreamError::TimedOut
                | StreamError::Cancelled
                | StreamError::GenerationInvalidated)
        ) {
            self.readers.remove(key);
        }
        res
    }

    pub fn reader_finished_sha256(&self, key: &TransferKey) -> Option<&str> {
        self.readers
            .get(key)
            .and_then(SourceReader::finished_sha256)
    }

    pub fn close_reader(&mut self, key: &TransferKey) -> bool {
        if let Some(reader) = self.readers.remove(key) {
            reader.cancel();
            true
        } else {
            false
        }
    }

    pub fn open_writer(
        &mut self,
        key: TransferKey,
        root: &AuthorizedRoot,
        options: WriterOpenOptions,
    ) -> StreamResult<WriteProgress> {
        self.open_writer_at(key, root, options, Instant::now())
    }

    pub fn open_writer_at(
        &mut self,
        key: TransferKey,
        root: &AuthorizedRoot,
        mut options: WriterOpenOptions,
        now: Instant,
    ) -> StreamResult<WriteProgress> {
        let _ = self.expire_idle(now);
        self.check_insert_allowed(&key)?;
        if options.idle_timeout.is_none() {
            options.idle_timeout = Some(self.config.idle_timeout);
        }
        let writer = TransferWriter::open_at(root, options, now)?;
        let progress = writer.progress();
        self.writers.insert(key, writer);
        Ok(progress)
    }

    pub fn set_writer_expected_size(
        &mut self,
        key: &TransferKey,
        expected_size: u64,
    ) -> StreamResult<()> {
        self.set_writer_expected_size_at(key, expected_size, Instant::now())
    }

    pub fn set_writer_expected_size_at(
        &mut self,
        key: &TransferKey,
        expected_size: u64,
        now: Instant,
    ) -> StreamResult<()> {
        let Some(writer) = self.writers.get_mut(key) else {
            return Err(TransferError::Closed.into());
        };
        let res = writer.set_expected_size_at(expected_size, now);
        if matches!(res, Err(StreamError::TimedOut | StreamError::Cancelled))
            && let Some(mut stale) = self.writers.remove(key)
        {
            let _ = stale.abort();
        }
        res
    }

    pub fn write_chunk(&mut self, key: &TransferKey, data: &[u8]) -> StreamResult<WriteProgress> {
        self.write_chunk_at(key, data, Instant::now())
    }

    pub fn write_chunk_at(
        &mut self,
        key: &TransferKey,
        data: &[u8],
        now: Instant,
    ) -> StreamResult<WriteProgress> {
        let Some(writer) = self.writers.get_mut(key) else {
            return Err(TransferError::Closed.into());
        };
        let res = writer.write_chunk_at(data, now);
        if matches!(
            res,
            Err(StreamError::TimedOut
                | StreamError::Cancelled
                | StreamError::GenerationInvalidated)
        ) && let Some(mut stale) = self.writers.remove(key)
        {
            let _ = stale.abort();
        }
        res
    }

    pub fn writer_progress(&self, key: &TransferKey) -> Option<WriteProgress> {
        self.writers.get(key).map(TransferWriter::progress)
    }

    /// Finalizes, verifies size/SHA-256, and atomically publishes the staged file.
    /// Consumes the writer entry on both success and failure (cleaning up any
    /// uncommitted staging file on error).
    pub fn finish_writer(
        &mut self,
        key: &TransferKey,
        publish: PublishMode,
    ) -> StreamResult<PublishOutcome> {
        self.finish_writer_at(key, publish, Instant::now())
    }

    pub fn finish_writer_at(
        &mut self,
        key: &TransferKey,
        publish: PublishMode,
        now: Instant,
    ) -> StreamResult<PublishOutcome> {
        let Some(mut writer) = self.writers.remove(key) else {
            return Err(TransferError::Closed.into());
        };
        let res = writer.finish_and_publish_at(publish, now);
        if res.is_err() {
            let _ = writer.abort();
        }
        res
    }

    pub fn abort_writer(&mut self, key: &TransferKey) -> StreamResult<bool> {
        let Some(mut writer) = self.writers.remove(key) else {
            return Ok(false);
        };
        writer.abort()?;
        Ok(true)
    }

    /// Cancels and removes any active reader or writer matching `key`, cleaning up
    /// uncommitted temporary staging files.
    pub fn cancel(&mut self, key: &TransferKey) -> bool {
        if let Some(reader) = self.readers.remove(key) {
            reader.cancel();
            return true;
        }
        if let Some(mut writer) = self.writers.remove(key) {
            let _ = writer.abort();
            return true;
        }
        false
    }

    /// Cancels and cleans up all active streams for `host_id` whose generation does
    /// not match `active_generation` (or all streams for `host_id` when `None`).
    pub fn invalidate_host_generation(
        &mut self,
        host_id: &str,
        active_generation: Option<u64>,
    ) -> usize {
        let stale_readers: Vec<TransferKey> = self
            .readers
            .keys()
            .filter(|k| {
                k.host_id == host_id
                    && active_generation.is_none_or(|active| k.generation != active)
            })
            .cloned()
            .collect();
        let stale_writers: Vec<TransferKey> = self
            .writers
            .keys()
            .filter(|k| {
                k.host_id == host_id
                    && active_generation.is_none_or(|active| k.generation != active)
            })
            .cloned()
            .collect();
        let count = stale_readers.len() + stale_writers.len();
        for key in stale_readers {
            if let Some(reader) = self.readers.remove(&key) {
                reader.cancel();
            }
        }
        for key in stale_writers {
            if let Some(mut writer) = self.writers.remove(&key) {
                let _ = writer.abort();
            }
        }
        count
    }

    /// Expires and cleans up all active readers and writers whose idle deadline has elapsed.
    pub fn expire_idle(&mut self, now: Instant) -> Vec<TransferKey> {
        let expired_readers: Vec<TransferKey> = self
            .readers
            .iter()
            .filter(|(_, reader)| reader.is_expired(now))
            .map(|(k, _)| k.clone())
            .collect();
        let expired_writers: Vec<TransferKey> = self
            .writers
            .iter()
            .filter(|(_, writer)| writer.is_expired(now))
            .map(|(k, _)| k.clone())
            .collect();
        let mut removed = Vec::with_capacity(expired_readers.len() + expired_writers.len());
        for key in expired_readers {
            if let Some(reader) = self.readers.remove(&key) {
                reader.cancel();
                removed.push(key);
            }
        }
        for key in expired_writers {
            if let Some(mut writer) = self.writers.remove(&key) {
                let _ = writer.abort();
                removed.push(key);
            }
        }
        removed
    }

    /// Returns the earliest idle expiration deadline among active streams, if any.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.readers
            .values()
            .map(SourceReader::expires_at)
            .chain(self.writers.values().map(TransferWriter::expires_at))
            .min()
    }

    /// Cancels and removes all active readers and writers, cleaning up temp files.
    pub fn clear(&mut self) {
        for (_, reader) in self.readers.drain() {
            reader.cancel();
        }
        for (_, mut writer) in self.writers.drain() {
            let _ = writer.abort();
        }
    }

    fn check_insert_allowed(&self, key: &TransferKey) -> StreamResult<()> {
        if self.contains(key) {
            return Err(StreamError::Conflict("Transfer id is already active"));
        }
        let total = self.readers.len() + self.writers.len();
        if total >= self.config.max_active_streams {
            return Err(StreamError::CapacityExceeded);
        }
        let per_host = self
            .readers
            .keys()
            .chain(self.writers.keys())
            .filter(|k| k.host_id == key.host_id)
            .count();
        if per_host >= self.config.max_streams_per_host {
            return Err(StreamError::CapacityExceeded);
        }
        Ok(())
    }
}

impl Drop for TransferStreamRegistry {
    fn drop(&mut self) {
        self.clear();
    }
}
