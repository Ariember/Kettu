//! Generation-fenced streaming file transfer bridge over Data Lane
//! (`core:file-transfer` and `core:inbox`).
//!
//! Bridges caller-authorized local I/O ([`TransferWriter`] / [`SourceReader`])
//! directly onto [`RemoteTunnelsHub::open_data_stream_for_generation`] and
//! [`MuxStreamHandle`], reusing the existing wire types and frame codecs in
//! [`crate::transport::streams`] with zero duplicated protocol implementations.
//!
//! Grounded directly in:
//! - `src/remote-host/file-transfer.ts` (`pull-file`, `pull-archive`, `push-file`, `probe`)
//! - `src/remote-host/inbox.ts` (`core:inbox` resumable offer/upload)
//! - `native/desktop/preview/live-host-transfer.ts` (bounds, sanitized cancel, generation fencing)
//! - `native/desktop/preview/live-remote-workspace.ts` (strict identifier & generation checks)

pub mod jobs;

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::transport::streams::{
    ControlFrameDecoder, DEFAULT_IDLE_TIMEOUT, FileTransferMeta, InboxCompleteErrorCode,
    InboxCompleteReply, InboxOffer, InboxOfferErrorCode, InboxOfferReply, MAX_ARCHIVE_PATHS,
    MAX_CONTROL_FRAME_BYTES, MAX_UPLOAD_REPLY_BUDGET_BYTES, PublishMode, PublishOutcome,
    PullArchiveAck, PullArchiveMeta, PullFileAck, PullFileMeta, PushFileAck, PushFileDone,
    PushFileMeta, PushOverwriteMode, SourceReader, StreamError, TransferWriter,
    parse_file_transfer_meta, parse_inbox_complete_reply, parse_inbox_offer,
    parse_inbox_offer_reply, parse_pull_archive_ack, parse_pull_file_ack, parse_push_file_ack,
    parse_push_file_done,
};
use crate::transport::transfer::{
    MAX_CHUNK_BYTES, MAX_SAFE_JS_INT, MAX_TRANSFER_BYTES, TransferError, is_valid_transfer_id,
    normalize_sha256_hex, validate_inbox_filename,
};

use super::sanitize_diagnostic_text;
use super::tunnels::validate::MAX_HOST_ID_CHARS;
use super::tunnels::{
    BYTES_PER_FRAME, CancelListenerGuard, CancelToken, CoreLaneService, DEFAULT_OPEN_TIMEOUT,
    LaneTarget, MuxStreamHandle, OpenStreamOptions, PortError, RemoteTunnelsHub, StreamEvent,
    map_tunnel_error_code,
};

/// Default bounded timeout for streaming file transfers (120s).
pub const DEFAULT_TRANSFER_TIMEOUT: Duration = DEFAULT_IDLE_TIMEOUT;
/// Default streaming chunk size matching one Data Lane frame (`BYTES_PER_FRAME`).
pub const DEFAULT_TRANSFER_CHUNK_BYTES: usize = BYTES_PER_FRAME;

const SANITIZED_CANCEL_MESSAGE: &str = "Transfer stopped";
const SANITIZED_TIMEOUT_MESSAGE: &str = "Transfer timed out";

/// Bounded execution options for a single remote streaming transfer.
#[derive(Clone)]
pub struct TransferOptions {
    /// Hard total deadline for the entire transfer (must be non-zero).
    pub timeout: Duration,
    /// Optional per-step idle timeout (clamped to remaining `timeout`).
    pub idle_timeout: Option<Duration>,
    /// Optional `lane.open` handshake timeout (clamped to remaining `timeout`).
    pub open_timeout: Option<Duration>,
    /// Maximum payload bytes accepted or sent (capped at `MAX_TRANSFER_BYTES`).
    pub max_bytes: u64,
    /// Preferred chunk size for reading/writing (clamped to `1..=BYTES_PER_FRAME`).
    pub chunk_bytes: usize,
    /// Optional Data Lane initial receive window override.
    pub init_window: Option<usize>,
    /// Optional cooperative cancellation token.
    pub cancel: Option<CancelToken>,
}

impl Default for TransferOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TRANSFER_TIMEOUT,
            idle_timeout: None,
            open_timeout: Some(DEFAULT_OPEN_TIMEOUT),
            max_bytes: MAX_TRANSFER_BYTES,
            chunk_bytes: DEFAULT_TRANSFER_CHUNK_BYTES,
            init_window: None,
            cancel: None,
        }
    }
}

impl TransferOptions {
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = Some(idle_timeout);
        self
    }

    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub fn with_chunk_bytes(mut self, chunk_bytes: usize) -> Self {
        self.chunk_bytes = chunk_bytes;
        self
    }

    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = Some(cancel);
        self
    }
}

impl fmt::Debug for TransferOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransferOptions")
            .field("timeout", &self.timeout)
            .field("idle_timeout", &self.idle_timeout)
            .field("open_timeout", &self.open_timeout)
            .field("max_bytes", &self.max_bytes)
            .field("chunk_bytes", &self.chunk_bytes)
            .field("init_window", &self.init_window)
            .field("has_cancel", &self.cancel.is_some())
            .finish()
    }
}

/// Monotonic progress update emitted during streaming transfers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferProgress {
    pub bytes_transferred: u64,
    pub total_bytes: Option<u64>,
    pub resume_offset: u64,
}

/// Authenticated remote file descriptor for `core:file-transfer` `op: "pull-file"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFileDescriptor {
    pub path: String,
    pub project_path: Option<String>,
    pub offset: Option<u64>,
    pub length: Option<u64>,
    /// Optional authenticated expected byte length (e.g. from `fs.stat`) enforced against ACK.
    pub expected_size: Option<u64>,
}

impl RemoteFileDescriptor {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            project_path: None,
            offset: None,
            length: None,
            expected_size: None,
        }
    }
}

/// Authenticated remote archive descriptor for `core:file-transfer` `op: "pull-archive"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteArchiveDescriptor {
    pub paths: Vec<String>,
    /// Archive format; only `None` or `Some("zip")` is supported.
    pub format: Option<String>,
    pub project_path: Option<String>,
    pub archive_name: Option<String>,
}

impl RemoteArchiveDescriptor {
    pub fn zip(paths: Vec<String>) -> Self {
        Self {
            paths,
            format: Some("zip".to_string()),
            project_path: None,
            archive_name: None,
        }
    }
}

/// Authenticated remote upload descriptor for `core:file-transfer` `op: "push-file"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteUploadDescriptor {
    pub filename: String,
    pub transfer_id: Option<String>,
    pub target_dir: Option<String>,
    pub project_path: Option<String>,
    pub overwrite: PushOverwriteMode,
    pub expected_sha256: Option<String>,
}

impl RemoteUploadDescriptor {
    pub fn new(filename: impl Into<String>) -> Self {
        Self {
            filename: filename.into(),
            transfer_id: None,
            target_dir: None,
            project_path: None,
            overwrite: PushOverwriteMode::Rename,
            expected_sha256: None,
        }
    }
}

/// Authenticated remote upload descriptor for `core:inbox`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxUploadDescriptor {
    pub transfer_id: String,
    pub filename: String,
    pub mime_type: Option<String>,
    pub expected_sha256: Option<String>,
}

impl InboxUploadDescriptor {
    pub fn new(transfer_id: impl Into<String>, filename: impl Into<String>) -> Self {
        Self {
            transfer_id: transfer_id.into(),
            filename: filename.into(),
            mime_type: None,
            expected_sha256: None,
        }
    }
}

/// Result of a verified `core:file-transfer` `pull-file` download.
#[derive(Debug, Clone, PartialEq)]
pub struct PullFileResult {
    pub ack: PullFileAck,
    pub published: PublishOutcome,
}

/// Result of a verified `core:file-transfer` `pull-archive` ZIP download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullArchiveResult {
    pub ack: PullArchiveAck,
    pub published: PublishOutcome,
}

/// Result of a verified `core:file-transfer` `push-file` upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushFileResult {
    pub done: PushFileDone,
    pub resumed_from: u64,
}

/// Result of a verified `core:inbox` resumable upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxUploadResult {
    pub transfer_id: String,
    pub saved_name: String,
    pub bytes_written: u64,
    pub sha256: String,
    pub resumed_from: u64,
}

/// Result of a zero-byte `pull-file` target probe.
#[derive(Debug, Clone, PartialEq)]
pub enum RemoteTargetKind {
    File(PullFileAck),
    Directory,
}

/// Sanitized error returned by remote streaming transfer helpers.
#[derive(Debug, Clone, PartialEq)]
pub enum TransferBridgeError {
    InvalidDescriptor(&'static str),
    Unsupported(&'static str),
    StaleGeneration,
    HostOffline,
    Cancelled,
    TimedOut,
    Oversize {
        limit: u64,
    },
    Conflict(&'static str),
    HashMismatch,
    SizeMismatch {
        received: u64,
        expected: u64,
    },
    Protocol(&'static str),
    Remote(PortError),
    RemoteTransferRejected {
        code: String,
        message: Option<String>,
    },
    InboxOfferRejected {
        error: InboxOfferErrorCode,
        message: Option<String>,
    },
    InboxCompleteFailed {
        error: InboxCompleteErrorCode,
        message: Option<String>,
    },
    LocalStream(StreamError),
}

impl TransferBridgeError {
    /// Maps onto the desktop wire `SafeErrorCode` taxonomy without leaking paths or secrets.
    pub fn safe_code(&self) -> &'static str {
        match self {
            Self::InvalidDescriptor(_) | Self::Protocol(_) => "invalid_request",
            Self::Unsupported(_) => "unsupported_op",
            Self::StaleGeneration | Self::Cancelled => "session_closed",
            Self::HostOffline => "agent_unavailable",
            Self::TimedOut => "timeout",
            Self::Oversize { .. } => "operation_restricted",
            Self::Conflict(_) => "conflict",
            Self::HashMismatch | Self::SizeMismatch { .. } => "request_failed",
            Self::Remote(err) => map_tunnel_error_code(err),
            Self::RemoteTransferRejected { code, .. } => match code.as_str() {
                "declined" | "forbidden" | "restricted" | "disk_full" | "size_overflow" => {
                    "operation_restricted"
                }
                "busy" => "session_busy",
                "not_found" => "not_found",
                "invalid_params" | "invalid_filename" | "invalid_offer" => "invalid_request",
                "unsupported" | "unknown_method" => "unsupported_op",
                _ => "request_failed",
            },
            Self::InboxOfferRejected { error, .. } => match error {
                InboxOfferErrorCode::InvalidOffer | InboxOfferErrorCode::InvalidFilename => {
                    "invalid_request"
                }
                InboxOfferErrorCode::Declined | InboxOfferErrorCode::DiskFull => {
                    "operation_restricted"
                }
                InboxOfferErrorCode::Busy => "session_busy",
                InboxOfferErrorCode::IoError => "request_failed",
            },
            Self::InboxCompleteFailed { error, .. } => match error {
                InboxCompleteErrorCode::SizeOverflow | InboxCompleteErrorCode::DiskFull => {
                    "operation_restricted"
                }
                InboxCompleteErrorCode::SizeMismatch
                | InboxCompleteErrorCode::HashMismatch
                | InboxCompleteErrorCode::IoError => "request_failed",
            },
            Self::LocalStream(err) => err.safe_code(),
        }
    }
}

impl fmt::Display for TransferBridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDescriptor(msg) => write!(f, "invalid_request: {msg}"),
            Self::Unsupported(msg) => write!(f, "unsupported_op: {msg}"),
            Self::StaleGeneration => f.write_str("session_closed: host generation superseded"),
            Self::HostOffline => f.write_str("agent_unavailable: remote host is offline"),
            Self::Cancelled => f.write_str("session_closed: transfer cancelled"),
            Self::TimedOut => f.write_str("timeout: transfer timed out"),
            Self::Oversize { limit } => {
                write!(
                    f,
                    "operation_restricted: transfer exceeds limit of {limit} bytes"
                )
            }
            Self::Conflict(msg) => write!(f, "conflict: {msg}"),
            Self::HashMismatch => f.write_str("request_failed: SHA-256 digest mismatch"),
            Self::SizeMismatch { received, expected } => write!(
                f,
                "request_failed: transferred {received} of {expected} expected bytes"
            ),
            Self::Protocol(msg) => write!(f, "invalid_request: {msg}"),
            Self::Remote(err) => write!(f, "{}: {}", err.code, err.message),
            Self::RemoteTransferRejected { code, message } => match message {
                Some(msg) if !msg.is_empty() => write!(f, "{code}: {msg}"),
                _ => write!(f, "remote transfer rejected: {code}"),
            },
            Self::InboxOfferRejected { error, message } => match message {
                Some(msg) if !msg.is_empty() => write!(f, "{error:?}: {msg}"),
                _ => write!(f, "inbox offer rejected: {error:?}"),
            },
            Self::InboxCompleteFailed { error, message } => match message {
                Some(msg) if !msg.is_empty() => write!(f, "{error:?}: {msg}"),
                _ => write!(f, "inbox completion failed: {error:?}"),
            },
            Self::LocalStream(err) => write!(f, "{}: {}", err.safe_code(), err.reason()),
        }
    }
}

impl std::error::Error for TransferBridgeError {}

/// Probes whether an authenticated remote path is a regular file or a directory
/// using a zero-byte `core:file-transfer` `pull-file` request.
pub fn probe_remote_file(
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    descriptor: &RemoteFileDescriptor,
    options: &TransferOptions,
) -> Result<RemoteTargetKind, TransferBridgeError> {
    validate_scope_and_options(hub, host_id, generation, options)?;
    if descriptor.path.is_empty() || descriptor.path.contains('\0') {
        return Err(TransferBridgeError::InvalidDescriptor(
            "Invalid remote file path",
        ));
    }
    if descriptor
        .project_path
        .as_deref()
        .is_some_and(|p| p.contains('\0'))
    {
        return Err(TransferBridgeError::InvalidDescriptor(
            "Invalid remote projectPath",
        ));
    }

    let meta = build_file_transfer_meta(&FileTransferMeta::PullFile(PullFileMeta {
        path: descriptor.path.clone(),
        project_path: descriptor.project_path.clone(),
        offset: Some(0),
        length: Some(0),
    }))?;

    let deadline = Instant::now() + options.timeout;
    let stream = match open_fenced_stream(
        hub,
        host_id,
        generation,
        LaneTarget::Core(CoreLaneService::FileTransfer),
        meta,
        options,
        deadline,
    ) {
        Ok(stream) => stream,
        Err(TransferBridgeError::Remote(ref err)) if is_pull_file_directory_error(err) => {
            return Ok(RemoteTargetKind::Directory);
        }
        Err(err) => return Err(err),
    };

    let result = (|| -> Result<RemoteTargetKind, TransferBridgeError> {
        let mut decoder =
            ControlFrameDecoder::new(MAX_CONTROL_FRAME_BYTES, Some(MAX_CONTROL_FRAME_BYTES));
        let mut pending = VecDeque::new();
        let raw_header = read_next_control_frame(
            &stream,
            &mut decoder,
            &mut pending,
            hub,
            host_id,
            generation,
            deadline,
            options.idle_timeout,
            options.cancel.as_ref(),
        )?;
        check_rejected_ok_frame(&raw_header)?;
        let ack = parse_pull_file_ack(&raw_header).map_err(map_stream_error)?;
        let _ = stream.end();
        Ok(RemoteTargetKind::File(ack))
    })();

    if let Err(ref err) = result {
        cancel_stream_sanitized(&stream, matches!(err, TransferBridgeError::TimedOut));
    }
    result
}

/// Streams an authenticated remote file over Data Lane `core:file-transfer` (`op: "pull-file"`)
/// directly into a caller-authorized [`TransferWriter`] and atomically publishes it.
///
/// Fails before writing on unsupported peers, stale generations, invalid descriptors,
/// expected-size conflicts, or oversize responses. Aborts and cleans up staging files on error.
#[allow(clippy::too_many_arguments)]
pub fn download_file<F>(
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    descriptor: &RemoteFileDescriptor,
    writer: &mut TransferWriter,
    publish: PublishMode,
    options: &TransferOptions,
    mut on_progress: F,
) -> Result<PullFileResult, TransferBridgeError>
where
    F: FnMut(TransferProgress),
{
    let result = (|| -> Result<PullFileResult, TransferBridgeError> {
        validate_scope_and_options(hub, host_id, generation, options)?;
        let progress = writer.progress();
        if progress.bytes_written != 0 {
            return Err(TransferBridgeError::InvalidDescriptor(
                "TransferWriter must start at offset 0",
            ));
        }
        let effective_max_bytes = options
            .max_bytes
            .min(progress.max_bytes)
            .min(MAX_TRANSFER_BYTES);

        if let Some(off) = descriptor.offset
            && off > MAX_SAFE_JS_INT
        {
            return Err(TransferBridgeError::InvalidDescriptor(
                "offset exceeds safe integer range",
            ));
        }
        if let Some(len) = descriptor.length {
            if len > MAX_SAFE_JS_INT {
                return Err(TransferBridgeError::InvalidDescriptor(
                    "length exceeds safe integer range",
                ));
            }
            if len > effective_max_bytes {
                return Err(TransferBridgeError::Oversize {
                    limit: effective_max_bytes,
                });
            }
        }
        if let Some(expected) = descriptor.expected_size {
            if expected > MAX_SAFE_JS_INT {
                return Err(TransferBridgeError::InvalidDescriptor(
                    "expected_size exceeds safe integer range",
                ));
            }
            if expected > effective_max_bytes {
                return Err(TransferBridgeError::Oversize {
                    limit: effective_max_bytes,
                });
            }
            if descriptor.length.is_some_and(|len| len != expected) {
                return Err(TransferBridgeError::Conflict(
                    "Descriptor length conflicts with expected_size",
                ));
            }
            if progress.declared_size.is_some_and(|decl| decl != expected) {
                return Err(TransferBridgeError::Conflict(
                    "Writer declared size conflicts with expected_size",
                ));
            }
        }

        let meta = build_file_transfer_meta(&FileTransferMeta::PullFile(PullFileMeta {
            path: descriptor.path.clone(),
            project_path: descriptor.project_path.clone(),
            offset: descriptor.offset,
            length: descriptor.length,
        }))?;

        let deadline = Instant::now() + options.timeout;
        let stream = open_fenced_stream(
            hub,
            host_id,
            generation,
            LaneTarget::Core(CoreLaneService::FileTransfer),
            meta,
            options,
            deadline,
        )?;

        let _writer_cancel_guard =
            bridge_cancel_flag(options.cancel.as_ref(), writer.cancel_handle());
        let write_chunk_limit = options.chunk_bytes.clamp(1, MAX_CHUNK_BYTES);

        let stream_result = (|| -> Result<PullFileResult, TransferBridgeError> {
            let mut decoder = ControlFrameDecoder::new(MAX_CONTROL_FRAME_BYTES, None);
            let mut ack: Option<PullFileAck> = None;
            let mut bytes_written: u64 = 0;

            loop {
                assert_generation(hub, host_id, generation)?;
                check_cancelled(options.cancel.as_ref())?;
                let wait = step_timeout(deadline, options.idle_timeout)?;

                match stream.recv_next(Some(wait), options.cancel.as_ref()) {
                    Ok(StreamEvent::Data(chunk)) => {
                        assert_generation(hub, host_id, generation)?;
                        check_cancelled(options.cancel.as_ref())?;

                        if ack.is_none() {
                            match decoder.feed_header(&chunk).map_err(map_stream_error)? {
                                None => {
                                    stream.consume(chunk.len());
                                    continue;
                                }
                                Some((raw_header, remainder)) => {
                                    check_rejected_ok_frame(&raw_header)?;
                                    let parsed = parse_pull_file_ack(&raw_header)
                                        .map_err(map_stream_error)?;

                                    if parsed.length > effective_max_bytes {
                                        return Err(TransferBridgeError::Oversize {
                                            limit: effective_max_bytes,
                                        });
                                    }
                                    if descriptor
                                        .expected_size
                                        .is_some_and(|exp| parsed.length != exp)
                                    {
                                        return Err(TransferBridgeError::Conflict(
                                            "Remote file length does not match expected size",
                                        ));
                                    }
                                    if progress
                                        .declared_size
                                        .is_some_and(|decl| parsed.length != decl)
                                    {
                                        return Err(TransferBridgeError::Conflict(
                                            "Remote file length does not match writer declared size",
                                        ));
                                    }
                                    if descriptor
                                        .offset
                                        .is_some_and(|req_off| parsed.offset != req_off)
                                    {
                                        return Err(TransferBridgeError::Protocol(
                                            "Pull file ACK offset mismatch",
                                        ));
                                    }
                                    if descriptor
                                        .length
                                        .is_some_and(|req_len| parsed.length > req_len)
                                    {
                                        return Err(TransferBridgeError::Protocol(
                                            "Pull file ACK length exceeds requested length",
                                        ));
                                    }

                                    writer
                                        .set_expected_size(parsed.length)
                                        .map_err(map_stream_error)?;
                                    on_progress(TransferProgress {
                                        bytes_transferred: 0,
                                        total_bytes: Some(parsed.length),
                                        resume_offset: 0,
                                    });

                                    if !remainder.is_empty() {
                                        let next = bytes_written
                                            .checked_add(remainder.len() as u64)
                                            .ok_or(TransferBridgeError::Oversize {
                                                limit: effective_max_bytes,
                                            })?;
                                        if next > effective_max_bytes || next > parsed.length {
                                            return Err(TransferBridgeError::Oversize {
                                                limit: parsed.length.min(effective_max_bytes),
                                            });
                                        }
                                        write_bounded_chunks(writer, remainder, write_chunk_limit)?;
                                        bytes_written = next;
                                        on_progress(TransferProgress {
                                            bytes_transferred: bytes_written,
                                            total_bytes: Some(parsed.length),
                                            resume_offset: 0,
                                        });
                                    }

                                    stream.consume(chunk.len());
                                    ack = Some(parsed);
                                }
                            }
                        } else if let Some(ref header) = ack {
                            if !chunk.is_empty() {
                                let next = bytes_written.checked_add(chunk.len() as u64).ok_or(
                                    TransferBridgeError::Oversize {
                                        limit: effective_max_bytes,
                                    },
                                )?;
                                if next > effective_max_bytes || next > header.length {
                                    return Err(TransferBridgeError::Oversize {
                                        limit: header.length.min(effective_max_bytes),
                                    });
                                }
                                write_bounded_chunks(writer, &chunk, write_chunk_limit)?;
                                bytes_written = next;
                                on_progress(TransferProgress {
                                    bytes_transferred: bytes_written,
                                    total_bytes: Some(header.length),
                                    resume_offset: 0,
                                });
                            }
                            stream.consume(chunk.len());
                        }
                    }
                    Ok(StreamEvent::End) => break,
                    Ok(StreamEvent::Closed(err)) => {
                        return Err(map_closed_error(err, options.cancel.as_ref()));
                    }
                    Err(err) => {
                        return Err(map_recv_port_error(err, options.cancel.as_ref()));
                    }
                }
            }

            let ack = ack.ok_or(TransferBridgeError::Protocol(
                "Stream ended before pull-file ACK",
            ))?;
            if bytes_written != ack.length {
                return Err(TransferBridgeError::SizeMismatch {
                    received: bytes_written,
                    expected: ack.length,
                });
            }

            assert_generation(hub, host_id, generation)?;
            check_cancelled(options.cancel.as_ref())?;
            if Instant::now() >= deadline {
                return Err(TransferBridgeError::TimedOut);
            }

            let published = writer
                .finish_and_publish(publish)
                .map_err(map_stream_error)?;
            let _ = stream.end();
            Ok(PullFileResult { ack, published })
        })();

        if let Err(ref err) = stream_result {
            cancel_stream_sanitized(&stream, matches!(err, TransferBridgeError::TimedOut));
        }
        stream_result
    })();

    if result.is_err() {
        let _ = writer.abort();
    }
    result
}

/// Streams an authenticated remote ZIP archive over Data Lane `core:file-transfer`
/// (`op: "pull-archive"`) into a caller-authorized [`TransferWriter`] and publishes it.
///
/// Rejects unsupported archive formats and invalid path lists before opening any stream or
/// writing any local bytes.
#[allow(clippy::too_many_arguments)]
pub fn download_archive<F>(
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    descriptor: &RemoteArchiveDescriptor,
    writer: &mut TransferWriter,
    publish: PublishMode,
    options: &TransferOptions,
    mut on_progress: F,
) -> Result<PullArchiveResult, TransferBridgeError>
where
    F: FnMut(TransferProgress),
{
    let result = (|| -> Result<PullArchiveResult, TransferBridgeError> {
        validate_scope_and_options(hub, host_id, generation, options)?;
        let progress = writer.progress();
        if progress.bytes_written != 0 {
            return Err(TransferBridgeError::InvalidDescriptor(
                "TransferWriter must start at offset 0",
            ));
        }
        if let Some(ref fmt_name) = descriptor.format
            && fmt_name != "zip"
        {
            return Err(TransferBridgeError::Unsupported(
                "Unsupported archive format",
            ));
        }
        if descriptor.paths.is_empty() || descriptor.paths.len() > MAX_ARCHIVE_PATHS {
            return Err(TransferBridgeError::InvalidDescriptor(
                "Archive paths must be a non-empty bounded list",
            ));
        }

        let effective_max_bytes = options
            .max_bytes
            .min(progress.max_bytes)
            .min(MAX_TRANSFER_BYTES);

        let meta = build_file_transfer_meta(&FileTransferMeta::PullArchive(PullArchiveMeta {
            format: Some("zip".to_string()),
            paths: descriptor.paths.clone(),
            project_path: descriptor.project_path.clone(),
            archive_name: descriptor.archive_name.clone(),
        }))?;

        let deadline = Instant::now() + options.timeout;
        let stream = open_fenced_stream(
            hub,
            host_id,
            generation,
            LaneTarget::Core(CoreLaneService::FileTransfer),
            meta,
            options,
            deadline,
        )?;

        let _writer_cancel_guard =
            bridge_cancel_flag(options.cancel.as_ref(), writer.cancel_handle());
        let write_chunk_limit = options.chunk_bytes.clamp(1, MAX_CHUNK_BYTES);

        let stream_result = (|| -> Result<PullArchiveResult, TransferBridgeError> {
            let mut decoder = ControlFrameDecoder::new(MAX_CONTROL_FRAME_BYTES, None);
            let mut ack: Option<PullArchiveAck> = None;
            let mut bytes_written: u64 = 0;

            loop {
                assert_generation(hub, host_id, generation)?;
                check_cancelled(options.cancel.as_ref())?;
                let wait = step_timeout(deadline, options.idle_timeout)?;

                match stream.recv_next(Some(wait), options.cancel.as_ref()) {
                    Ok(StreamEvent::Data(chunk)) => {
                        assert_generation(hub, host_id, generation)?;
                        check_cancelled(options.cancel.as_ref())?;

                        if ack.is_none() {
                            match decoder.feed_header(&chunk).map_err(map_stream_error)? {
                                None => {
                                    stream.consume(chunk.len());
                                    continue;
                                }
                                Some((raw_header, remainder)) => {
                                    check_rejected_ok_frame(&raw_header)?;
                                    let parsed = parse_pull_archive_ack(&raw_header)
                                        .map_err(map_stream_error)?;

                                    on_progress(TransferProgress {
                                        bytes_transferred: 0,
                                        total_bytes: None,
                                        resume_offset: 0,
                                    });

                                    if !remainder.is_empty() {
                                        let next = bytes_written
                                            .checked_add(remainder.len() as u64)
                                            .ok_or(TransferBridgeError::Oversize {
                                                limit: effective_max_bytes,
                                            })?;
                                        if next > effective_max_bytes {
                                            return Err(TransferBridgeError::Oversize {
                                                limit: effective_max_bytes,
                                            });
                                        }
                                        write_bounded_chunks(writer, remainder, write_chunk_limit)?;
                                        bytes_written = next;
                                        on_progress(TransferProgress {
                                            bytes_transferred: bytes_written,
                                            total_bytes: None,
                                            resume_offset: 0,
                                        });
                                    }

                                    stream.consume(chunk.len());
                                    ack = Some(parsed);
                                }
                            }
                        } else {
                            if !chunk.is_empty() {
                                let next = bytes_written.checked_add(chunk.len() as u64).ok_or(
                                    TransferBridgeError::Oversize {
                                        limit: effective_max_bytes,
                                    },
                                )?;
                                if next > effective_max_bytes {
                                    return Err(TransferBridgeError::Oversize {
                                        limit: effective_max_bytes,
                                    });
                                }
                                write_bounded_chunks(writer, &chunk, write_chunk_limit)?;
                                bytes_written = next;
                                on_progress(TransferProgress {
                                    bytes_transferred: bytes_written,
                                    total_bytes: None,
                                    resume_offset: 0,
                                });
                            }
                            stream.consume(chunk.len());
                        }
                    }
                    Ok(StreamEvent::End) => break,
                    Ok(StreamEvent::Closed(err)) => {
                        return Err(map_closed_error(err, options.cancel.as_ref()));
                    }
                    Err(err) => {
                        return Err(map_recv_port_error(err, options.cancel.as_ref()));
                    }
                }
            }

            let ack = ack.ok_or(TransferBridgeError::Protocol(
                "Stream ended before pull-archive ACK",
            ))?;
            assert_generation(hub, host_id, generation)?;
            check_cancelled(options.cancel.as_ref())?;
            if Instant::now() >= deadline {
                return Err(TransferBridgeError::TimedOut);
            }

            let published = writer
                .finish_and_publish(publish)
                .map_err(map_stream_error)?;
            let _ = stream.end();
            Ok(PullArchiveResult { ack, published })
        })();

        if let Err(ref err) = stream_result {
            cancel_stream_sanitized(&stream, matches!(err, TransferBridgeError::TimedOut));
        }
        stream_result
    })();

    if result.is_err() {
        let _ = writer.abort();
    }
    result
}

/// Streams a caller-authorized [`SourceReader`] to a remote host over Data Lane
/// `core:file-transfer` (`op: "push-file"`) with end-to-end SHA-256 verification.
pub fn upload_file<F>(
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    descriptor: &RemoteUploadDescriptor,
    source: &mut SourceReader,
    options: &TransferOptions,
    mut on_progress: F,
) -> Result<PushFileResult, TransferBridgeError>
where
    F: FnMut(TransferProgress),
{
    validate_scope_and_options(hub, host_id, generation, options)?;
    let filename = validate_inbox_filename(&descriptor.filename)
        .map_err(|_| TransferBridgeError::InvalidDescriptor("Invalid upload filename"))?;
    if let Some(ref tid) = descriptor.transfer_id
        && !is_valid_transfer_id(tid)
    {
        return Err(TransferBridgeError::InvalidDescriptor(
            "Invalid upload transferId",
        ));
    }
    if descriptor
        .target_dir
        .as_deref()
        .is_some_and(|d| d.contains('\0'))
        || descriptor
            .project_path
            .as_deref()
            .is_some_and(|p| p.contains('\0'))
    {
        return Err(TransferBridgeError::InvalidDescriptor(
            "Invalid remote upload target directory",
        ));
    }

    let total_bytes = source.length();
    let effective_max_bytes = options.max_bytes.min(MAX_TRANSFER_BYTES);
    if total_bytes > effective_max_bytes {
        return Err(TransferBridgeError::Oversize {
            limit: effective_max_bytes,
        });
    }

    let deadline = Instant::now() + options.timeout;
    let watchdog = UploadWatchdog::start(deadline, options.idle_timeout, options.cancel.as_ref())?;
    let _source_cancel_guard =
        bridge_cancel_flag(Some(watchdog.cancel_token()), source.cancel_handle());

    let sha256 = match descriptor.expected_sha256.as_deref() {
        Some(raw) => normalize_sha256_hex(raw)
            .map_err(|_| TransferBridgeError::InvalidDescriptor("Invalid expected SHA-256"))?,
        None => source
            .hash_sha256()
            .map_err(|err| watchdog.classify_stream_error(err, options.cancel.as_ref()))?,
    };
    watchdog.touch();
    assert_generation(hub, host_id, generation)?;
    watchdog.check_active(options.cancel.as_ref())?;

    let meta = build_file_transfer_meta(&FileTransferMeta::PushFile(PushFileMeta {
        transfer_id: descriptor.transfer_id.clone(),
        filename,
        size_bytes: total_bytes,
        sha256: Some(sha256.clone()),
        target_dir: descriptor.target_dir.clone(),
        project_path: descriptor.project_path.clone(),
        overwrite: Some(descriptor.overwrite),
    }))?;

    let mut open_opts = options.clone();
    open_opts.cancel = Some(watchdog.cancel_token().clone());
    let stream = open_fenced_stream(
        hub,
        host_id,
        generation,
        LaneTarget::Core(CoreLaneService::FileTransfer),
        meta,
        &open_opts,
        deadline,
    )
    .map_err(|err| watchdog.classify_bridge_error(err, options.cancel.as_ref()))?;

    let stream_result = (|| -> Result<PushFileResult, TransferBridgeError> {
        let mut decoder =
            ControlFrameDecoder::new(MAX_CONTROL_FRAME_BYTES, Some(MAX_UPLOAD_REPLY_BUDGET_BYTES));
        let mut pending = VecDeque::new();

        let ack_raw = read_next_control_frame(
            &stream,
            &mut decoder,
            &mut pending,
            hub,
            host_id,
            generation,
            deadline,
            options.idle_timeout,
            Some(watchdog.cancel_token()),
        )
        .map_err(|err| watchdog.classify_bridge_error(err, options.cancel.as_ref()))?;
        check_rejected_ok_frame(&ack_raw)?;
        let ack: PushFileAck = parse_push_file_ack(&ack_raw).map_err(map_stream_error)?;
        if ack.resume_offset > total_bytes {
            return Err(TransferBridgeError::SizeMismatch {
                received: ack.resume_offset,
                expected: total_bytes,
            });
        }
        watchdog.touch();

        stream_source_chunks(
            &stream,
            source,
            hub,
            host_id,
            generation,
            ack.resume_offset,
            total_bytes,
            options.chunk_bytes.clamp(1, BYTES_PER_FRAME),
            &watchdog,
            options.cancel.as_ref(),
            &mut on_progress,
        )?;

        assert_generation(hub, host_id, generation)?;
        watchdog.check_active(options.cancel.as_ref())?;
        stream
            .end()
            .map_err(|err| watchdog.classify_port_error(err, options.cancel.as_ref()))?;

        let done_raw = read_next_control_frame(
            &stream,
            &mut decoder,
            &mut pending,
            hub,
            host_id,
            generation,
            deadline,
            options.idle_timeout,
            Some(watchdog.cancel_token()),
        )
        .map_err(|err| watchdog.classify_bridge_error(err, options.cancel.as_ref()))?;
        check_rejected_done_frame(&done_raw)?;
        let done = parse_push_file_done(&done_raw).map_err(map_stream_error)?;
        if done.bytes_written != total_bytes {
            return Err(TransferBridgeError::SizeMismatch {
                received: done.bytes_written,
                expected: total_bytes,
            });
        }
        if done.sha256 != sha256 {
            return Err(TransferBridgeError::HashMismatch);
        }
        assert_generation(hub, host_id, generation)?;

        Ok(PushFileResult {
            done,
            resumed_from: ack.resume_offset,
        })
    })();

    if let Err(ref err) = stream_result {
        cancel_stream_sanitized(&stream, matches!(err, TransferBridgeError::TimedOut));
    }
    stream_result
}

/// Streams a caller-authorized [`SourceReader`] to a paired host's `core:inbox`
/// with offset-based resume and end-to-end SHA-256 verification.
pub fn upload_to_inbox<F>(
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    descriptor: &InboxUploadDescriptor,
    source: &mut SourceReader,
    options: &TransferOptions,
    mut on_progress: F,
) -> Result<InboxUploadResult, TransferBridgeError>
where
    F: FnMut(TransferProgress),
{
    validate_scope_and_options(hub, host_id, generation, options)?;
    if !is_valid_transfer_id(&descriptor.transfer_id) {
        return Err(TransferBridgeError::InvalidDescriptor(
            "Invalid inbox transferId",
        ));
    }
    let filename = validate_inbox_filename(&descriptor.filename)
        .map_err(|_| TransferBridgeError::InvalidDescriptor("Invalid inbox filename"))?;

    let total_bytes = source.length();
    let effective_max_bytes = options.max_bytes.min(MAX_TRANSFER_BYTES);
    if total_bytes > effective_max_bytes {
        return Err(TransferBridgeError::Oversize {
            limit: effective_max_bytes,
        });
    }

    let deadline = Instant::now() + options.timeout;
    let watchdog = UploadWatchdog::start(deadline, options.idle_timeout, options.cancel.as_ref())?;
    let _source_cancel_guard =
        bridge_cancel_flag(Some(watchdog.cancel_token()), source.cancel_handle());

    let sha256 = match descriptor.expected_sha256.as_deref() {
        Some(raw) => normalize_sha256_hex(raw)
            .map_err(|_| TransferBridgeError::InvalidDescriptor("Invalid expected SHA-256"))?,
        None => source
            .hash_sha256()
            .map_err(|err| watchdog.classify_stream_error(err, options.cancel.as_ref()))?,
    };
    watchdog.touch();
    assert_generation(hub, host_id, generation)?;
    watchdog.check_active(options.cancel.as_ref())?;

    let offer = InboxOffer {
        transfer_id: descriptor.transfer_id.clone(),
        filename,
        size_bytes: total_bytes,
        sha256: sha256.clone(),
        mime_type: descriptor.mime_type.clone(),
    };
    let meta = build_inbox_offer_meta(&offer)?;

    let mut open_opts = options.clone();
    open_opts.cancel = Some(watchdog.cancel_token().clone());
    let stream = open_fenced_stream(
        hub,
        host_id,
        generation,
        LaneTarget::Core(CoreLaneService::Inbox),
        meta,
        &open_opts,
        deadline,
    )
    .map_err(|err| watchdog.classify_bridge_error(err, options.cancel.as_ref()))?;

    let stream_result = (|| -> Result<InboxUploadResult, TransferBridgeError> {
        let mut decoder =
            ControlFrameDecoder::new(MAX_CONTROL_FRAME_BYTES, Some(MAX_UPLOAD_REPLY_BUDGET_BYTES));
        let mut pending = VecDeque::new();

        let offer_raw = read_next_control_frame(
            &stream,
            &mut decoder,
            &mut pending,
            hub,
            host_id,
            generation,
            deadline,
            options.idle_timeout,
            Some(watchdog.cancel_token()),
        )
        .map_err(|err| watchdog.classify_bridge_error(err, options.cancel.as_ref()))?;
        let resume_offset = match parse_inbox_offer_reply(&offer_raw).map_err(map_stream_error)? {
            InboxOfferReply::Accepted { resume_offset, .. } => resume_offset,
            InboxOfferReply::Rejected { error, message, .. } => {
                return Err(TransferBridgeError::InboxOfferRejected {
                    error,
                    message: sanitize_optional_message(message),
                });
            }
        };
        if resume_offset > total_bytes {
            return Err(TransferBridgeError::SizeMismatch {
                received: resume_offset,
                expected: total_bytes,
            });
        }
        watchdog.touch();

        stream_source_chunks(
            &stream,
            source,
            hub,
            host_id,
            generation,
            resume_offset,
            total_bytes,
            options.chunk_bytes.clamp(1, BYTES_PER_FRAME),
            &watchdog,
            options.cancel.as_ref(),
            &mut on_progress,
        )?;

        assert_generation(hub, host_id, generation)?;
        watchdog.check_active(options.cancel.as_ref())?;
        stream
            .end()
            .map_err(|err| watchdog.classify_port_error(err, options.cancel.as_ref()))?;

        let complete_raw = read_next_control_frame(
            &stream,
            &mut decoder,
            &mut pending,
            hub,
            host_id,
            generation,
            deadline,
            options.idle_timeout,
            Some(watchdog.cancel_token()),
        )
        .map_err(|err| watchdog.classify_bridge_error(err, options.cancel.as_ref()))?;
        match parse_inbox_complete_reply(&complete_raw).map_err(map_stream_error)? {
            InboxCompleteReply::Done {
                saved_name,
                bytes_written,
                sha256: remote_sha256,
                ..
            } => {
                if bytes_written != total_bytes {
                    return Err(TransferBridgeError::SizeMismatch {
                        received: bytes_written,
                        expected: total_bytes,
                    });
                }
                if remote_sha256 != sha256 {
                    return Err(TransferBridgeError::HashMismatch);
                }
                assert_generation(hub, host_id, generation)?;
                Ok(InboxUploadResult {
                    transfer_id: descriptor.transfer_id.clone(),
                    saved_name,
                    bytes_written,
                    sha256: remote_sha256,
                    resumed_from: resume_offset,
                })
            }
            InboxCompleteReply::Failed { error, message, .. } => {
                Err(TransferBridgeError::InboxCompleteFailed {
                    error,
                    message: sanitize_optional_message(message),
                })
            }
        }
    })();

    if let Err(ref err) = stream_result {
        cancel_stream_sanitized(&stream, matches!(err, TransferBridgeError::TimedOut));
    }
    stream_result
}

#[allow(clippy::too_many_arguments)]
fn stream_source_chunks<F>(
    stream: &Arc<MuxStreamHandle>,
    source: &mut SourceReader,
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    resume_offset: u64,
    total_bytes: u64,
    chunk_bytes: usize,
    watchdog: &UploadWatchdog,
    caller_cancel: Option<&CancelToken>,
    on_progress: &mut F,
) -> Result<(), TransferBridgeError>
where
    F: FnMut(TransferProgress),
{
    on_progress(TransferProgress {
        bytes_transferred: resume_offset,
        total_bytes: Some(total_bytes),
        resume_offset,
    });

    let mut sent = resume_offset;
    while sent < total_bytes {
        assert_generation(hub, host_id, generation)?;
        watchdog.check_active(caller_cancel)?;

        let want = ((total_bytes - sent) as usize).min(chunk_bytes);
        let chunk = source
            .read_at(sent, want)
            .map_err(|err| watchdog.classify_stream_error(err, caller_cancel))?;
        if chunk.len() < want {
            return Err(TransferBridgeError::SizeMismatch {
                received: sent + chunk.len() as u64,
                expected: total_bytes,
            });
        }

        watchdog.touch();
        stream
            .write(&chunk, Some(watchdog.cancel_token()))
            .map_err(|err| watchdog.classify_port_error(err, caller_cancel))?;
        sent += chunk.len() as u64;
        watchdog.touch();

        on_progress(TransferProgress {
            bytes_transferred: sent,
            total_bytes: Some(total_bytes),
            resume_offset,
        });
    }
    Ok(())
}

fn validate_scope_and_options(
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    options: &TransferOptions,
) -> Result<(), TransferBridgeError> {
    if !is_valid_host_id(host_id) {
        return Err(TransferBridgeError::InvalidDescriptor("Invalid hostId"));
    }
    if generation == 0 || generation > MAX_SAFE_JS_INT {
        return Err(TransferBridgeError::InvalidDescriptor("Invalid generation"));
    }
    if options.timeout.is_zero() {
        return Err(TransferBridgeError::InvalidDescriptor(
            "timeout must be non-zero",
        ));
    }
    if options.idle_timeout.is_some_and(|t| t.is_zero()) {
        return Err(TransferBridgeError::InvalidDescriptor(
            "idle_timeout must be non-zero",
        ));
    }
    if options.open_timeout.is_some_and(|t| t.is_zero()) {
        return Err(TransferBridgeError::InvalidDescriptor(
            "open_timeout must be non-zero",
        ));
    }
    if options.chunk_bytes == 0 {
        return Err(TransferBridgeError::InvalidDescriptor(
            "chunk_bytes must be positive",
        ));
    }
    if options.max_bytes > MAX_TRANSFER_BYTES {
        return Err(TransferBridgeError::Oversize {
            limit: MAX_TRANSFER_BYTES,
        });
    }
    check_cancelled(options.cancel.as_ref())?;
    assert_generation(hub, host_id, generation)
}

fn is_valid_host_id(host_id: &str) -> bool {
    let utf16_len = host_id.encode_utf16().count();
    !host_id.is_empty()
        && utf16_len <= MAX_HOST_ID_CHARS
        && host_id.trim() == host_id
        && !host_id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '*')
}

fn assert_generation(
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
) -> Result<(), TransferBridgeError> {
    match hub.settings_generation(host_id) {
        None => Err(TransferBridgeError::HostOffline),
        Some(active) if active != generation => Err(TransferBridgeError::StaleGeneration),
        Some(_) => Ok(()),
    }
}

fn check_cancelled(cancel: Option<&CancelToken>) -> Result<(), TransferBridgeError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        Err(TransferBridgeError::Cancelled)
    } else {
        Ok(())
    }
}

fn step_timeout(
    deadline: Instant,
    idle_timeout: Option<Duration>,
) -> Result<Duration, TransferBridgeError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(TransferBridgeError::TimedOut);
    }
    Ok(match idle_timeout {
        Some(idle) => remaining.min(idle),
        None => remaining,
    })
}

fn open_fenced_stream(
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    target: LaneTarget,
    meta: Map<String, Value>,
    options: &TransferOptions,
    deadline: Instant,
) -> Result<Arc<MuxStreamHandle>, TransferBridgeError> {
    assert_generation(hub, host_id, generation)?;
    check_cancelled(options.cancel.as_ref())?;

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(TransferBridgeError::TimedOut);
    }
    let open_timeout = options
        .open_timeout
        .unwrap_or(DEFAULT_OPEN_TIMEOUT)
        .min(remaining);

    let stream = hub
        .open_data_stream_for_generation(
            host_id,
            generation,
            target,
            Some(meta),
            OpenStreamOptions {
                init_window: options.init_window,
                timeout: Some(open_timeout),
                cancel: options.cancel.clone(),
            },
        )
        .map_err(|err| map_open_port_error(err, options.cancel.as_ref()))?;

    if let Err(err) = assert_generation(hub, host_id, generation) {
        cancel_stream_sanitized(&stream, false);
        return Err(err);
    }
    if options
        .cancel
        .as_ref()
        .is_some_and(CancelToken::is_cancelled)
    {
        cancel_stream_sanitized(&stream, false);
        return Err(TransferBridgeError::Cancelled);
    }
    Ok(stream)
}

#[allow(clippy::too_many_arguments)]
fn read_next_control_frame(
    stream: &Arc<MuxStreamHandle>,
    decoder: &mut ControlFrameDecoder,
    pending: &mut VecDeque<Value>,
    hub: &dyn RemoteTunnelsHub,
    host_id: &str,
    generation: u64,
    deadline: Instant,
    idle_timeout: Option<Duration>,
    cancel: Option<&CancelToken>,
) -> Result<Value, TransferBridgeError> {
    if let Some(frame) = pending.pop_front() {
        return Ok(frame);
    }

    loop {
        assert_generation(hub, host_id, generation)?;
        check_cancelled(cancel)?;
        let wait = step_timeout(deadline, idle_timeout)?;

        match stream.recv_next(Some(wait), cancel) {
            Ok(StreamEvent::Data(chunk)) => {
                let decoded = decoder
                    .feed_control_only(&chunk)
                    .map_err(map_stream_error)?;
                stream.consume(chunk.len());
                pending.extend(decoded);
                if let Some(frame) = pending.pop_front() {
                    return Ok(frame);
                }
            }
            Ok(StreamEvent::End) => {
                if let Some(frame) = decoder.finish_control_only().map_err(map_stream_error)? {
                    return Ok(frame);
                }
                return Err(TransferBridgeError::Protocol(
                    "Transfer stream ended before control reply",
                ));
            }
            Ok(StreamEvent::Closed(err)) => {
                return Err(map_closed_error(err, cancel));
            }
            Err(err) => {
                return Err(map_recv_port_error(err, cancel));
            }
        }
    }
}

fn build_file_transfer_meta(
    meta: &FileTransferMeta,
) -> Result<Map<String, Value>, TransferBridgeError> {
    let val = serde_json::to_value(meta)
        .map_err(|_| TransferBridgeError::InvalidDescriptor("Failed to encode transfer meta"))?;
    parse_file_transfer_meta(&val).map_err(map_descriptor_stream_error)?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(TransferBridgeError::InvalidDescriptor(
            "Transfer meta must be a JSON object",
        )),
    }
}

fn build_inbox_offer_meta(offer: &InboxOffer) -> Result<Map<String, Value>, TransferBridgeError> {
    let val = serde_json::to_value(offer)
        .map_err(|_| TransferBridgeError::InvalidDescriptor("Failed to encode inbox offer"))?;
    parse_inbox_offer(&val).map_err(map_descriptor_stream_error)?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(TransferBridgeError::InvalidDescriptor(
            "Inbox offer meta must be a JSON object",
        )),
    }
}

fn write_bounded_chunks(
    writer: &mut TransferWriter,
    data: &[u8],
    max_chunk: usize,
) -> Result<(), TransferBridgeError> {
    let step = max_chunk.clamp(1, MAX_CHUNK_BYTES);
    for slice in data.chunks(step) {
        writer.write_chunk(slice).map_err(map_stream_error)?;
    }
    Ok(())
}

fn check_rejected_ok_frame(value: &Value) -> Result<(), TransferBridgeError> {
    let Some(obj) = value.as_object() else {
        return Ok(());
    };
    if obj.get("ok").and_then(Value::as_bool) != Some(false) {
        return Ok(());
    }
    let code = obj
        .get("error")
        .and_then(Value::as_str)
        .and_then(sanitize_diagnostic_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "rejected".to_string());
    let message = obj
        .get("message")
        .and_then(Value::as_str)
        .and_then(sanitize_diagnostic_text)
        .filter(|s| !s.is_empty());
    Err(TransferBridgeError::RemoteTransferRejected { code, message })
}

fn check_rejected_done_frame(value: &Value) -> Result<(), TransferBridgeError> {
    let Some(obj) = value.as_object() else {
        return Ok(());
    };
    if obj.get("done").and_then(Value::as_bool) != Some(false) {
        return Ok(());
    }
    let code = obj
        .get("error")
        .and_then(Value::as_str)
        .and_then(sanitize_diagnostic_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "upload_failed".to_string());
    if code == "checksum_mismatch" || code == "hash_mismatch" {
        return Err(TransferBridgeError::HashMismatch);
    }
    let message = obj
        .get("message")
        .and_then(Value::as_str)
        .and_then(sanitize_diagnostic_text)
        .filter(|s| !s.is_empty());
    Err(TransferBridgeError::RemoteTransferRejected { code, message })
}

fn is_pull_file_directory_error(err: &PortError) -> bool {
    if err
        .data
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|d| d.get("reason"))
        .and_then(Value::as_str)
        == Some("is_directory")
    {
        return true;
    }
    err.code == "invalid_params" && err.message == "Target path is not a regular file"
}

fn cancel_stream_sanitized(stream: &Arc<MuxStreamHandle>, timed_out: bool) {
    if stream.is_closed() {
        return;
    }
    // Never forward local OS errors or filesystem paths to a remote peer.
    let err = if timed_out {
        PortError::new("timeout", SANITIZED_TIMEOUT_MESSAGE)
    } else {
        PortError::new("unavailable", SANITIZED_CANCEL_MESSAGE)
    };
    stream.cancel(Some(err));
}

fn sanitize_port_error(mut err: PortError) -> PortError {
    err.message =
        sanitize_diagnostic_text(&err.message).unwrap_or_else(|| "Remote transfer failed".into());
    err.log = err.log.as_deref().and_then(sanitize_diagnostic_text);
    err
}

fn sanitize_optional_message(message: Option<String>) -> Option<String> {
    message
        .as_deref()
        .and_then(sanitize_diagnostic_text)
        .filter(|s| !s.is_empty())
}

fn map_open_port_error(err: PortError, cancel: Option<&CancelToken>) -> TransferBridgeError {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return TransferBridgeError::Cancelled;
    }
    if err.is_unsupported_rpc() {
        return TransferBridgeError::Unsupported("Remote host does not support this transfer lane");
    }
    match err.code.as_str() {
        "timeout" => TransferBridgeError::TimedOut,
        "session_closed" => TransferBridgeError::StaleGeneration,
        "host_offline" => TransferBridgeError::HostOffline,
        _ => TransferBridgeError::Remote(sanitize_port_error(err)),
    }
}

fn map_recv_port_error(err: PortError, cancel: Option<&CancelToken>) -> TransferBridgeError {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return TransferBridgeError::Cancelled;
    }
    if err.code == "timeout" {
        return TransferBridgeError::TimedOut;
    }
    if err.code == "session_closed" {
        return TransferBridgeError::StaleGeneration;
    }
    TransferBridgeError::Remote(sanitize_port_error(err))
}

fn map_closed_error(err: Option<PortError>, cancel: Option<&CancelToken>) -> TransferBridgeError {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return TransferBridgeError::Cancelled;
    }
    match err {
        Some(port_err) => {
            if port_err.is_unsupported_rpc() {
                TransferBridgeError::Unsupported("Remote host does not support this transfer lane")
            } else if port_err.code == "timeout" {
                TransferBridgeError::TimedOut
            } else if port_err.code == "session_closed" {
                TransferBridgeError::StaleGeneration
            } else {
                TransferBridgeError::Remote(sanitize_port_error(port_err))
            }
        }
        None => TransferBridgeError::Remote(PortError::new(
            "unavailable",
            "Transfer stream closed before completion",
        )),
    }
}

fn map_descriptor_stream_error(err: StreamError) -> TransferBridgeError {
    match err {
        StreamError::PathRejected(msg) | StreamError::Protocol(msg) => {
            TransferBridgeError::InvalidDescriptor(msg)
        }
        StreamError::Transfer(TransferError::InvalidArg(msg)) => {
            TransferBridgeError::InvalidDescriptor(msg)
        }
        other => map_stream_error(other),
    }
}

fn map_stream_error(err: StreamError) -> TransferBridgeError {
    match err {
        StreamError::Cancelled => TransferBridgeError::Cancelled,
        StreamError::TimedOut => TransferBridgeError::TimedOut,
        StreamError::GenerationInvalidated => TransferBridgeError::StaleGeneration,
        StreamError::HashMismatch => TransferBridgeError::HashMismatch,
        StreamError::Conflict(msg) => TransferBridgeError::Conflict(msg),
        StreamError::FrameTooLarge { limit, .. } => TransferBridgeError::Oversize {
            limit: limit as u64,
        },
        StreamError::Transfer(TransferError::SizeOverflow) => TransferBridgeError::Oversize {
            limit: MAX_TRANSFER_BYTES,
        },
        StreamError::Transfer(TransferError::SizeMismatch { received, expected }) => {
            TransferBridgeError::SizeMismatch { received, expected }
        }
        StreamError::Protocol(msg) => TransferBridgeError::Protocol(msg),
        other => TransferBridgeError::LocalStream(other),
    }
}

fn bridge_cancel_flag(
    cancel: Option<&CancelToken>,
    flag: Arc<AtomicBool>,
) -> Option<CancelListenerGuard> {
    cancel.map(|token| {
        token.on_cancel(move || {
            flag.store(true, Ordering::Release);
        })
    })
}

struct WatchdogState {
    done: bool,
    idle_deadline: Instant,
}

/// Bounds blocking upload writes (`MuxStreamHandle::write`) by waking credit waits on
/// hard or sliding idle timeout without leaking background threads.
struct UploadWatchdog {
    effective_cancel: CancelToken,
    timed_out: Arc<AtomicBool>,
    state: Arc<(Mutex<WatchdogState>, Condvar)>,
    idle_timeout: Option<Duration>,
    hard_deadline: Instant,
    _caller_guard: Option<CancelListenerGuard>,
    handle: Option<JoinHandle<()>>,
}

impl UploadWatchdog {
    fn start(
        hard_deadline: Instant,
        idle_timeout: Option<Duration>,
        caller_cancel: Option<&CancelToken>,
    ) -> Result<Self, TransferBridgeError> {
        let effective_cancel = CancelToken::new();
        let timed_out = Arc::new(AtomicBool::new(false));
        let caller_guard = caller_cancel.map(|token| {
            let forward = effective_cancel.clone();
            token.on_cancel(move || forward.cancel("Transfer cancelled"))
        });

        let now = Instant::now();
        let initial_idle = idle_timeout.map_or(hard_deadline, |d| (now + d).min(hard_deadline));
        let state = Arc::new((
            Mutex::new(WatchdogState {
                done: false,
                idle_deadline: initial_idle,
            }),
            Condvar::new(),
        ));

        let state_bg = Arc::clone(&state);
        let timed_out_bg = Arc::clone(&timed_out);
        let cancel_bg = effective_cancel.clone();
        let handle = thread::Builder::new()
            .name("ssh-transfer-deadline".to_string())
            .spawn(move || {
                let (lock, cv) = &*state_bg;
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !guard.done {
                    let now = Instant::now();
                    let next_wake = guard.idle_deadline.min(hard_deadline);
                    if now >= next_wake {
                        drop(guard);
                        timed_out_bg.store(true, Ordering::Release);
                        cancel_bg.cancel(SANITIZED_TIMEOUT_MESSAGE);
                        return;
                    }
                    let (next, _) = cv
                        .wait_timeout(guard, next_wake - now)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = next;
                }
            })
            .map_err(|_| {
                TransferBridgeError::Protocol("Failed to start transfer deadline watchdog")
            })?;

        Ok(Self {
            effective_cancel,
            timed_out,
            state,
            idle_timeout,
            hard_deadline,
            _caller_guard: caller_guard,
            handle: Some(handle),
        })
    }

    fn cancel_token(&self) -> &CancelToken {
        &self.effective_cancel
    }

    fn touch(&self) {
        if let Some(idle) = self.idle_timeout {
            let (lock, cv) = &*self.state;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.idle_deadline = (Instant::now() + idle).min(self.hard_deadline);
            cv.notify_one();
        }
    }

    fn check_active(&self, caller_cancel: Option<&CancelToken>) -> Result<(), TransferBridgeError> {
        if caller_cancel.is_some_and(CancelToken::is_cancelled) {
            return Err(TransferBridgeError::Cancelled);
        }
        if self.timed_out.load(Ordering::Acquire) || Instant::now() >= self.hard_deadline {
            return Err(TransferBridgeError::TimedOut);
        }
        Ok(())
    }

    fn classify_stream_error(
        &self,
        err: StreamError,
        caller_cancel: Option<&CancelToken>,
    ) -> TransferBridgeError {
        if caller_cancel.is_some_and(CancelToken::is_cancelled) {
            return TransferBridgeError::Cancelled;
        }
        if self.timed_out.load(Ordering::Acquire) {
            return TransferBridgeError::TimedOut;
        }
        map_stream_error(err)
    }

    fn classify_port_error(
        &self,
        err: PortError,
        caller_cancel: Option<&CancelToken>,
    ) -> TransferBridgeError {
        if caller_cancel.is_some_and(CancelToken::is_cancelled) {
            return TransferBridgeError::Cancelled;
        }
        if self.timed_out.load(Ordering::Acquire) || err.code == "timeout" {
            return TransferBridgeError::TimedOut;
        }
        if err.code == "session_closed" {
            return TransferBridgeError::StaleGeneration;
        }
        TransferBridgeError::Remote(sanitize_port_error(err))
    }

    fn classify_bridge_error(
        &self,
        err: TransferBridgeError,
        caller_cancel: Option<&CancelToken>,
    ) -> TransferBridgeError {
        if caller_cancel.is_some_and(CancelToken::is_cancelled) {
            return TransferBridgeError::Cancelled;
        }
        if self.timed_out.load(Ordering::Acquire) {
            return TransferBridgeError::TimedOut;
        }
        err
    }
}

impl Drop for UploadWatchdog {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.state;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.done = true;
            cv.notify_one();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::HashMap;
    use std::fs;
    use std::sync::atomic::AtomicUsize;

    use serde_json::json;
    use tempfile::TempDir;

    use crate::desktop::ssh::tunnels::{
        CallbackFrameTransport, GenerationMuxRouter, OutboundFrame, RemoteDataControlPort,
        TunnelVia,
    };
    use crate::transport::streams::{
        AuthorizedRoot, SourceOpenOptions, WriterOpenOptions, encode_ndjson_frame,
    };
    use crate::transport::transfer::sha256_hex;

    type PeerOutboundHandler =
        Arc<dyn Fn(&Arc<GenerationMuxRouter>, &str, u64, OutboundFrame) + Send + Sync>;

    struct TestHub {
        router: Arc<GenerationMuxRouter>,
        generations: Arc<Mutex<HashMap<String, u64>>>,
        open_calls: Arc<AtomicUsize>,
        sent_frames: Arc<Mutex<Vec<(String, u64, OutboundFrame)>>>,
    }

    impl TestHub {
        fn new(host_id: &str, generation: u64, on_frame: PeerOutboundHandler) -> Self {
            let sent_frames: Arc<Mutex<Vec<(String, u64, OutboundFrame)>>> =
                Arc::new(Mutex::new(Vec::new()));
            let sent_for_cb = Arc::clone(&sent_frames);
            let router_slot: Arc<Mutex<Option<Arc<GenerationMuxRouter>>>> =
                Arc::new(Mutex::new(None));
            let router_for_cb = Arc::clone(&router_slot);

            let transport = Arc::new(CallbackFrameTransport::new(
                move |host: &str, generation: u64, frame: OutboundFrame| {
                    sent_for_cb
                        .lock()
                        .unwrap()
                        .push((host.to_string(), generation, frame.clone()));
                    let router = router_for_cb.lock().unwrap().clone().expect("router ready");
                    on_frame(&router, host, generation, frame);
                    Ok(())
                },
            ));

            let router = Arc::new(GenerationMuxRouter::new(transport));
            *router_slot.lock().unwrap() = Some(Arc::clone(&router));

            let mut generations = HashMap::new();
            generations.insert(host_id.to_string(), generation);
            Self {
                router,
                generations: Arc::new(Mutex::new(generations)),
                open_calls: Arc::new(AtomicUsize::new(0)),
                sent_frames,
            }
        }

        fn set_generation(&self, host_id: &str, generation: Option<u64>) {
            let mut guard = self.generations.lock().unwrap();
            match generation {
                Some(gen_id) => {
                    guard.insert(host_id.to_string(), gen_id);
                }
                None => {
                    guard.remove(host_id);
                }
            }
        }
    }

    impl RemoteTunnelsHub for TestHub {
        fn settings_generation(&self, host_id: &str) -> Option<u64> {
            self.generations.lock().unwrap().get(host_id).copied()
        }

        fn data_control_port(
            &self,
            _host_id: &str,
        ) -> Result<Arc<dyn RemoteDataControlPort>, PortError> {
            Err(PortError::new("unsupported", "unused in transfer tests"))
        }

        fn via_of_host(&self, _host_id: &str) -> TunnelVia {
            TunnelVia::Direct
        }

        fn open_data_stream_for_generation(
            &self,
            host_id: &str,
            generation: u64,
            target: LaneTarget,
            meta: Option<Map<String, Value>>,
            options: OpenStreamOptions,
        ) -> Result<Arc<MuxStreamHandle>, PortError> {
            self.open_calls.fetch_add(1, Ordering::SeqCst);
            if self.settings_generation(host_id) != Some(generation) {
                return Err(PortError::new("session_closed", "stale generation"));
            }
            self.router
                .open_stream(host_id, generation, target, meta, options)
        }
    }

    fn count_part_files(dir: &std::path::Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".part"))
            .count()
    }

    #[test]
    fn download_file_streams_header_with_inline_body_verifies_sha256_and_publishes() {
        let dir = TempDir::new().unwrap();
        let root = AuthorizedRoot::open(dir.path()).unwrap();
        let body: Vec<u8> = (0..18_000u32).map(|i| (i % 251) as u8).collect();
        let expected_sha = sha256_hex(&body);
        let body_for_peer = body.clone();

        let hub = TestHub::new(
            "host-1",
            3,
            Arc::new(move |router, host, gen_id, frame| {
                if let OutboundFrame::Json(msg) = frame
                    && msg.get("type").and_then(Value::as_str) == Some("lane.open")
                {
                    assert_eq!(
                        msg["target"],
                        json!({ "kind": "core", "service": "file-transfer" })
                    );
                    assert_eq!(msg["meta"]["op"], json!("pull-file"));
                    assert_eq!(msg["meta"]["path"], json!("src/report.bin"));
                    let stream_id = msg["stream"].as_u64().unwrap() as u32;
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    let payload = body_for_peer.clone();
                    thread::spawn(move || {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": true,
                                "initWindow": 65536,
                            }),
                        );
                        // Pack PullFileAck and the first 500 body bytes into one packet.
                        let mut first = encode_ndjson_frame(&PullFileAck {
                            ok: true,
                            filename: "report.bin".to_string(),
                            size_bytes: payload.len() as u64,
                            offset: 0,
                            length: payload.len() as u64,
                            mtime_ms: 1_700_000_000_000.0,
                        })
                        .unwrap();
                        first.extend_from_slice(&payload[..500]);
                        router.route_bytes(&host, gen_id, stream_id, &first);

                        for chunk in payload[500..].chunks(4096) {
                            router.route_bytes(&host, gen_id, stream_id, chunk);
                        }
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({ "type": "stream.end", "stream": stream_id }),
                        );
                    });
                }
            }),
        );

        let mut writer_opts = WriterOpenOptions::new("report.bin");
        writer_opts.expected_sha256 = Some(expected_sha.clone());
        let mut writer = TransferWriter::open(&root, writer_opts).unwrap();

        let mut desc = RemoteFileDescriptor::new("src/report.bin");
        desc.expected_size = Some(body.len() as u64);

        let mut progress = Vec::new();
        let res = download_file(
            &hub,
            "host-1",
            3,
            &desc,
            &mut writer,
            PublishMode::CreateNew,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |p| progress.push(p),
        )
        .expect("download_file should succeed");

        assert_eq!(res.ack.filename, "report.bin");
        assert_eq!(res.published.bytes_written, body.len() as u64);
        assert_eq!(res.published.sha256, expected_sha);
        assert_eq!(fs::read(&res.published.saved_path).unwrap(), body);
        assert_eq!(count_part_files(dir.path()), 0);
        assert_eq!(progress.first().unwrap().bytes_transferred, 0);
        assert_eq!(
            progress.last().unwrap().bytes_transferred,
            body.len() as u64
        );
        assert_eq!(
            progress.last().unwrap().total_bytes,
            Some(body.len() as u64)
        );
    }

    #[test]
    fn download_file_rejects_oversize_and_expected_size_conflict_before_writing() {
        let dir = TempDir::new().unwrap();
        let root = AuthorizedRoot::open(dir.path()).unwrap();

        let hub = TestHub::new(
            "host-1",
            1,
            Arc::new(move |router, host, gen_id, frame| {
                if let OutboundFrame::Json(msg) = frame
                    && msg.get("type").and_then(Value::as_str) == Some("lane.open")
                {
                    let stream_id = msg["stream"].as_u64().unwrap() as u32;
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    thread::spawn(move || {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": true,
                                "initWindow": 65536,
                            }),
                        );
                        let ack = encode_ndjson_frame(&PullFileAck {
                            ok: true,
                            filename: "big.bin".to_string(),
                            size_bytes: 2048,
                            offset: 0,
                            length: 2048,
                            mtime_ms: 100.0,
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &ack);
                    });
                }
            }),
        );

        // Oversize ACK fails before any byte is written and cleans up staging file.
        let mut writer = TransferWriter::open(&root, WriterOpenOptions::new("big.bin")).unwrap();
        let err = download_file(
            &hub,
            "host-1",
            1,
            &RemoteFileDescriptor::new("big.bin"),
            &mut writer,
            PublishMode::CreateNew,
            &TransferOptions::default()
                .with_max_bytes(1024)
                .with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err, TransferBridgeError::Oversize { limit: 1024 });
        assert_eq!(err.safe_code(), "operation_restricted");
        assert_eq!(count_part_files(dir.path()), 0);
        assert!(!dir.path().join("big.bin").exists());

        // Verify sanitized cancel message never leaks local paths.
        let cancels: Vec<Value> = hub
            .sent_frames
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(_, _, f)| match f {
                OutboundFrame::Json(v)
                    if v.get("type").and_then(Value::as_str) == Some("stream.cancel") =>
                {
                    Some(v.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(cancels.len(), 1);
        assert_eq!(
            cancels[0]["error"]["message"],
            json!(SANITIZED_CANCEL_MESSAGE)
        );

        // Expected-size mismatch fails with conflict before writing.
        let mut writer2 = TransferWriter::open(&root, WriterOpenOptions::new("big2.bin")).unwrap();
        let mut desc = RemoteFileDescriptor::new("big.bin");
        desc.expected_size = Some(512);
        let err2 = download_file(
            &hub,
            "host-1",
            1,
            &desc,
            &mut writer2,
            PublishMode::CreateNew,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err2.safe_code(), "conflict");
        assert_eq!(count_part_files(dir.path()), 0);
    }

    #[test]
    fn download_file_fails_on_unsupported_peer_and_stale_generation_before_writing() {
        let dir = TempDir::new().unwrap();
        let root = AuthorizedRoot::open(dir.path()).unwrap();

        let hub = TestHub::new(
            "host-1",
            5,
            Arc::new(move |router, host, gen_id, frame| {
                if let OutboundFrame::Json(msg) = frame
                    && msg.get("type").and_then(Value::as_str) == Some("lane.open")
                {
                    let stream_id = msg["stream"].as_u64().unwrap() as u32;
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    thread::spawn(move || {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": false,
                                "error": {
                                    "code": "unsupported",
                                    "message": "file-transfer unsupported",
                                },
                            }),
                        );
                    });
                }
            }),
        );

        // Stale generation fails before opening any Data Lane stream.
        let mut writer_stale =
            TransferWriter::open(&root, WriterOpenOptions::new("stale.txt")).unwrap();
        let err_stale = download_file(
            &hub,
            "host-1",
            4,
            &RemoteFileDescriptor::new("notes.txt"),
            &mut writer_stale,
            PublishMode::CreateNew,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err_stale, TransferBridgeError::StaleGeneration);
        assert_eq!(hub.open_calls.load(Ordering::SeqCst), 0);
        assert_eq!(count_part_files(dir.path()), 0);

        // Unsupported peer rejects on lane.ack before writing a single byte.
        let mut writer_unsup =
            TransferWriter::open(&root, WriterOpenOptions::new("unsup.txt")).unwrap();
        let err_unsup = download_file(
            &hub,
            "host-1",
            5,
            &RemoteFileDescriptor::new("notes.txt"),
            &mut writer_unsup,
            PublishMode::CreateNew,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err_unsup.safe_code(), "unsupported_op");
        assert_eq!(count_part_files(dir.path()), 0);
        assert!(!dir.path().join("unsup.txt").exists());
    }

    #[test]
    fn download_archive_streams_zip_and_rejects_unsupported_format_before_opening() {
        let dir = TempDir::new().unwrap();
        let root = AuthorizedRoot::open(dir.path()).unwrap();
        let fake_zip = b"PK\x03\x04demo-zip-payload-bytes".to_vec();
        let zip_for_peer = fake_zip.clone();

        let hub = TestHub::new(
            "host-z",
            2,
            Arc::new(move |router, host, gen_id, frame| {
                if let OutboundFrame::Json(msg) = frame
                    && msg.get("type").and_then(Value::as_str) == Some("lane.open")
                {
                    assert_eq!(msg["meta"]["op"], json!("pull-archive"));
                    assert_eq!(msg["meta"]["format"], json!("zip"));
                    let stream_id = msg["stream"].as_u64().unwrap() as u32;
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    let payload = zip_for_peer.clone();
                    thread::spawn(move || {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": true,
                                "initWindow": 65536,
                            }),
                        );
                        let ack = encode_ndjson_frame(&PullArchiveAck {
                            ok: true,
                            archive_name: "docs.zip".to_string(),
                            entry_count: 3,
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &ack);
                        router.route_bytes(&host, gen_id, stream_id, &payload);
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({ "type": "stream.end", "stream": stream_id }),
                        );
                    });
                }
            }),
        );

        // Unsupported archive format fails BEFORE open_data_stream_for_generation.
        let mut bad_writer =
            TransferWriter::open(&root, WriterOpenOptions::new("bad.tar")).unwrap();
        let bad_desc = RemoteArchiveDescriptor {
            paths: vec!["docs".to_string()],
            format: Some("tar.gz".to_string()),
            project_path: None,
            archive_name: None,
        };
        let err = download_archive(
            &hub,
            "host-z",
            2,
            &bad_desc,
            &mut bad_writer,
            PublishMode::CreateNew,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err.safe_code(), "unsupported_op");
        assert_eq!(hub.open_calls.load(Ordering::SeqCst), 0);
        assert_eq!(count_part_files(dir.path()), 0);

        // Valid zip archive streams and publishes atomically.
        let mut writer = TransferWriter::open(&root, WriterOpenOptions::new("docs.zip")).unwrap();
        let mut events = Vec::new();
        let res = download_archive(
            &hub,
            "host-z",
            2,
            &RemoteArchiveDescriptor::zip(vec!["docs".to_string()]),
            &mut writer,
            PublishMode::CreateNew,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |p| events.push(p),
        )
        .expect("archive download should succeed");

        assert_eq!(res.ack.archive_name, "docs.zip");
        assert_eq!(res.ack.entry_count, 3);
        assert_eq!(fs::read(&res.published.saved_path).unwrap(), fake_zip);
        assert!(events.iter().all(|p| p.total_bytes.is_none()));
        assert_eq!(
            events.last().unwrap().bytes_transferred,
            fake_zip.len() as u64
        );
    }

    #[test]
    fn upload_file_streams_with_credit_backpressure_and_verifies_done() {
        let dir = TempDir::new().unwrap();
        let src_bytes: Vec<u8> = (0..10_000u32).map(|i| ((i * 7) % 253) as u8).collect();
        fs::write(dir.path().join("payload.bin"), &src_bytes).unwrap();
        let root = AuthorizedRoot::open(dir.path()).unwrap();

        let received = Arc::new(Mutex::new(Vec::<u8>::new()));
        let recv_for_peer = Arc::clone(&received);
        let expected_len = src_bytes.len() as u64;
        let expected_sha = sha256_hex(&src_bytes);
        let sha_for_peer = expected_sha.clone();

        let hub = TestHub::new(
            "host-up",
            7,
            Arc::new(move |router, host, gen_id, frame| match frame {
                OutboundFrame::Json(msg) => {
                    let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("");
                    let stream_id = msg.get("stream").and_then(Value::as_u64).unwrap_or(0) as u32;
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    if msg_type == "lane.open" {
                        assert_eq!(
                            msg["target"],
                            json!({ "kind": "core", "service": "file-transfer" })
                        );
                        assert_eq!(msg["meta"]["op"], json!("push-file"));
                        assert_eq!(msg["meta"]["sizeBytes"], json!(expected_len));
                        assert_eq!(msg["meta"]["sha256"], json!(sha_for_peer));
                        thread::spawn(move || {
                            // Small peer window (2048 bytes) forces lane.credit backpressure.
                            router.route_json(
                                &host,
                                gen_id,
                                &json!({
                                    "type": "lane.ack",
                                    "stream": stream_id,
                                    "ok": true,
                                    "initWindow": 2048,
                                }),
                            );
                            let ack = encode_ndjson_frame(&PushFileAck {
                                ok: true,
                                resume_offset: 0,
                            })
                            .unwrap();
                            router.route_bytes(&host, gen_id, stream_id, &ack);
                        });
                    } else if msg_type == "stream.end" {
                        let recv = Arc::clone(&recv_for_peer);
                        thread::spawn(move || {
                            let bytes = recv.lock().unwrap().clone();
                            let done = encode_ndjson_frame(&PushFileDone {
                                done: true,
                                saved_path: "/remote/payload.bin".to_string(),
                                saved_name: "payload.bin".to_string(),
                                bytes_written: bytes.len() as u64,
                                sha256: sha256_hex(&bytes),
                            })
                            .unwrap();
                            router.route_bytes(&host, gen_id, stream_id, &done);
                            router.route_json(
                                &host,
                                gen_id,
                                &json!({ "type": "stream.end", "stream": stream_id }),
                            );
                        });
                    }
                }
                OutboundFrame::Bytes { stream, data } => {
                    let len = data.len();
                    recv_for_peer.lock().unwrap().extend_from_slice(&data);
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    thread::spawn(move || {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.credit",
                                "stream": stream,
                                "addBytes": len,
                            }),
                        );
                    });
                }
            }),
        );

        let mut source = SourceReader::open(&root, SourceOpenOptions::new("payload.bin")).unwrap();
        let mut progress = Vec::new();
        let res = upload_file(
            &hub,
            "host-up",
            7,
            &RemoteUploadDescriptor::new("payload.bin"),
            &mut source,
            &TransferOptions::default()
                .with_chunk_bytes(1024)
                .with_timeout(Duration::from_secs(5)),
            |p| progress.push(p),
        )
        .expect("upload_file should succeed");

        assert_eq!(res.resumed_from, 0);
        assert_eq!(res.done.bytes_written, expected_len);
        assert_eq!(res.done.sha256, expected_sha);
        assert_eq!(*received.lock().unwrap(), src_bytes);
        assert_eq!(progress.first().unwrap().bytes_transferred, 0);
        assert_eq!(progress.last().unwrap().bytes_transferred, expected_len);
    }

    #[test]
    fn upload_file_handles_remote_decline_and_done_hash_mismatch() {
        let dir = TempDir::new().unwrap();
        let src_bytes = b"hello remote upload".to_vec();
        fs::write(dir.path().join("note.txt"), &src_bytes).unwrap();
        let root = AuthorizedRoot::open(dir.path()).unwrap();

        let body_sent = Arc::new(AtomicUsize::new(0));
        let body_for_peer = Arc::clone(&body_sent);

        let hub = TestHub::new(
            "host-rej",
            1,
            Arc::new(move |router, host, gen_id, frame| match frame {
                OutboundFrame::Json(msg) => {
                    let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("");
                    let stream_id = msg.get("stream").and_then(Value::as_u64).unwrap_or(0) as u32;
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    if msg_type == "lane.open" {
                        let name = msg["meta"]["filename"].as_str().unwrap().to_string();
                        thread::spawn(move || {
                            router.route_json(
                                &host,
                                gen_id,
                                &json!({
                                    "type": "lane.ack",
                                    "stream": stream_id,
                                    "ok": true,
                                    "initWindow": 65536,
                                }),
                            );
                            let reply = if name == "declined.txt" {
                                json!({
                                    "ok": false,
                                    "error": "declined",
                                    "message": "User declined upload",
                                })
                            } else {
                                json!({ "ok": true, "resumeOffset": 0 })
                            };
                            let encoded = encode_ndjson_frame(&reply).unwrap();
                            router.route_bytes(&host, gen_id, stream_id, &encoded);
                        });
                    } else if msg_type == "stream.end" {
                        let len = src_bytes.len();
                        thread::spawn(move || {
                            let bad_done = encode_ndjson_frame(&PushFileDone {
                                done: true,
                                saved_path: "/remote/corrupt.txt".to_string(),
                                saved_name: "corrupt.txt".to_string(),
                                bytes_written: len as u64,
                                sha256: "0".repeat(64),
                            })
                            .unwrap();
                            router.route_bytes(&host, gen_id, stream_id, &bad_done);
                        });
                    }
                }
                OutboundFrame::Bytes { data, .. } => {
                    body_for_peer.fetch_add(data.len(), Ordering::SeqCst);
                }
            }),
        );

        let mut source1 = SourceReader::open(&root, SourceOpenOptions::new("note.txt")).unwrap();
        let err1 = upload_file(
            &hub,
            "host-rej",
            1,
            &RemoteUploadDescriptor::new("declined.txt"),
            &mut source1,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err1.safe_code(), "operation_restricted");
        assert_eq!(body_sent.load(Ordering::SeqCst), 0);

        let mut source2 = SourceReader::open(&root, SourceOpenOptions::new("note.txt")).unwrap();
        let err2 = upload_file(
            &hub,
            "host-rej",
            1,
            &RemoteUploadDescriptor::new("corrupt.txt"),
            &mut source2,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err2, TransferBridgeError::HashMismatch);
    }

    #[test]
    fn upload_to_inbox_supports_resume_offset_and_structured_rejections() {
        let dir = TempDir::new().unwrap();
        let src_bytes = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ".to_vec();
        fs::write(dir.path().join("drop.txt"), &src_bytes).unwrap();
        let root = AuthorizedRoot::open(dir.path()).unwrap();

        let received = Arc::new(Mutex::new(Vec::<u8>::new()));
        let recv_for_peer = Arc::clone(&received);
        let resume_at = 10u64;
        let prefix = src_bytes[..resume_at as usize].to_vec();

        let hub = TestHub::new(
            "host-in",
            2,
            Arc::new(move |router, host, gen_id, frame| match frame {
                OutboundFrame::Json(msg) => {
                    let msg_type = msg.get("type").and_then(Value::as_str).unwrap_or("");
                    let stream_id = msg.get("stream").and_then(Value::as_u64).unwrap_or(0) as u32;
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    if msg_type == "lane.open" {
                        assert_eq!(msg["target"], json!({ "kind": "core", "service": "inbox" }));
                        let tid = msg["meta"]["transferId"].as_str().unwrap().to_string();
                        thread::spawn(move || {
                            router.route_json(
                                &host,
                                gen_id,
                                &json!({
                                    "type": "lane.ack",
                                    "stream": stream_id,
                                    "ok": true,
                                    "initWindow": 65536,
                                }),
                            );
                            let reply = if tid == "reject-full" {
                                json!({ "ok": false, "error": "disk_full", "message": "No space" })
                            } else {
                                json!({ "ok": true, "resumeOffset": resume_at })
                            };
                            let encoded = encode_ndjson_frame(&reply).unwrap();
                            router.route_bytes(&host, gen_id, stream_id, &encoded);
                            if tid == "reject-full" {
                                router.route_json(
                                    &host,
                                    gen_id,
                                    &json!({ "type": "stream.end", "stream": stream_id }),
                                );
                            }
                        });
                    } else if msg_type == "stream.end" {
                        let recv = Arc::clone(&recv_for_peer);
                        let pref = prefix.clone();
                        thread::spawn(move || {
                            let mut full = pref;
                            full.extend_from_slice(&recv.lock().unwrap());
                            let complete = json!({
                                "done": true,
                                "savedName": "drop (1).txt",
                                "bytesWritten": full.len(),
                                "sha256": sha256_hex(&full),
                            });
                            let encoded = encode_ndjson_frame(&complete).unwrap();
                            router.route_bytes(&host, gen_id, stream_id, &encoded);
                            router.route_json(
                                &host,
                                gen_id,
                                &json!({ "type": "stream.end", "stream": stream_id }),
                            );
                        });
                    }
                }
                OutboundFrame::Bytes { data, .. } => {
                    recv_for_peer.lock().unwrap().extend_from_slice(&data);
                }
            }),
        );

        let mut source = SourceReader::open(&root, SourceOpenOptions::new("drop.txt")).unwrap();
        let mut progress = Vec::new();
        let res = upload_to_inbox(
            &hub,
            "host-in",
            2,
            &InboxUploadDescriptor::new("tx-resume-1", "drop.txt"),
            &mut source,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |p| progress.push(p),
        )
        .expect("resumed inbox upload should succeed");

        assert_eq!(res.resumed_from, resume_at);
        assert_eq!(res.saved_name, "drop (1).txt");
        assert_eq!(res.bytes_written, src_bytes.len() as u64);
        assert_eq!(*received.lock().unwrap(), src_bytes[resume_at as usize..]);
        assert_eq!(progress[0].bytes_transferred, resume_at);
        assert_eq!(progress[0].resume_offset, resume_at);

        // Structured inbox offer rejection maps to operation_restricted without sending body.
        let mut source2 = SourceReader::open(&root, SourceOpenOptions::new("drop.txt")).unwrap();
        let err = upload_to_inbox(
            &hub,
            "host-in",
            2,
            &InboxUploadDescriptor::new("reject-full", "drop.txt"),
            &mut source2,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(
            err,
            TransferBridgeError::InboxOfferRejected {
                error: InboxOfferErrorCode::DiskFull,
                message: Some("No space".to_string()),
            }
        );
        assert_eq!(err.safe_code(), "operation_restricted");
    }

    #[test]
    fn upload_times_out_when_peer_stalls_credit_and_download_honors_cancel() {
        let dir = TempDir::new().unwrap();
        let big_payload = vec![0xABu8; 8192];
        fs::write(dir.path().join("stall.bin"), &big_payload).unwrap();
        let root = AuthorizedRoot::open(dir.path()).unwrap();

        // Peer grants only 512 bytes of initial window and never sends lane.credit.
        let stall_hub = TestHub::new(
            "host-stall",
            1,
            Arc::new(move |router, host, gen_id, frame| {
                if let OutboundFrame::Json(msg) = frame
                    && msg.get("type").and_then(Value::as_str) == Some("lane.open")
                {
                    let stream_id = msg["stream"].as_u64().unwrap() as u32;
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    thread::spawn(move || {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": true,
                                "initWindow": 512,
                            }),
                        );
                        let ack = encode_ndjson_frame(&PushFileAck {
                            ok: true,
                            resume_offset: 0,
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &ack);
                    });
                }
            }),
        );

        let mut source = SourceReader::open(&root, SourceOpenOptions::new("stall.bin")).unwrap();
        let started = Instant::now();
        let err = upload_file(
            &stall_hub,
            "host-stall",
            1,
            &RemoteUploadDescriptor::new("stall.bin"),
            &mut source,
            &TransferOptions::default()
                .with_chunk_bytes(1024)
                .with_timeout(Duration::from_millis(80)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err, TransferBridgeError::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(2));

        // Download cancelled mid-stream wakes immediately and removes staging file.
        let cancel = CancelToken::new();
        let cancel_trigger = cancel.clone();
        let cancel_hub = TestHub::new(
            "host-cancel",
            1,
            Arc::new(move |router, host, gen_id, frame| {
                if let OutboundFrame::Json(msg) = frame
                    && msg.get("type").and_then(Value::as_str) == Some("lane.open")
                {
                    let stream_id = msg["stream"].as_u64().unwrap() as u32;
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    let trigger = cancel_trigger.clone();
                    thread::spawn(move || {
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": true,
                                "initWindow": 65536,
                            }),
                        );
                        let ack = encode_ndjson_frame(&PullFileAck {
                            ok: true,
                            filename: "wait.bin".to_string(),
                            size_bytes: 1000,
                            offset: 0,
                            length: 1000,
                            mtime_ms: 1.0,
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &ack);
                        thread::sleep(Duration::from_millis(25));
                        trigger.cancel("user cancelled");
                    });
                }
            }),
        );

        let mut writer = TransferWriter::open(&root, WriterOpenOptions::new("wait.bin")).unwrap();
        let cancel_err = download_file(
            &cancel_hub,
            "host-cancel",
            1,
            &RemoteFileDescriptor::new("wait.bin"),
            &mut writer,
            PublishMode::CreateNew,
            &TransferOptions::default()
                .with_timeout(Duration::from_secs(5))
                .with_cancel(cancel),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(cancel_err, TransferBridgeError::Cancelled);
        assert_eq!(count_part_files(dir.path()), 0);
        assert!(!dir.path().join("wait.bin").exists());
    }

    #[test]
    fn probe_remote_file_distinguishes_file_and_directory_and_zero_byte_download_succeeds() {
        let dir = TempDir::new().unwrap();
        let root = AuthorizedRoot::open(dir.path()).unwrap();

        let hub = TestHub::new(
            "host-p",
            4,
            Arc::new(move |router, host, gen_id, frame| {
                if let OutboundFrame::Json(msg) = frame
                    && msg.get("type").and_then(Value::as_str) == Some("lane.open")
                {
                    let stream_id = msg["stream"].as_u64().unwrap() as u32;
                    let path = msg["meta"]["path"].as_str().unwrap().to_string();
                    let router = Arc::clone(router);
                    let host = host.to_string();
                    thread::spawn(move || {
                        if path == "folder" {
                            router.route_json(
                                &host,
                                gen_id,
                                &json!({
                                    "type": "lane.ack",
                                    "stream": stream_id,
                                    "ok": false,
                                    "error": {
                                        "code": "invalid_params",
                                        "message": "Target path is a directory",
                                        "data": { "reason": "is_directory" },
                                    },
                                }),
                            );
                            return;
                        }
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({
                                "type": "lane.ack",
                                "stream": stream_id,
                                "ok": true,
                                "initWindow": 65536,
                            }),
                        );
                        let ack = encode_ndjson_frame(&PullFileAck {
                            ok: true,
                            filename: "empty.txt".to_string(),
                            size_bytes: 0,
                            offset: 0,
                            length: 0,
                            mtime_ms: 42.0,
                        })
                        .unwrap();
                        router.route_bytes(&host, gen_id, stream_id, &ack);
                        router.route_json(
                            &host,
                            gen_id,
                            &json!({ "type": "stream.end", "stream": stream_id }),
                        );
                    });
                }
            }),
        );

        let kind_dir = probe_remote_file(
            &hub,
            "host-p",
            4,
            &RemoteFileDescriptor::new("folder"),
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
        )
        .unwrap();
        assert_eq!(kind_dir, RemoteTargetKind::Directory);

        let kind_file = probe_remote_file(
            &hub,
            "host-p",
            4,
            &RemoteFileDescriptor::new("empty.txt"),
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
        )
        .unwrap();
        assert!(matches!(kind_file, RemoteTargetKind::File(ack) if ack.filename == "empty.txt"));

        // Generation invalidation mid-transfer prevents publication.
        let mut writer = TransferWriter::open(&root, WriterOpenOptions::new("empty.txt")).unwrap();
        let ok = download_file(
            &hub,
            "host-p",
            4,
            &RemoteFileDescriptor::new("empty.txt"),
            &mut writer,
            PublishMode::CreateNew,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap();
        assert_eq!(ok.published.bytes_written, 0);
        assert_eq!(ok.published.sha256, sha256_hex(b""));

        hub.set_generation("host-p", Some(5));
        let mut writer2 =
            TransferWriter::open(&root, WriterOpenOptions::new("stale-empty.txt")).unwrap();
        let err = download_file(
            &hub,
            "host-p",
            4,
            &RemoteFileDescriptor::new("empty.txt"),
            &mut writer2,
            PublishMode::CreateNew,
            &TransferOptions::default().with_timeout(Duration::from_secs(5)),
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err, TransferBridgeError::StaleGeneration);
        assert!(!dir.path().join("stale-empty.txt").exists());
    }
}
