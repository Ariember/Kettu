//! Local broker job/controller adapter over [`super`] (`ssh::transfers`).
//!
//! Mirrors `native/desktop/preview/live-host-transfer.ts` and the desktop host
//! transfer protocol while reusing [`super::probe_remote_file`],
//! [`super::download_file`], [`super::download_archive`], [`super::upload_file`],
//! [`super::upload_to_inbox`], [`crate::transport::streams`], and
//! [`crate::desktop::files`] workspace-root authorization.
//!
//! Security and lifecycle invariants:
//! - Callers supply a pinned [`RemoteTunnelsHub`], validated [`TransferScope`],
//!   and pre-authorized project scopes, open file handles, or bounded bytes/sinks;
//!   raw client-selected filesystem paths are never accepted.
//! - Staged transfers use single-use private `kettu-gpui-transfer-XXXXXX`
//!   directories holding only `"payload"`, matching GPUI `hosts_live/files/local.rs`.
//! - Enforces generation fencing, data-lane capability checks, size/path/sensitivity
//!   bounds, monotonic progress, cooperative cancel, sliding idle timeouts,
//!   hub disconnect cleanup, and zero leaked staging directories or worker threads.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::desktop::files::handle_scoped as handle_desktop_files_scoped;
use crate::desktop::ssh::tunnels::validate::MAX_HOST_ID_CHARS;
use crate::desktop::ssh::tunnels::{
    CancelListenerGuard, CancelToken, DEFAULT_OPEN_TIMEOUT, RemoteHubEvent, RemoteTunnelsHub,
};
use crate::desktop::ssh::vault::generate_uuid_v4;
use crate::transport::streams::{
    AuthorizedRoot, DEFAULT_IDLE_TIMEOUT, ExpectedFileVersion, HostTransferPhase, HostTransferView,
    MAX_ARCHIVE_PATHS, PublishMode, PublishOutcome, PushOverwriteMode, SourceOpenOptions,
    SourceReader, StreamError, TransferWriter, WriterOpenOptions,
};
use crate::transport::transfer::{
    MAX_ASSEMBLER_BYTES, MAX_CHUNK_BYTES, MAX_SAFE_JS_INT, MAX_TRANSFER_BYTES, TransferError,
    is_valid_transfer_id, normalize_sha256_hex, validate_inbox_filename,
    validate_transfer_filename,
};

use super::{
    DEFAULT_TRANSFER_CHUNK_BYTES, DEFAULT_TRANSFER_TIMEOUT, InboxUploadDescriptor,
    InboxUploadResult, PullArchiveResult, PullFileResult, PushFileResult, RemoteArchiveDescriptor,
    RemoteFileDescriptor, RemoteTargetKind, RemoteUploadDescriptor, TransferBridgeError,
    TransferOptions, TransferProgress, download_archive, download_file, probe_remote_file,
    upload_file, upload_to_inbox,
};

/// Staging directory prefix required by GPUI `hosts_live/files/local.rs`.
pub const STAGING_PREFIX: &str = "kettu-gpui-transfer-";
/// Single regular file inside a private staging directory.
pub const STAGING_PAYLOAD_NAME: &str = "payload";
/// Default global active transfer cap.
pub const DEFAULT_MAX_ACTIVE_JOBS: usize = 16;
/// Default per-host active transfer cap.
pub const DEFAULT_MAX_JOBS_PER_HOST: usize = 4;
/// Default finished-job history cap (matches `MAX_TRANSFER_ITEMS` in `src/shared/remote/transfers.ts`).
pub const DEFAULT_MAX_RETAINED_FINISHED: usize = 20;
/// Maximum payload bytes accepted into an in-memory download sink (64 MiB).
pub const MAX_MEMORY_DOWNLOAD_BYTES: usize = MAX_ASSEMBLER_BYTES;
/// Maximum remote path UTF-8 length accepted by transfer descriptors.
pub const MAX_REMOTE_PATH_BYTES: usize = 4_096;

const STAGING_RANDOM_CHARS: usize = 6;
const STAGING_REMOVE_RETRIES: usize = 3;
const STAGING_REMOVE_RETRY_DELAY: Duration = Duration::from_millis(15);
const STAGING_FILE_MODE: u32 = 0o600;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// Broker-verified host and generation scope pinning a transfer job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferScope {
    pub host_id: String,
    pub generation: u64,
    pub page: Option<u32>,
    pub supports_data_lane: bool,
}

impl TransferScope {
    pub fn new(host_id: impl Into<String>, generation: u64) -> Self {
        Self {
            host_id: host_id.into(),
            generation,
            page: None,
            supports_data_lane: true,
        }
    }

    pub fn for_host_files(
        host_id: impl Into<String>,
        generation: u64,
        page: u32,
        supports_data_lane: bool,
    ) -> Self {
        Self {
            host_id: host_id.into(),
            generation,
            page: Some(page),
            supports_data_lane,
        }
    }

    pub fn with_page(mut self, page: u32) -> Self {
        self.page = Some(page);
        self
    }

    pub fn with_supports_data_lane(mut self, supports: bool) -> Self {
        self.supports_data_lane = supports;
        self
    }

    pub fn validate(&self) -> Result<(), TransferJobError> {
        if !is_valid_host_id(&self.host_id) {
            return Err(TransferJobError::InvalidRequest("Invalid hostId"));
        }
        if self.generation == 0 || self.generation > MAX_SAFE_JS_INT {
            return Err(TransferJobError::InvalidRequest("Invalid generation"));
        }
        if self.page == Some(0) {
            return Err(TransferJobError::InvalidRequest("Invalid hostFiles page"));
        }
        Ok(())
    }

    fn matches_job(&self, other: &Self) -> bool {
        self.host_id == other.host_id
            && self.generation == other.generation
            && self.page == other.page
    }
}

/// Broker-authorized local project/workspace root confining all local reads and writes.
#[derive(Debug, Clone)]
pub struct AuthorizedProjectScope {
    root: AuthorizedRoot,
    block_sensitive: bool,
}

impl AuthorizedProjectScope {
    pub fn from_root(root: AuthorizedRoot) -> Self {
        Self {
            root,
            block_sensitive: true,
        }
    }

    /// Validates and canonicalizes a broker-approved directory root.
    pub fn open_root(root: impl AsRef<Path>) -> Result<Self, TransferJobError> {
        let authorized = AuthorizedRoot::open(root).map_err(TransferJobError::Stream)?;
        Ok(Self::from_root(authorized))
    }

    /// Verifies `target_root` against [`crate::desktop::files::handle_scoped`] (`"roots"`),
    /// enforcing `<profile>/state/projects.json` multi-root membership and worktree isolation
    /// before opening [`AuthorizedRoot`].
    pub fn open_for_workspace(
        profile: &Path,
        base: &Path,
        workspace_root: &Path,
        target_root: Option<&Path>,
    ) -> Result<Self, TransferJobError> {
        let ws_str = workspace_root
            .to_str()
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .ok_or(TransferJobError::OperationRestricted(
                "Workspace root path is not valid UTF-8",
            ))?;
        let reply = handle_desktop_files_scoped(
            profile,
            base,
            workspace_root,
            &json!({ "action": "roots", "project": ws_str }),
        )
        .map_err(|code| map_desktop_files_error(code, "Workspace root authorization failed"))?;

        let allowed_roots = reply.get("roots").and_then(Value::as_array).ok_or(
            TransferJobError::OperationRestricted("Workspace roots response is invalid"),
        )?;

        let chosen: &Path = match target_root {
            None => workspace_root,
            Some(candidate) => {
                if candidate
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    return Err(TransferJobError::OperationRestricted(
                        "Target root must not contain parent traversal",
                    ));
                }
                let candidate_str = candidate
                    .to_str()
                    .filter(|s| !s.is_empty() && !s.contains('\0'))
                    .ok_or(TransferJobError::OperationRestricted(
                        "Target root path is not valid UTF-8",
                    ))?;
                let matched = allowed_roots.iter().any(|entry| {
                    entry
                        .get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|p| same_local_root(p, candidate_str))
                });
                if !matched {
                    return Err(TransferJobError::OperationRestricted(
                        "Target root is outside the authorized workspace scope",
                    ));
                }
                candidate
            }
        };

        Self::open_root(chosen)
    }

    pub fn with_block_sensitive(mut self, block_sensitive: bool) -> Self {
        self.block_sensitive = block_sensitive;
        self
    }

    pub fn root(&self) -> &AuthorizedRoot {
        &self.root
    }

    pub fn display_path(&self) -> &str {
        self.root.display_path()
    }

    pub fn verify_unchanged(&self) -> Result<(), TransferJobError> {
        self.root
            .verify_unchanged()
            .map_err(TransferJobError::Stream)
    }

    /// Opens a confined [`SourceReader`] inside this authorized project scope.
    pub fn open_source(
        &self,
        relative_path: &str,
        expected_version: Option<ExpectedFileVersion>,
        require_single_link: bool,
        max_bytes: u64,
        idle_timeout: Option<Duration>,
    ) -> Result<SourceReader, TransferJobError> {
        validate_project_relative_path(relative_path, self.block_sensitive)?;
        let mut opts = SourceOpenOptions::new(relative_path);
        opts.expected_version = expected_version;
        opts.require_single_link = require_single_link;
        opts.max_bytes = max_bytes.min(MAX_TRANSFER_BYTES);
        opts.idle_timeout = idle_timeout;
        SourceReader::open(&self.root, opts).map_err(TransferJobError::Stream)
    }

    /// Opens a confined [`TransferWriter`] inside this authorized project scope.
    #[allow(clippy::too_many_arguments)]
    pub fn open_writer(
        &self,
        filename: &str,
        target_subdir: Option<&str>,
        create_subdir: bool,
        declared_size: Option<u64>,
        expected_sha256: Option<String>,
        max_bytes: u64,
        idle_timeout: Option<Duration>,
    ) -> Result<TransferWriter, TransferJobError> {
        let safe_name = validate_checked_filename(filename, self.block_sensitive)?;
        if let Some(sub) = target_subdir.filter(|s| !s.is_empty()) {
            validate_project_relative_path(sub, self.block_sensitive)?;
        }
        let mut opts = WriterOpenOptions::new(safe_name);
        opts.target_subdir = target_subdir
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        opts.create_subdir = create_subdir;
        opts.declared_size = declared_size;
        opts.expected_sha256 = expected_sha256;
        opts.max_bytes = max_bytes.min(MAX_TRANSFER_BYTES);
        opts.idle_timeout = idle_timeout;
        TransferWriter::open(&self.root, opts).map_err(TransferJobError::Stream)
    }
}

/// Caller-supplied upload input without raw client filesystem paths.
pub enum UploadSource {
    /// Pre-opened, broker-authorized [`SourceReader`] handle.
    Reader(SourceReader),
    /// Relative path inside a validated [`AuthorizedProjectScope`].
    ProjectFile {
        scope: AuthorizedProjectScope,
        relative_path: String,
        expected_version: Option<ExpectedFileVersion>,
        require_single_link: bool,
    },
    /// Bounded caller-supplied in-memory bytes (staged privately and removed on completion).
    Bytes(Vec<u8>),
}

/// Caller-supplied download output sink without raw client filesystem paths.
pub enum DownloadSink {
    /// Pre-opened, broker-authorized [`TransferWriter`] handle and publication strategy.
    Writer {
        writer: TransferWriter,
        publish: PublishMode,
    },
    /// Validated destination inside an [`AuthorizedProjectScope`].
    ProjectFile {
        scope: AuthorizedProjectScope,
        filename: String,
        target_subdir: Option<String>,
        create_subdir: bool,
        publish: PublishMode,
        expected_sha256: Option<String>,
    },
    /// Bounded in-memory output (capped at [`MAX_MEMORY_DOWNLOAD_BYTES`]).
    Memory { max_bytes: usize },
}

/// Request to prepare a two-phase GPUI staged upload (`Stage` -> `Running` -> `Done`).
#[derive(Debug, Clone)]
pub struct StagedUploadRequest {
    pub filename: String,
    pub size_bytes: u64,
    pub target_dir: Option<String>,
    pub project_path: Option<String>,
    pub overwrite: PushOverwriteMode,
    pub options: Option<TransferOptions>,
    pub block_sensitive: bool,
}

impl StagedUploadRequest {
    pub fn new(filename: impl Into<String>, size_bytes: u64) -> Self {
        Self {
            filename: filename.into(),
            size_bytes,
            target_dir: None,
            project_path: None,
            overwrite: PushOverwriteMode::Rename,
            options: None,
            block_sensitive: true,
        }
    }
}

/// Target for a two-phase GPUI staged download (`Running` -> `Save` -> `release`).
#[derive(Debug, Clone)]
pub enum StagedDownloadTarget {
    File {
        path: String,
        project_path: Option<String>,
        expected_size: u64,
    },
    Archive {
        paths: Vec<String>,
        project_path: Option<String>,
        archive_name: Option<String>,
    },
}

/// Request to start a two-phase GPUI staged file or archive download.
#[derive(Debug, Clone)]
pub struct StagedDownloadRequest {
    pub target: StagedDownloadTarget,
    pub options: Option<TransferOptions>,
    pub block_sensitive: bool,
}

impl StagedDownloadRequest {
    pub fn file(path: impl Into<String>, expected_size: u64) -> Self {
        Self {
            target: StagedDownloadTarget::File {
                path: path.into(),
                project_path: None,
                expected_size,
            },
            options: None,
            block_sensitive: true,
        }
    }

    pub fn archive(paths: Vec<String>) -> Self {
        Self {
            target: StagedDownloadTarget::Archive {
                paths,
                project_path: None,
                archive_name: None,
            },
            options: None,
            block_sensitive: true,
        }
    }
}

/// Request to stream an authorized local source to `core:file-transfer` (`push-file`).
pub struct DirectUploadRequest {
    pub descriptor: RemoteUploadDescriptor,
    pub source: UploadSource,
    pub options: Option<TransferOptions>,
    pub block_sensitive: bool,
}

impl DirectUploadRequest {
    pub fn new(descriptor: RemoteUploadDescriptor, source: UploadSource) -> Self {
        Self {
            descriptor,
            source,
            options: None,
            block_sensitive: true,
        }
    }
}

/// Request to stream an authorized local source to `core:inbox`.
pub struct InboxUploadRequest {
    pub descriptor: InboxUploadDescriptor,
    pub source: UploadSource,
    pub options: Option<TransferOptions>,
    pub block_sensitive: bool,
}

impl InboxUploadRequest {
    pub fn new(descriptor: InboxUploadDescriptor, source: UploadSource) -> Self {
        Self {
            descriptor,
            source,
            options: None,
            block_sensitive: true,
        }
    }
}

/// Request to stream a remote file into an authorized local [`DownloadSink`].
pub struct DirectDownloadRequest {
    pub descriptor: RemoteFileDescriptor,
    pub sink: DownloadSink,
    pub options: Option<TransferOptions>,
    pub block_sensitive: bool,
}

impl DirectDownloadRequest {
    pub fn new(descriptor: RemoteFileDescriptor, sink: DownloadSink) -> Self {
        Self {
            descriptor,
            sink,
            options: None,
            block_sensitive: true,
        }
    }
}

/// Request to stream a remote ZIP archive into an authorized local [`DownloadSink`].
pub struct DirectArchiveRequest {
    pub descriptor: RemoteArchiveDescriptor,
    pub sink: DownloadSink,
    pub options: Option<TransferOptions>,
    pub block_sensitive: bool,
}

impl DirectArchiveRequest {
    pub fn new(descriptor: RemoteArchiveDescriptor, sink: DownloadSink) -> Self {
        Self {
            descriptor,
            sink,
            options: None,
            block_sensitive: true,
        }
    }
}

/// Kind of managed remote transfer job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferJobKind {
    Upload,
    InboxUpload,
    DownloadFile,
    DownloadArchive,
}

/// Verified payload returned by a completed [`DownloadSink::Memory`] transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryDownloadOutput {
    pub name: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub entry_count: Option<u64>,
}

/// Verified metadata for a staged download awaiting GPUI save (`HostTransferPhase::Save`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedDownloadReady {
    pub name: String,
    pub bytes_written: u64,
    pub sha256: String,
    pub entry_count: Option<u64>,
}

/// Completion artifact extracted once via [`TransferJobController::take_outcome`].
#[derive(Debug, Clone, PartialEq)]
pub enum TransferJobOutcome {
    UploadDone(PushFileResult),
    InboxDone(InboxUploadResult),
    DownloadDone(PullFileResult),
    ArchiveDone(PullArchiveResult),
    MemoryDownload(MemoryDownloadOutput),
    StagedDownloadReady(StagedDownloadReady),
}

/// Immutable status snapshot of a tracked transfer job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferJobSnapshot {
    pub ticket: String,
    pub scope: TransferScope,
    pub kind: TransferJobKind,
    pub staged: bool,
    pub phase: HostTransferPhase,
    pub bytes: u64,
    pub total: Option<u64>,
    pub resume_offset: u64,
    pub directory: Option<String>,
    pub error_code: Option<&'static str>,
    pub has_outcome: bool,
}

impl TransferJobSnapshot {
    /// Projects the wire-compatible [`HostTransferView`] (`live-host-transfer.ts`).
    pub fn view(&self) -> HostTransferView {
        let dir = if self.staged {
            self.directory.clone()
        } else {
            None
        };
        HostTransferView::new(self.ticket.clone(), self.phase, self.bytes, self.total, dir)
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self.phase,
            HostTransferPhase::Done | HostTransferPhase::Failed | HostTransferPhase::Oversize
        )
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.phase,
            HostTransferPhase::Stage | HostTransferPhase::Running | HostTransferPhase::Save
        )
    }
}

/// Lifecycle notification kind emitted to [`TransferEventCallback`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferJobEventKind {
    Prepared,
    Started,
    Progress,
    ReadyToSave,
    Completed,
    Oversize,
    Failed,
    Cancelled,
    TimedOut,
    Disconnected,
    Released,
}

/// Lifecycle notification delivered to the broker outside all controller locks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferJobEvent {
    pub kind: TransferJobEventKind,
    pub snapshot: TransferJobSnapshot,
}

pub type TransferEventCallback = Arc<dyn Fn(TransferJobEvent) + Send + Sync>;

/// Sanitized error returned by the transfer job controller.
#[derive(Debug, Clone, PartialEq)]
pub enum TransferJobError {
    InvalidRequest(&'static str),
    InvalidPath(&'static str),
    OperationRestricted(&'static str),
    AgentUnavailable,
    SessionClosed,
    SessionBusy,
    Conflict(&'static str),
    NotFound(&'static str),
    TimedOut,
    Unsupported(&'static str),
    Oversize { limit: u64 },
    RequestFailed(&'static str),
    Bridge(TransferBridgeError),
    Stream(StreamError),
}

impl TransferJobError {
    /// Maps onto the desktop wire `SafeErrorCode` taxonomy without paths or secrets.
    pub fn safe_code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::InvalidPath(_) => "invalid_path",
            Self::OperationRestricted(_) | Self::Oversize { .. } => "operation_restricted",
            Self::AgentUnavailable => "agent_unavailable",
            Self::SessionClosed => "session_closed",
            Self::SessionBusy => "session_busy",
            Self::Conflict(_) => "conflict",
            Self::NotFound(_) => "not_found",
            Self::TimedOut => "timeout",
            Self::Unsupported(_) => "unsupported_op",
            Self::RequestFailed(_) => "request_failed",
            Self::Bridge(err) => err.safe_code(),
            Self::Stream(err) => err.safe_code(),
        }
    }
}

impl fmt::Display for TransferJobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(msg) => write!(f, "invalid_request: {msg}"),
            Self::InvalidPath(msg) => write!(f, "invalid_path: {msg}"),
            Self::OperationRestricted(msg) => write!(f, "operation_restricted: {msg}"),
            Self::AgentUnavailable => {
                f.write_str("agent_unavailable: remote data lane is unavailable")
            }
            Self::SessionClosed => f.write_str("session_closed: transfer session closed"),
            Self::SessionBusy => f.write_str("session_busy: active transfer capacity reached"),
            Self::Conflict(msg) => write!(f, "conflict: {msg}"),
            Self::NotFound(msg) => write!(f, "not_found: {msg}"),
            Self::TimedOut => f.write_str("timeout: transfer timed out"),
            Self::Unsupported(msg) => write!(f, "unsupported_op: {msg}"),
            Self::Oversize { limit } => {
                write!(
                    f,
                    "operation_restricted: transfer exceeds limit of {limit} bytes"
                )
            }
            Self::RequestFailed(msg) => write!(f, "request_failed: {msg}"),
            Self::Bridge(err) => write!(f, "{err}"),
            Self::Stream(err) => write!(f, "{}: {}", err.safe_code(), err.reason()),
        }
    }
}

impl std::error::Error for TransferJobError {}

/// Configuration bounds and callbacks for [`TransferJobController`].
#[derive(Clone)]
pub struct TransferControllerConfig {
    pub max_active_jobs: usize,
    pub max_jobs_per_host: usize,
    pub max_retained_finished: usize,
    pub max_transfer_bytes: u64,
    pub default_timeout: Duration,
    pub idle_timeout: Duration,
    pub open_timeout: Duration,
    pub chunk_bytes: usize,
    pub staging_base_dir: Option<PathBuf>,
    pub on_event: Option<TransferEventCallback>,
}

impl Default for TransferControllerConfig {
    fn default() -> Self {
        Self {
            max_active_jobs: DEFAULT_MAX_ACTIVE_JOBS,
            max_jobs_per_host: DEFAULT_MAX_JOBS_PER_HOST,
            max_retained_finished: DEFAULT_MAX_RETAINED_FINISHED,
            max_transfer_bytes: MAX_TRANSFER_BYTES,
            default_timeout: DEFAULT_TRANSFER_TIMEOUT,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            open_timeout: DEFAULT_OPEN_TIMEOUT,
            chunk_bytes: DEFAULT_TRANSFER_CHUNK_BYTES,
            staging_base_dir: None,
            on_event: None,
        }
    }
}

impl TransferControllerConfig {
    /// One user-confirmed transfer at a time per host, matching `live-host-transfer.ts`.
    pub fn single_host_transfer() -> Self {
        Self {
            max_jobs_per_host: 1,
            ..Self::default()
        }
    }

    fn normalized(mut self) -> Self {
        self.max_active_jobs = self.max_active_jobs.max(1);
        self.max_jobs_per_host = self.max_jobs_per_host.clamp(1, self.max_active_jobs);
        self.max_transfer_bytes = self.max_transfer_bytes.min(MAX_TRANSFER_BYTES);
        if self.default_timeout.is_zero() {
            self.default_timeout = DEFAULT_TRANSFER_TIMEOUT;
        }
        if self.idle_timeout.is_zero() {
            self.idle_timeout = DEFAULT_IDLE_TIMEOUT;
        }
        if self.open_timeout.is_zero() {
            self.open_timeout = DEFAULT_OPEN_TIMEOUT;
        }
        self.chunk_bytes = self.chunk_bytes.clamp(1, MAX_CHUNK_BYTES);
        self
    }
}

impl fmt::Debug for TransferControllerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransferControllerConfig")
            .field("max_active_jobs", &self.max_active_jobs)
            .field("max_jobs_per_host", &self.max_jobs_per_host)
            .field("max_retained_finished", &self.max_retained_finished)
            .field("max_transfer_bytes", &self.max_transfer_bytes)
            .field("default_timeout", &self.default_timeout)
            .field("idle_timeout", &self.idle_timeout)
            .field("open_timeout", &self.open_timeout)
            .field("chunk_bytes", &self.chunk_bytes)
            .field("has_staging_base_dir", &self.staging_base_dir.is_some())
            .field("has_on_event", &self.on_event.is_some())
            .finish()
    }
}

/// Validates a declared transfer byte length against `max_bytes` and `MAX_TRANSFER_BYTES`.
pub fn validate_transfer_size(bytes: u64, max_bytes: u64) -> Result<u64, TransferJobError> {
    if bytes > MAX_SAFE_JS_INT {
        return Err(TransferJobError::InvalidRequest(
            "Transfer size exceeds safe integer range",
        ));
    }
    let limit = max_bytes.min(MAX_TRANSFER_BYTES);
    if bytes > limit {
        return Err(TransferJobError::Oversize { limit });
    }
    Ok(bytes)
}

/// Validates a remote path string (non-empty, bounded length, no NUL/control/bidi chars).
pub fn validate_remote_path(path: &str) -> Result<&str, TransferJobError> {
    if path.is_empty()
        || path.len() > MAX_REMOTE_PATH_BYTES
        || has_unsafe_control_chars(path)
        || path.trim() != path
    {
        return Err(TransferJobError::InvalidRequest("Invalid remote path"));
    }
    Ok(path)
}

/// Mirrors sensitive path filtering in `live-host-files.ts` and `desktop/files.rs`.
pub fn is_sensitive_transfer_path(raw: &str) -> bool {
    let normalized = raw.replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return false;
    }
    for (idx, seg) in segments.iter().enumerate() {
        let lower = seg.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            ".ssh" | ".gnupg" | ".aws" | ".azure" | ".kube" | ".git"
        ) {
            return true;
        }
        if lower == ".config"
            && segments
                .get(idx + 1)
                .is_some_and(|next| next.eq_ignore_ascii_case("gcloud"))
        {
            return true;
        }
    }

    let last_lower = segments[segments.len() - 1].to_ascii_lowercase();
    if last_lower == ".env"
        || last_lower.starts_with(".env.")
        || matches!(
            last_lower.as_str(),
            ".npmrc"
                | ".netrc"
                | ".pypirc"
                | ".git-credentials"
                | "id_rsa"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
                | "credentials.json"
        )
    {
        return true;
    }
    for ext in [".pem", ".key", ".p12", ".pfx"] {
        if last_lower.len() > ext.len() && last_lower.ends_with(ext) {
            return true;
        }
    }
    false
}

/// Projects a [`HostTransferView`] into the scoped `hostFiles` wire reply expected by GPUI.
pub fn project_host_files_transfer_reply(
    scope: &TransferScope,
    view: &HostTransferView,
) -> Result<Value, TransferJobError> {
    scope.validate()?;
    let page = scope
        .page
        .ok_or(TransferJobError::InvalidRequest("hostFiles page required"))?;
    let mut obj = serde_json::to_value(view)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .ok_or(TransferJobError::RequestFailed(
            "Failed to serialize transfer view",
        ))?;
    obj.insert("hostId".to_string(), json!(scope.host_id));
    obj.insert("generation".to_string(), json!(scope.generation));
    obj.insert("page".to_string(), json!(page));
    Ok(Value::Object(obj))
}

/// Projects a `hostFiles` `released` wire reply expected by GPUI.
pub fn project_host_files_released_reply(scope: &TransferScope) -> Result<Value, TransferJobError> {
    scope.validate()?;
    let page = scope
        .page
        .ok_or(TransferJobError::InvalidRequest("hostFiles page required"))?;
    Ok(json!({
        "hostId": scope.host_id,
        "generation": scope.generation,
        "page": page,
        "kind": "released",
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AbortIntent {
    Cancelled,
    TimedOut,
    Disconnected,
}

#[derive(Debug, Clone)]
struct PendingStagedUpload {
    descriptor: RemoteUploadDescriptor,
    declared_size: u64,
    options: TransferOptions,
}

/// Private single-use `kettu-gpui-transfer-XXXXXX` directory with identity-checked cleanup.
struct StagingDir {
    root: AuthorizedRoot,
    removed: bool,
}

impl StagingDir {
    fn create(base_override: Option<&Path>) -> Result<Self, TransferJobError> {
        let base_path = match base_override {
            Some(dir) => AuthorizedRoot::open(dir)
                .map_err(TransferJobError::Stream)?
                .canonical_path()
                .to_path_buf(),
            None => {
                let canonical = fs::canonicalize(std::env::temp_dir()).map_err(|_| {
                    TransferJobError::RequestFailed("System temporary directory is unavailable")
                })?;
                AuthorizedRoot::open(&canonical)
                    .map_err(TransferJobError::Stream)?
                    .canonical_path()
                    .to_path_buf()
            }
        };

        let temp = tempfile::Builder::new()
            .prefix(STAGING_PREFIX)
            .rand_bytes(STAGING_RANDOM_CHARS)
            .tempdir_in(&base_path)
            .map_err(|_| {
                TransferJobError::RequestFailed("Failed to create transfer staging directory")
            })?;
        let dir_path = temp.keep();

        let root = match AuthorizedRoot::open(&dir_path) {
            Ok(root) => root,
            Err(err) => {
                let _ = remove_staging_path_safe(&dir_path);
                return Err(TransferJobError::Stream(err));
            }
        };

        // Ensure the generated name matches GPUI local.rs staging directory constraints.
        let valid_name = root
            .canonical_path()
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix(STAGING_PREFIX))
            .is_some_and(|suffix| {
                suffix.len() == STAGING_RANDOM_CHARS
                    && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
            });
        if !valid_name {
            let _ = remove_staging_path_safe(root.canonical_path());
            return Err(TransferJobError::RequestFailed(
                "Generated staging directory name did not satisfy prefix contract",
            ));
        }

        Ok(Self {
            root,
            removed: false,
        })
    }

    fn root(&self) -> &AuthorizedRoot {
        &self.root
    }

    fn display_path(&self) -> String {
        self.root.display_path().to_owned()
    }

    fn verify_unchanged(&self) -> Result<(), TransferJobError> {
        self.root
            .verify_unchanged()
            .map_err(TransferJobError::Stream)
    }

    fn remove(&mut self) {
        if self.removed {
            return;
        }
        self.removed = true;
        let path = self.root.canonical_path();
        if self.root.verify_unchanged().is_err() {
            // If already removed, nothing left to do; if swapped for a symlink, refuse to traverse.
            return;
        }
        let _ = remove_staging_path_safe(path);
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        self.remove();
    }
}

struct JobState {
    phase: HostTransferPhase,
    bytes: u64,
    total: Option<u64>,
    resume_offset: u64,
    max_bytes: u64,
    idle_timeout: Duration,
    idle_deadline: Instant,
    staging: Option<StagingDir>,
    pending_upload: Option<PendingStagedUpload>,
    caller_cancel_guard: Option<CancelListenerGuard>,
    outcome: Option<TransferJobOutcome>,
    error_code: Option<&'static str>,
    abort_intent: Option<AbortIntent>,
    worker_started: bool,
}

impl JobState {
    fn snapshot(&self, entry: &JobEntry) -> TransferJobSnapshot {
        let directory = if entry.staged
            && matches!(
                self.phase,
                HostTransferPhase::Stage | HostTransferPhase::Save
            ) {
            self.staging.as_ref().map(StagingDir::display_path)
        } else {
            None
        };
        TransferJobSnapshot {
            ticket: entry.ticket.clone(),
            scope: entry.scope.clone(),
            kind: entry.kind,
            staged: entry.staged,
            phase: self.phase,
            bytes: self.bytes,
            total: self.total,
            resume_offset: self.resume_offset,
            directory,
            error_code: self.error_code,
            has_outcome: self.outcome.is_some(),
        }
    }

    fn is_active(&self) -> bool {
        matches!(
            self.phase,
            HostTransferPhase::Stage | HostTransferPhase::Running | HostTransferPhase::Save
        )
    }

    fn touch(&mut self, now: Instant) {
        self.idle_deadline = now + self.idle_timeout;
    }
}

struct JobEntry {
    ticket: String,
    scope: TransferScope,
    kind: TransferJobKind,
    staged: bool,
    cancel: CancelToken,
    state: Mutex<JobState>,
    worker_thread_id: Mutex<Option<thread::ThreadId>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    done_signal: (Mutex<bool>, Condvar),
}

impl JobEntry {
    fn snapshot(&self) -> TransferJobSnapshot {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.snapshot(self)
    }

    fn active_idle_deadline(&self) -> Option<Instant> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.is_active().then_some(state.idle_deadline)
    }

    fn is_active(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.is_active()
    }

    fn record_worker_thread(&self) {
        let mut id = self
            .worker_thread_id
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *id = Some(thread::current().id());
    }

    fn is_current_worker_thread(&self) -> bool {
        let id = self
            .worker_thread_id
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *id == Some(thread::current().id())
    }

    fn mark_worker_finished(&self) {
        let (lock, cv) = &self.done_signal;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        cv.notify_all();
    }

    /// Joins or waits for the worker thread (if started) without self-joining on callbacks.
    fn wait_for_worker(&self) {
        if self.is_current_worker_thread() {
            return;
        }
        let started = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.worker_started
        };
        if !started {
            return;
        }
        let handle = {
            let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(h) if h.thread().id() == thread::current().id() => return,
                Some(_) => guard.take(),
                None => None,
            }
        };
        if let Some(handle) = handle {
            let _ = handle.join();
            return;
        }
        let (lock, cv) = &self.done_signal;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            done = cv.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }
}

struct ActiveProbe {
    host_id: String,
    generation: u64,
    cancel: CancelToken,
}

struct ControllerState {
    closed: bool,
    jobs: HashMap<String, Arc<JobEntry>>,
    order: VecDeque<String>,
    probes: HashMap<u64, ActiveProbe>,
}

struct ControllerInner {
    state: Mutex<ControllerState>,
    reaper_cv: Condvar,
    next_probe_id: AtomicU64,
    max_retained_finished: usize,
    on_event: Option<TransferEventCallback>,
}

impl ControllerInner {
    fn notify_reaper(&self) {
        let _guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.reaper_cv.notify_one();
    }

    fn notify_reaper_and_prune(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_finished_locked(&mut guard, self.max_retained_finished);
        self.reaper_cv.notify_one();
    }

    fn emit(&self, kind: TransferJobEventKind, snapshot: TransferJobSnapshot) {
        if let Some(ref cb) = self.on_event {
            cb(TransferJobEvent { kind, snapshot });
        }
    }
}

struct ProbeGuard {
    inner: Arc<ControllerInner>,
    probe_id: u64,
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.probes.remove(&self.probe_id);
    }
}

struct WorkerDoneGuard {
    job: Arc<JobEntry>,
    inner: Arc<ControllerInner>,
}

impl Drop for WorkerDoneGuard {
    fn drop(&mut self) {
        // Guarantee staging cleanup on unexpected unwind before waking join/waiters.
        let leftover = {
            let mut state = self.job.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.phase == HostTransferPhase::Running {
                state.phase = HostTransferPhase::Failed;
                state.error_code = Some("request_failed");
                state.staging.take()
            } else {
                None
            }
        };
        if let Some(mut dir) = leftover {
            dir.remove();
        }
        self.job.mark_worker_finished();
        self.inner.notify_reaper();
    }
}

/// Generation-fenced broker controller for remote file probes and streaming transfer jobs.
///
/// Owns transfer lifecycles, staging directories, idle timeout reaping, capacity bounds,
/// disconnect/generation invalidation, and clean shutdown over a pinned [`RemoteTunnelsHub`].
pub struct TransferJobController {
    hub: Arc<dyn RemoteTunnelsHub>,
    config: TransferControllerConfig,
    inner: Arc<ControllerInner>,
    reaper_started: AtomicBool,
    reaper: Mutex<Option<JoinHandle<()>>>,
}

impl TransferJobController {
    pub fn new(hub: Arc<dyn RemoteTunnelsHub>, config: TransferControllerConfig) -> Self {
        let config = config.normalized();
        let on_event = config.on_event.clone();
        let inner = Arc::new(ControllerInner {
            state: Mutex::new(ControllerState {
                closed: false,
                jobs: HashMap::new(),
                order: VecDeque::new(),
                probes: HashMap::new(),
            }),
            reaper_cv: Condvar::new(),
            next_probe_id: AtomicU64::new(1),
            max_retained_finished: config.max_retained_finished,
            on_event,
        });
        Self {
            hub,
            config,
            inner,
            reaper_started: AtomicBool::new(false),
            reaper: Mutex::new(None),
        }
    }

    pub fn config(&self) -> &TransferControllerConfig {
        &self.config
    }

    /// Probes whether an authenticated remote path is a regular file or directory using a
    /// zero-byte `pull-file` stream, cancelled automatically on host disconnect or close.
    pub fn probe_file(
        &self,
        scope: &TransferScope,
        descriptor: &RemoteFileDescriptor,
        options: Option<TransferOptions>,
    ) -> Result<RemoteTargetKind, TransferJobError> {
        self.validate_live_scope(scope)?;
        validate_remote_path(&descriptor.path)?;
        if let Some(ref project_path) = descriptor.project_path {
            validate_remote_path(project_path)?;
        }

        let probe_cancel = CancelToken::new();
        let (effective_opts, _caller_guard) =
            self.build_transfer_options(options, &probe_cancel)?;

        let probe_id = self.inner.next_probe_id.fetch_add(1, Ordering::Relaxed);
        {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return Err(TransferJobError::SessionClosed);
            }
            guard.probes.insert(
                probe_id,
                ActiveProbe {
                    host_id: scope.host_id.clone(),
                    generation: scope.generation,
                    cancel: probe_cancel.clone(),
                },
            );
        }
        let _probe_guard = ProbeGuard {
            inner: Arc::clone(&self.inner),
            probe_id,
        };

        probe_remote_file(
            &*self.hub,
            &scope.host_id,
            scope.generation,
            descriptor,
            &effective_opts,
        )
        .map_err(TransferJobError::Bridge)
    }

    /// Prepares a two-phase staged upload (`Stage` phase) with a private staging directory.
    ///
    /// Matches `HostTransfer.prepare` in `native/desktop/preview/live-host-transfer.ts`.
    pub fn prepare_staged_upload(
        &self,
        scope: &TransferScope,
        request: StagedUploadRequest,
    ) -> Result<HostTransferView, TransferJobError> {
        self.validate_live_scope(scope)?;
        let safe_name = validate_checked_filename(&request.filename, request.block_sensitive)?;
        if let Some(ref target_dir) = request.target_dir {
            validate_remote_path(target_dir)?;
            if request.block_sensitive && is_sensitive_transfer_path(target_dir) {
                return Err(TransferJobError::OperationRestricted(
                    "Refusing upload to sensitive remote directory",
                ));
            }
        }
        if let Some(ref project_path) = request.project_path {
            validate_remote_path(project_path)?;
        }

        let job_cancel = CancelToken::new();
        let (effective_opts, caller_guard) =
            self.build_transfer_options(request.options, &job_cancel)?;
        let declared_size = validate_transfer_size(request.size_bytes, effective_opts.max_bytes)?;

        self.sweep_expired();
        self.check_capacity(&scope.host_id)?;

        let ticket = generate_uuid_v4()
            .map_err(|_| TransferJobError::RequestFailed("Failed to allocate transfer ticket"))?;
        let staging = StagingDir::create(self.config.staging_base_dir.as_deref())?;
        let idle_timeout = effective_opts
            .idle_timeout
            .unwrap_or(self.config.idle_timeout);
        let now = Instant::now();

        let descriptor = RemoteUploadDescriptor {
            filename: safe_name,
            transfer_id: Some(ticket.clone()),
            target_dir: request.target_dir,
            project_path: request.project_path,
            overwrite: request.overwrite,
            expected_sha256: None,
        };

        let job = Arc::new(JobEntry {
            ticket: ticket.clone(),
            scope: scope.clone(),
            kind: TransferJobKind::Upload,
            staged: true,
            cancel: job_cancel,
            state: Mutex::new(JobState {
                phase: HostTransferPhase::Stage,
                bytes: 0,
                total: Some(declared_size),
                resume_offset: 0,
                max_bytes: effective_opts.max_bytes,
                idle_timeout,
                idle_deadline: now + idle_timeout,
                staging: Some(staging),
                pending_upload: Some(PendingStagedUpload {
                    descriptor,
                    declared_size,
                    options: effective_opts,
                }),
                caller_cancel_guard: caller_guard,
                outcome: None,
                error_code: None,
                abort_intent: None,
                worker_started: false,
            }),
            worker_thread_id: Mutex::new(None),
            worker: Mutex::new(None),
            done_signal: (Mutex::new(false), Condvar::new()),
        });

        let snapshot = self.register_job(Arc::clone(&job))?;
        self.inner
            .emit(TransferJobEventKind::Prepared, snapshot.clone());
        Ok(snapshot.view())
    }

    /// Starts a previously prepared staged upload after GPUI has written `"payload"` into
    /// the staging directory.
    ///
    /// Matches `HostTransfer.start(true)` in `native/desktop/preview/live-host-transfer.ts`.
    pub fn start_staged_upload(
        &self,
        scope: &TransferScope,
        ticket: &str,
    ) -> Result<HostTransferView, TransferJobError> {
        self.validate_live_scope(scope)?;
        self.sweep_expired();

        let job = self.lookup_scoped_job(scope, ticket)?;
        let pending = {
            let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
            if !job.staged || job.kind != TransferJobKind::Upload {
                return Err(TransferJobError::Conflict(
                    "Transfer ticket is not a staged upload",
                ));
            }
            if state.phase != HostTransferPhase::Stage || state.worker_started {
                return Err(TransferJobError::Conflict(
                    "Staged upload is already started or not in stage phase",
                ));
            }
            let Some(pending) = state.pending_upload.take() else {
                return Err(TransferJobError::Conflict(
                    "Staged upload metadata already consumed",
                ));
            };
            state.phase = HostTransferPhase::Running;
            state.worker_started = true;
            state.touch(Instant::now());
            pending
        };

        let snapshot = job.snapshot();
        self.inner.notify_reaper();
        self.inner
            .emit(TransferJobEventKind::Started, snapshot.clone());

        self.spawn_staged_upload_worker(Arc::clone(&job), pending)?;
        Ok(snapshot.view())
    }

    /// Starts a staged remote file or archive download (`Running` -> `Save` -> `release`).
    ///
    /// Matches `HostTransfer.prepare` + `start(false)` in `live-host-transfer.ts`.
    pub fn start_staged_download(
        &self,
        scope: &TransferScope,
        request: StagedDownloadRequest,
    ) -> Result<HostTransferView, TransferJobError> {
        self.validate_live_scope(scope)?;
        let job_cancel = CancelToken::new();
        let (effective_opts, caller_guard) =
            self.build_transfer_options(request.options, &job_cancel)?;

        let (kind, initial_total, work) = match request.target {
            StagedDownloadTarget::File {
                path,
                project_path,
                expected_size,
            } => {
                validate_remote_path(&path)?;
                if request.block_sensitive && is_sensitive_transfer_path(&path) {
                    return Err(TransferJobError::OperationRestricted(
                        "Refusing download of sensitive remote file",
                    ));
                }
                if let Some(ref proj) = project_path {
                    validate_remote_path(proj)?;
                }
                let checked_size = validate_transfer_size(expected_size, effective_opts.max_bytes)?;
                let mut desc = RemoteFileDescriptor::new(path);
                desc.project_path = project_path;
                desc.expected_size = Some(checked_size);
                (
                    TransferJobKind::DownloadFile,
                    Some(checked_size),
                    StagedDownloadWork::File(desc),
                )
            }
            StagedDownloadTarget::Archive {
                paths,
                project_path,
                archive_name,
            } => {
                if paths.is_empty() || paths.len() > MAX_ARCHIVE_PATHS {
                    return Err(TransferJobError::InvalidRequest(
                        "Archive paths must be a non-empty bounded list",
                    ));
                }
                for p in &paths {
                    validate_remote_path(p)?;
                    if request.block_sensitive && is_sensitive_transfer_path(p) {
                        return Err(TransferJobError::OperationRestricted(
                            "Refusing archive of sensitive remote path",
                        ));
                    }
                }
                if let Some(ref proj) = project_path {
                    validate_remote_path(proj)?;
                }
                let checked_name = match archive_name {
                    Some(name) => Some(validate_checked_filename(&name, request.block_sensitive)?),
                    None => None,
                };
                let mut desc = RemoteArchiveDescriptor::zip(paths);
                desc.project_path = project_path;
                desc.archive_name = checked_name;
                (
                    TransferJobKind::DownloadArchive,
                    None,
                    StagedDownloadWork::Archive(desc),
                )
            }
        };

        self.sweep_expired();
        self.check_capacity(&scope.host_id)?;

        let ticket = generate_uuid_v4()
            .map_err(|_| TransferJobError::RequestFailed("Failed to allocate transfer ticket"))?;
        let staging = StagingDir::create(self.config.staging_base_dir.as_deref())?;
        let idle_timeout = effective_opts
            .idle_timeout
            .unwrap_or(self.config.idle_timeout);
        let now = Instant::now();

        let job = Arc::new(JobEntry {
            ticket,
            scope: scope.clone(),
            kind,
            staged: true,
            cancel: job_cancel,
            state: Mutex::new(JobState {
                phase: HostTransferPhase::Running,
                bytes: 0,
                total: initial_total,
                resume_offset: 0,
                max_bytes: effective_opts.max_bytes,
                idle_timeout,
                idle_deadline: now + idle_timeout,
                staging: Some(staging),
                pending_upload: None,
                caller_cancel_guard: None,
                outcome: None,
                error_code: None,
                abort_intent: None,
                worker_started: true,
            }),
            worker_thread_id: Mutex::new(None),
            worker: Mutex::new(None),
            done_signal: (Mutex::new(false), Condvar::new()),
        });

        let snapshot = self.register_job(Arc::clone(&job))?;
        self.inner
            .emit(TransferJobEventKind::Started, snapshot.clone());
        self.spawn_staged_download_worker(Arc::clone(&job), work, effective_opts, caller_guard)?;
        Ok(snapshot.view())
    }

    /// Streams a caller-authorized upload (`Reader`, `ProjectFile`, or bounded `Bytes`)
    /// directly over `core:file-transfer` (`op: "push-file"`).
    pub fn start_upload(
        &self,
        scope: &TransferScope,
        request: DirectUploadRequest,
    ) -> Result<TransferJobSnapshot, TransferJobError> {
        self.validate_live_scope(scope)?;
        let safe_name =
            validate_checked_filename(&request.descriptor.filename, request.block_sensitive)?;
        if let Some(ref tid) = request.descriptor.transfer_id
            && !is_valid_transfer_id(tid)
        {
            return Err(TransferJobError::InvalidRequest(
                "Invalid upload transferId",
            ));
        }
        if let Some(ref target_dir) = request.descriptor.target_dir {
            validate_remote_path(target_dir)?;
            if request.block_sensitive && is_sensitive_transfer_path(target_dir) {
                return Err(TransferJobError::OperationRestricted(
                    "Refusing upload to sensitive remote directory",
                ));
            }
        }
        if let Some(ref project_path) = request.descriptor.project_path {
            validate_remote_path(project_path)?;
        }
        let expected_sha256 = match request.descriptor.expected_sha256.as_deref() {
            Some(raw) => Some(
                normalize_sha256_hex(raw)
                    .map_err(|_| TransferJobError::InvalidRequest("Invalid expected SHA-256"))?,
            ),
            None => None,
        };

        let job_cancel = CancelToken::new();
        let (effective_opts, caller_guard) =
            self.build_transfer_options(request.options, &job_cancel)?;

        self.sweep_expired();
        self.check_capacity(&scope.host_id)?;

        let prepared = self.prepare_upload_source(
            request.source,
            effective_opts.max_bytes,
            effective_opts.idle_timeout,
            expected_sha256.as_deref(),
        )?;
        let total_bytes = prepared.reader.length();
        let ticket = match request.descriptor.transfer_id.clone() {
            Some(tid) => tid,
            None => generate_uuid_v4().map_err(|_| {
                TransferJobError::RequestFailed("Failed to allocate transfer ticket")
            })?,
        };
        let descriptor = RemoteUploadDescriptor {
            filename: safe_name,
            transfer_id: Some(ticket.clone()),
            target_dir: request.descriptor.target_dir,
            project_path: request.descriptor.project_path,
            overwrite: request.descriptor.overwrite,
            expected_sha256: expected_sha256.or(prepared.precomputed_sha256),
        };

        let idle_timeout = effective_opts
            .idle_timeout
            .unwrap_or(self.config.idle_timeout);
        let now = Instant::now();

        let job = Arc::new(JobEntry {
            ticket,
            scope: scope.clone(),
            kind: TransferJobKind::Upload,
            staged: false,
            cancel: job_cancel,
            state: Mutex::new(JobState {
                phase: HostTransferPhase::Running,
                bytes: 0,
                total: Some(total_bytes),
                resume_offset: 0,
                max_bytes: effective_opts.max_bytes,
                idle_timeout,
                idle_deadline: now + idle_timeout,
                staging: prepared.ephemeral_staging,
                pending_upload: None,
                caller_cancel_guard: None,
                outcome: None,
                error_code: None,
                abort_intent: None,
                worker_started: true,
            }),
            worker_thread_id: Mutex::new(None),
            worker: Mutex::new(None),
            done_signal: (Mutex::new(false), Condvar::new()),
        });

        let snapshot = self.register_job(Arc::clone(&job))?;
        self.inner
            .emit(TransferJobEventKind::Started, snapshot.clone());
        self.spawn_direct_upload_worker(
            Arc::clone(&job),
            DirectUploadWork::File(descriptor),
            prepared.reader,
            effective_opts,
            caller_guard,
        )?;
        Ok(snapshot)
    }

    /// Streams a caller-authorized upload (`Reader`, `ProjectFile`, or bounded `Bytes`)
    /// directly to a remote host's `core:inbox` with resume support.
    pub fn start_inbox_upload(
        &self,
        scope: &TransferScope,
        request: InboxUploadRequest,
    ) -> Result<TransferJobSnapshot, TransferJobError> {
        self.validate_live_scope(scope)?;
        if !is_valid_transfer_id(&request.descriptor.transfer_id) {
            return Err(TransferJobError::InvalidRequest("Invalid inbox transferId"));
        }
        let safe_name =
            validate_checked_filename(&request.descriptor.filename, request.block_sensitive)?;
        let expected_sha256 = match request.descriptor.expected_sha256.as_deref() {
            Some(raw) => Some(
                normalize_sha256_hex(raw)
                    .map_err(|_| TransferJobError::InvalidRequest("Invalid expected SHA-256"))?,
            ),
            None => None,
        };

        let job_cancel = CancelToken::new();
        let (effective_opts, caller_guard) =
            self.build_transfer_options(request.options, &job_cancel)?;

        self.sweep_expired();
        self.check_capacity(&scope.host_id)?;

        let prepared = self.prepare_upload_source(
            request.source,
            effective_opts.max_bytes,
            effective_opts.idle_timeout,
            expected_sha256.as_deref(),
        )?;
        let total_bytes = prepared.reader.length();
        let ticket = generate_uuid_v4()
            .map_err(|_| TransferJobError::RequestFailed("Failed to allocate transfer ticket"))?;
        let descriptor = InboxUploadDescriptor {
            transfer_id: request.descriptor.transfer_id,
            filename: safe_name,
            mime_type: request.descriptor.mime_type,
            expected_sha256: expected_sha256.or(prepared.precomputed_sha256),
        };

        let idle_timeout = effective_opts
            .idle_timeout
            .unwrap_or(self.config.idle_timeout);
        let now = Instant::now();

        let job = Arc::new(JobEntry {
            ticket,
            scope: scope.clone(),
            kind: TransferJobKind::InboxUpload,
            staged: false,
            cancel: job_cancel,
            state: Mutex::new(JobState {
                phase: HostTransferPhase::Running,
                bytes: 0,
                total: Some(total_bytes),
                resume_offset: 0,
                max_bytes: effective_opts.max_bytes,
                idle_timeout,
                idle_deadline: now + idle_timeout,
                staging: prepared.ephemeral_staging,
                pending_upload: None,
                caller_cancel_guard: None,
                outcome: None,
                error_code: None,
                abort_intent: None,
                worker_started: true,
            }),
            worker_thread_id: Mutex::new(None),
            worker: Mutex::new(None),
            done_signal: (Mutex::new(false), Condvar::new()),
        });

        let snapshot = self.register_job(Arc::clone(&job))?;
        self.inner
            .emit(TransferJobEventKind::Started, snapshot.clone());
        self.spawn_direct_upload_worker(
            Arc::clone(&job),
            DirectUploadWork::Inbox(descriptor),
            prepared.reader,
            effective_opts,
            caller_guard,
        )?;
        Ok(snapshot)
    }

    /// Streams a remote file into a caller-authorized [`DownloadSink`] (`Writer`,
    /// `ProjectFile`, or bounded `Memory`).
    pub fn start_download(
        &self,
        scope: &TransferScope,
        request: DirectDownloadRequest,
    ) -> Result<TransferJobSnapshot, TransferJobError> {
        self.validate_live_scope(scope)?;
        validate_remote_path(&request.descriptor.path)?;
        if request.block_sensitive && is_sensitive_transfer_path(&request.descriptor.path) {
            return Err(TransferJobError::OperationRestricted(
                "Refusing download of sensitive remote file",
            ));
        }
        if let Some(ref project_path) = request.descriptor.project_path {
            validate_remote_path(project_path)?;
        }

        let job_cancel = CancelToken::new();
        let (mut effective_opts, caller_guard) =
            self.build_transfer_options(request.options, &job_cancel)?;

        if let Some(off) = request.descriptor.offset
            && off > MAX_SAFE_JS_INT
        {
            return Err(TransferJobError::InvalidRequest(
                "offset exceeds safe integer range",
            ));
        }
        if let Some(len) = request.descriptor.length {
            validate_transfer_size(len, effective_opts.max_bytes)?;
        }
        if let Some(expected) = request.descriptor.expected_size {
            validate_transfer_size(expected, effective_opts.max_bytes)?;
            if request.descriptor.length.is_some_and(|len| len != expected) {
                return Err(TransferJobError::Conflict(
                    "Descriptor length conflicts with expected_size",
                ));
            }
        }

        self.sweep_expired();
        self.check_capacity(&scope.host_id)?;

        let prepared = self.prepare_download_sink(
            request.sink,
            request.descriptor.expected_size,
            effective_opts.max_bytes,
            effective_opts.idle_timeout,
        )?;
        effective_opts.max_bytes = effective_opts.max_bytes.min(prepared.effective_max_bytes);
        if let Some(expected) = request.descriptor.expected_size
            && expected > effective_opts.max_bytes
        {
            return Err(TransferJobError::Oversize {
                limit: effective_opts.max_bytes,
            });
        }

        let ticket = generate_uuid_v4()
            .map_err(|_| TransferJobError::RequestFailed("Failed to allocate transfer ticket"))?;
        let idle_timeout = effective_opts
            .idle_timeout
            .unwrap_or(self.config.idle_timeout);
        let now = Instant::now();

        let job = Arc::new(JobEntry {
            ticket,
            scope: scope.clone(),
            kind: TransferJobKind::DownloadFile,
            staged: false,
            cancel: job_cancel,
            state: Mutex::new(JobState {
                phase: HostTransferPhase::Running,
                bytes: 0,
                total: request.descriptor.expected_size,
                resume_offset: 0,
                max_bytes: effective_opts.max_bytes,
                idle_timeout,
                idle_deadline: now + idle_timeout,
                staging: prepared.ephemeral_staging,
                pending_upload: None,
                caller_cancel_guard: None,
                outcome: None,
                error_code: None,
                abort_intent: None,
                worker_started: true,
            }),
            worker_thread_id: Mutex::new(None),
            worker: Mutex::new(None),
            done_signal: (Mutex::new(false), Condvar::new()),
        });

        let snapshot = self.register_job(Arc::clone(&job))?;
        self.inner
            .emit(TransferJobEventKind::Started, snapshot.clone());
        self.spawn_direct_download_worker(
            Arc::clone(&job),
            DirectDownloadWork::File(request.descriptor),
            prepared.writer,
            prepared.publish,
            prepared.memory_limit,
            effective_opts,
            caller_guard,
        )?;
        Ok(snapshot)
    }

    /// Streams a remote ZIP archive into a caller-authorized [`DownloadSink`].
    pub fn start_archive_download(
        &self,
        scope: &TransferScope,
        request: DirectArchiveRequest,
    ) -> Result<TransferJobSnapshot, TransferJobError> {
        self.validate_live_scope(scope)?;
        if let Some(ref fmt_name) = request.descriptor.format
            && fmt_name != "zip"
        {
            return Err(TransferJobError::Unsupported("Unsupported archive format"));
        }
        if request.descriptor.paths.is_empty() || request.descriptor.paths.len() > MAX_ARCHIVE_PATHS
        {
            return Err(TransferJobError::InvalidRequest(
                "Archive paths must be a non-empty bounded list",
            ));
        }
        for p in &request.descriptor.paths {
            validate_remote_path(p)?;
            if request.block_sensitive && is_sensitive_transfer_path(p) {
                return Err(TransferJobError::OperationRestricted(
                    "Refusing archive of sensitive remote path",
                ));
            }
        }
        if let Some(ref project_path) = request.descriptor.project_path {
            validate_remote_path(project_path)?;
        }
        let checked_name = match request.descriptor.archive_name.as_deref() {
            Some(name) => Some(validate_checked_filename(name, request.block_sensitive)?),
            None => None,
        };

        let job_cancel = CancelToken::new();
        let (mut effective_opts, caller_guard) =
            self.build_transfer_options(request.options, &job_cancel)?;

        self.sweep_expired();
        self.check_capacity(&scope.host_id)?;

        let prepared = self.prepare_download_sink(
            request.sink,
            None,
            effective_opts.max_bytes,
            effective_opts.idle_timeout,
        )?;
        effective_opts.max_bytes = effective_opts.max_bytes.min(prepared.effective_max_bytes);

        let descriptor = RemoteArchiveDescriptor {
            paths: request.descriptor.paths,
            format: Some("zip".to_string()),
            project_path: request.descriptor.project_path,
            archive_name: checked_name,
        };

        let ticket = generate_uuid_v4()
            .map_err(|_| TransferJobError::RequestFailed("Failed to allocate transfer ticket"))?;
        let idle_timeout = effective_opts
            .idle_timeout
            .unwrap_or(self.config.idle_timeout);
        let now = Instant::now();

        let job = Arc::new(JobEntry {
            ticket,
            scope: scope.clone(),
            kind: TransferJobKind::DownloadArchive,
            staged: false,
            cancel: job_cancel,
            state: Mutex::new(JobState {
                phase: HostTransferPhase::Running,
                bytes: 0,
                total: None,
                resume_offset: 0,
                max_bytes: effective_opts.max_bytes,
                idle_timeout,
                idle_deadline: now + idle_timeout,
                staging: prepared.ephemeral_staging,
                pending_upload: None,
                caller_cancel_guard: None,
                outcome: None,
                error_code: None,
                abort_intent: None,
                worker_started: true,
            }),
            worker_thread_id: Mutex::new(None),
            worker: Mutex::new(None),
            done_signal: (Mutex::new(false), Condvar::new()),
        });

        let snapshot = self.register_job(Arc::clone(&job))?;
        self.inner
            .emit(TransferJobEventKind::Started, snapshot.clone());
        self.spawn_direct_download_worker(
            Arc::clone(&job),
            DirectDownloadWork::Archive(descriptor),
            prepared.writer,
            prepared.publish,
            prepared.memory_limit,
            effective_opts,
            caller_guard,
        )?;
        Ok(snapshot)
    }

    /// Returns the wire-compatible [`HostTransferView`] for a scoped ticket, enforcing
    /// active host generation and expiring idle transfers.
    pub fn status(
        &self,
        scope: &TransferScope,
        ticket: &str,
    ) -> Result<HostTransferView, TransferJobError> {
        scope.validate()?;
        self.sweep_expired();
        if self.hub.settings_generation(&scope.host_id) != Some(scope.generation) {
            let _ = self.invalidate_stale_generations();
            return Err(TransferJobError::SessionClosed);
        }
        let job = self.lookup_scoped_job(scope, ticket)?;
        Ok(job.snapshot().view())
    }

    /// Returns a broker snapshot of a tracked job by ticket, or `None` if released/evicted.
    pub fn job_snapshot(&self, ticket: &str) -> Option<TransferJobSnapshot> {
        self.sweep_expired();
        let job = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.jobs.get(ticket).cloned()
        }?;
        Some(job.snapshot())
    }

    /// Lists tracked jobs newest-first (optionally filtered by `host_id`).
    pub fn list_jobs(&self, host_id: Option<&str>) -> Vec<TransferJobSnapshot> {
        self.sweep_expired();
        let jobs: Vec<Arc<JobEntry>> = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .order
                .iter()
                .filter_map(|id| guard.jobs.get(id))
                .filter(|job| host_id.is_none_or(|hid| job.scope.host_id == hid))
                .cloned()
                .collect()
        };
        jobs.iter().map(|job| job.snapshot()).collect()
    }

    /// Blocks until the job's worker completes (or `timeout` elapses) and returns its snapshot.
    pub fn wait_job(
        &self,
        ticket: &str,
        timeout: Option<Duration>,
    ) -> Result<TransferJobSnapshot, TransferJobError> {
        let job = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .jobs
                .get(ticket)
                .cloned()
                .ok_or(TransferJobError::NotFound("Unknown transfer ticket"))?
        };
        let started = {
            let state = job.state.lock().unwrap_or_else(|e| e.into_inner());
            state.worker_started
        };
        if !started {
            return Ok(job.snapshot());
        }
        let (lock, cv) = &job.done_signal;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        match timeout {
            None => {
                while !*done {
                    done = cv.wait(done).unwrap_or_else(|e| e.into_inner());
                }
            }
            Some(limit) => {
                let deadline = Instant::now() + limit;
                while !*done {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(TransferJobError::TimedOut);
                    }
                    let (next, _) = cv
                        .wait_timeout(done, remaining)
                        .unwrap_or_else(|e| e.into_inner());
                    done = next;
                }
            }
        }
        drop(done);
        Ok(job.snapshot())
    }

    /// Extracts the completion artifact (including [`MemoryDownloadOutput`]) once finished.
    pub fn take_outcome(
        &self,
        ticket: &str,
    ) -> Result<Option<TransferJobOutcome>, TransferJobError> {
        let job = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .jobs
                .get(ticket)
                .cloned()
                .ok_or(TransferJobError::NotFound("Unknown transfer ticket"))?
        };
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        Ok(state.outcome.take())
    }

    /// Cooperatively cancels an active job (`Stage`, `Running`, or `Save`), joins its worker,
    /// and cleans up any staging directory. Returns `Ok(false)` if already terminal.
    pub fn cancel(&self, ticket: &str) -> Result<bool, TransferJobError> {
        let job = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .jobs
                .get(ticket)
                .cloned()
                .ok_or(TransferJobError::NotFound("Unknown transfer ticket"))?
        };
        let cancelled = abort_job(&job, AbortIntent::Cancelled, &self.inner);
        self.prune_finished();
        Ok(cancelled)
    }

    /// Releases a scoped transfer ticket, cancelling if active, joining its worker, removing
    /// its staging directory, and removing it from controller tracking.
    ///
    /// Matches `HostFiles` `op: "release"` and `HostTransfer.dispose()`.
    pub fn release(&self, scope: &TransferScope, ticket: &str) -> Result<(), TransferJobError> {
        scope.validate()?;
        let job = {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(existing) = guard.jobs.get(ticket) else {
                return Err(TransferJobError::Conflict("Unknown transfer ticket"));
            };
            if !existing.scope.matches_job(scope) {
                return Err(TransferJobError::Conflict("Transfer scope mismatch"));
            }
            let removed = guard.jobs.remove(ticket).expect("checked present");
            guard.order.retain(|id| id != ticket);
            removed
        };

        dispose_job_entry(&job);
        self.inner.notify_reaper();
        self.inner
            .emit(TransferJobEventKind::Released, job.snapshot());
        Ok(())
    }

    /// Unconditionally disposes a job by ticket without requiring scope match (for broker cleanup).
    pub fn dispose_ticket(&self, ticket: &str) -> bool {
        let job = {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(removed) = guard.jobs.remove(ticket) else {
                return false;
            };
            guard.order.retain(|id| id != ticket);
            removed
        };
        dispose_job_entry(&job);
        self.inner.notify_reaper();
        self.inner
            .emit(TransferJobEventKind::Released, job.snapshot());
        true
    }

    /// Processes a hub disconnect/resync event, cancelling and cleaning up affected transfers
    /// and in-flight probes. Returns the number of invalidated jobs and probes.
    pub fn on_hub_event(&self, event: &RemoteHubEvent) -> usize {
        match event {
            RemoteHubEvent::Closed { host_id } => self.disconnect_host(host_id),
            RemoteHubEvent::Resync { host_id } => self.invalidate_host_if_stale(host_id),
            RemoteHubEvent::Changed => self.invalidate_stale_generations(),
        }
    }

    /// Cancels and cleans up all active jobs and in-flight probes pinned to `host_id`.
    pub fn disconnect_host(&self, host_id: &str) -> usize {
        let (jobs, probes): (Vec<Arc<JobEntry>>, Vec<CancelToken>) = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let jobs = guard
                .jobs
                .values()
                .filter(|job| job.scope.host_id == host_id && job.is_active())
                .cloned()
                .collect();
            let probes = guard
                .probes
                .values()
                .filter(|p| p.host_id == host_id)
                .map(|p| p.cancel.clone())
                .collect();
            (jobs, probes)
        };

        let mut count = 0usize;
        for token in probes {
            token.cancel("Host disconnected");
            count += 1;
        }
        for job in jobs {
            if abort_job(&job, AbortIntent::Disconnected, &self.inner) {
                count += 1;
            }
        }
        self.prune_finished();
        count
    }

    /// Cancels and cleans up any active job or probe whose pinned generation no longer
    /// matches `hub.settings_generation(host_id)`.
    pub fn invalidate_stale_generations(&self) -> usize {
        let (jobs, probes): (Vec<Arc<JobEntry>>, Vec<CancelToken>) = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let jobs = guard
                .jobs
                .values()
                .filter(|job| {
                    job.is_active()
                        && self.hub.settings_generation(&job.scope.host_id)
                            != Some(job.scope.generation)
                })
                .cloned()
                .collect();
            let probes = guard
                .probes
                .values()
                .filter(|p| self.hub.settings_generation(&p.host_id) != Some(p.generation))
                .map(|p| p.cancel.clone())
                .collect();
            (jobs, probes)
        };

        let mut count = 0usize;
        for token in probes {
            token.cancel("Host generation superseded");
            count += 1;
        }
        for job in jobs {
            if abort_job(&job, AbortIntent::Disconnected, &self.inner) {
                count += 1;
            }
        }
        self.prune_finished();
        count
    }

    /// Immediately expires any active job whose idle deadline has elapsed, cleaning up staging.
    pub fn sweep_expired(&self) -> usize {
        let now = Instant::now();
        let expired: Vec<Arc<JobEntry>> = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .jobs
                .values()
                .filter(|job| job.active_idle_deadline().is_some_and(|dl| now >= dl))
                .cloned()
                .collect()
        };
        let mut count = 0usize;
        for job in expired {
            if expire_job_if_due(&job, now, &self.inner) {
                count += 1;
            }
        }
        if count > 0 {
            self.prune_finished();
        }
        count
    }

    /// Returns the earliest idle expiration deadline among active transfers, if any.
    pub fn next_deadline(&self) -> Option<Instant> {
        let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .jobs
            .values()
            .filter_map(|job| job.active_idle_deadline())
            .min()
    }

    /// Cancels all active jobs and probes, stops the idle reaper, joins all worker threads,
    /// and removes all staging directories. Idempotent.
    pub fn close(&self) {
        let (jobs, probes): (Vec<Arc<JobEntry>>, Vec<CancelToken>) = {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            let jobs = guard.jobs.drain().map(|(_, j)| j).collect();
            guard.order.clear();
            let probes = guard.probes.drain().map(|(_, p)| p.cancel).collect();
            self.inner.reaper_cv.notify_all();
            (jobs, probes)
        };

        for token in probes {
            token.cancel("Transfer controller closed");
        }
        for job in jobs {
            dispose_job_entry(&job);
        }

        let reaper = {
            let mut guard = self.reaper.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(h) if h.thread().id() == thread::current().id() => None,
                Some(_) => guard.take(),
                None => None,
            }
        };
        if let Some(handle) = reaper {
            let _ = handle.join();
        }
    }

    fn invalidate_host_if_stale(&self, host_id: &str) -> usize {
        let active_gen = self.hub.settings_generation(host_id);
        let (jobs, probes): (Vec<Arc<JobEntry>>, Vec<CancelToken>) = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let jobs = guard
                .jobs
                .values()
                .filter(|job| {
                    job.scope.host_id == host_id
                        && job.is_active()
                        && active_gen != Some(job.scope.generation)
                })
                .cloned()
                .collect();
            let probes = guard
                .probes
                .values()
                .filter(|p| p.host_id == host_id && active_gen != Some(p.generation))
                .map(|p| p.cancel.clone())
                .collect();
            (jobs, probes)
        };

        let mut count = 0usize;
        for token in probes {
            token.cancel("Host generation superseded");
            count += 1;
        }
        for job in jobs {
            if abort_job(&job, AbortIntent::Disconnected, &self.inner) {
                count += 1;
            }
        }
        self.prune_finished();
        count
    }

    fn validate_live_scope(&self, scope: &TransferScope) -> Result<(), TransferJobError> {
        scope.validate()?;
        {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return Err(TransferJobError::SessionClosed);
            }
        }
        if !scope.supports_data_lane {
            return Err(TransferJobError::AgentUnavailable);
        }
        match self.hub.settings_generation(&scope.host_id) {
            None => Err(TransferJobError::AgentUnavailable),
            Some(active) if active != scope.generation => Err(TransferJobError::SessionClosed),
            Some(_) => Ok(()),
        }
    }

    fn check_capacity(&self, host_id: &str) -> Result<(), TransferJobError> {
        let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err(TransferJobError::SessionClosed);
        }
        let active_total = guard.jobs.values().filter(|job| job.is_active()).count();
        if active_total >= self.config.max_active_jobs {
            return Err(TransferJobError::SessionBusy);
        }
        let active_host = guard
            .jobs
            .values()
            .filter(|job| job.scope.host_id == host_id && job.is_active())
            .count();
        if active_host >= self.config.max_jobs_per_host {
            return Err(TransferJobError::SessionBusy);
        }
        Ok(())
    }

    fn lookup_scoped_job(
        &self,
        scope: &TransferScope,
        ticket: &str,
    ) -> Result<Arc<JobEntry>, TransferJobError> {
        if ticket.is_empty() || ticket.len() > 128 {
            return Err(TransferJobError::InvalidRequest("Invalid transfer ticket"));
        }
        let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Err(TransferJobError::SessionClosed);
        }
        let Some(job) = guard.jobs.get(ticket) else {
            return Err(TransferJobError::Conflict("Unknown transfer ticket"));
        };
        if !job.scope.matches_job(scope) {
            return Err(TransferJobError::Conflict("Transfer scope mismatch"));
        }
        Ok(Arc::clone(job))
    }

    fn register_job(&self, job: Arc<JobEntry>) -> Result<TransferJobSnapshot, TransferJobError> {
        let snapshot = {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return Err(TransferJobError::SessionClosed);
            }
            let active_total = guard.jobs.values().filter(|j| j.is_active()).count();
            if active_total >= self.config.max_active_jobs {
                return Err(TransferJobError::SessionBusy);
            }
            let active_host = guard
                .jobs
                .values()
                .filter(|j| j.scope.host_id == job.scope.host_id && j.is_active())
                .count();
            if active_host >= self.config.max_jobs_per_host {
                return Err(TransferJobError::SessionBusy);
            }
            if guard.jobs.contains_key(&job.ticket) {
                return Err(TransferJobError::Conflict(
                    "Transfer ticket is already active",
                ));
            }
            let snap = job.snapshot();
            guard.order.push_front(job.ticket.clone());
            guard.jobs.insert(job.ticket.clone(), job);
            prune_finished_locked(&mut guard, self.config.max_retained_finished);
            self.inner.reaper_cv.notify_one();
            snap
        };
        self.ensure_reaper_started();
        Ok(snapshot)
    }

    fn prune_finished(&self) {
        let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_finished_locked(&mut guard, self.config.max_retained_finished);
    }

    fn ensure_reaper_started(&self) {
        if self.reaper_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let inner = Arc::clone(&self.inner);
        match thread::Builder::new()
            .name("ssh-transfer-reaper".to_string())
            .spawn(move || run_idle_reaper(inner))
        {
            Ok(handle) => {
                let mut slot = self.reaper.lock().unwrap_or_else(|e| e.into_inner());
                let closed = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .closed;
                if closed {
                    drop(slot);
                    self.inner.notify_reaper();
                    let _ = handle.join();
                } else {
                    *slot = Some(handle);
                }
            }
            Err(_) => {
                // Fall back to explicit/lazy sweep_expired() if thread spawn fails.
                self.reaper_started.store(false, Ordering::Release);
            }
        }
    }

    fn build_transfer_options(
        &self,
        override_opts: Option<TransferOptions>,
        job_cancel: &CancelToken,
    ) -> Result<(TransferOptions, Option<CancelListenerGuard>), TransferJobError> {
        let mut opts = match override_opts {
            Some(mut custom) => {
                if custom.timeout.is_zero() {
                    return Err(TransferJobError::InvalidRequest("timeout must be non-zero"));
                }
                if custom.idle_timeout.is_some_and(|d| d.is_zero()) {
                    return Err(TransferJobError::InvalidRequest(
                        "idle_timeout must be non-zero",
                    ));
                }
                if custom.open_timeout.is_some_and(|d| d.is_zero()) {
                    return Err(TransferJobError::InvalidRequest(
                        "open_timeout must be non-zero",
                    ));
                }
                if custom.chunk_bytes == 0 {
                    return Err(TransferJobError::InvalidRequest(
                        "chunk_bytes must be positive",
                    ));
                }
                if custom.max_bytes > MAX_TRANSFER_BYTES {
                    return Err(TransferJobError::Oversize {
                        limit: MAX_TRANSFER_BYTES,
                    });
                }
                custom.max_bytes = custom.max_bytes.min(self.config.max_transfer_bytes);
                if custom.idle_timeout.is_none() {
                    custom.idle_timeout = Some(self.config.idle_timeout);
                }
                if custom.open_timeout.is_none() {
                    custom.open_timeout = Some(self.config.open_timeout);
                }
                custom.chunk_bytes = custom.chunk_bytes.clamp(1, MAX_CHUNK_BYTES);
                custom
            }
            None => TransferOptions {
                timeout: self.config.default_timeout,
                idle_timeout: Some(self.config.idle_timeout),
                open_timeout: Some(self.config.open_timeout),
                max_bytes: self.config.max_transfer_bytes,
                chunk_bytes: self.config.chunk_bytes,
                init_window: None,
                cancel: None,
            },
        };

        let caller_guard = opts.cancel.take().map(|caller_cancel| {
            let forward = job_cancel.clone();
            caller_cancel.on_cancel(move || forward.cancel("Transfer cancelled"))
        });
        if job_cancel.is_cancelled() {
            return Err(TransferJobError::SessionClosed);
        }
        opts.cancel = Some(job_cancel.clone());
        Ok((opts, caller_guard))
    }

    fn prepare_upload_source(
        &self,
        source: UploadSource,
        max_bytes: u64,
        idle_timeout: Option<Duration>,
        expected_sha256: Option<&str>,
    ) -> Result<PreparedUploadSource, TransferJobError> {
        match source {
            UploadSource::Reader(reader) => {
                if reader.length() > max_bytes {
                    return Err(TransferJobError::Oversize { limit: max_bytes });
                }
                Ok(PreparedUploadSource {
                    reader,
                    ephemeral_staging: None,
                    precomputed_sha256: None,
                })
            }
            UploadSource::ProjectFile {
                scope,
                relative_path,
                expected_version,
                require_single_link,
            } => {
                let reader = scope.open_source(
                    &relative_path,
                    expected_version,
                    require_single_link,
                    max_bytes,
                    idle_timeout,
                )?;
                Ok(PreparedUploadSource {
                    reader,
                    ephemeral_staging: None,
                    precomputed_sha256: None,
                })
            }
            UploadSource::Bytes(bytes) => {
                let len = validate_transfer_size(bytes.len() as u64, max_bytes)?;
                let staging = StagingDir::create(self.config.staging_base_dir.as_deref())?;
                let mut writer_opts = WriterOpenOptions::new(STAGING_PAYLOAD_NAME);
                writer_opts.declared_size = Some(len);
                writer_opts.expected_sha256 = expected_sha256.map(ToOwned::to_owned);
                writer_opts.max_bytes = max_bytes;
                writer_opts.mode = STAGING_FILE_MODE;
                writer_opts.sync_on_finish = false;
                writer_opts.idle_timeout = idle_timeout;

                let mut writer = TransferWriter::open(staging.root(), writer_opts)
                    .map_err(TransferJobError::Stream)?;
                for chunk in bytes.chunks(MAX_CHUNK_BYTES) {
                    writer
                        .write_chunk(chunk)
                        .map_err(TransferJobError::Stream)?;
                }
                let published = writer
                    .finish_and_publish(PublishMode::CreateNew)
                    .map_err(TransferJobError::Stream)?;

                let mut reader_opts = SourceOpenOptions::new(STAGING_PAYLOAD_NAME);
                reader_opts.require_single_link = true;
                reader_opts.max_bytes = max_bytes;
                reader_opts.idle_timeout = idle_timeout;
                let reader = SourceReader::open(staging.root(), reader_opts)
                    .map_err(TransferJobError::Stream)?;
                Ok(PreparedUploadSource {
                    reader,
                    ephemeral_staging: Some(staging),
                    precomputed_sha256: Some(published.sha256),
                })
            }
        }
    }

    fn prepare_download_sink(
        &self,
        sink: DownloadSink,
        expected_size: Option<u64>,
        max_bytes: u64,
        idle_timeout: Option<Duration>,
    ) -> Result<PreparedDownloadSink, TransferJobError> {
        match sink {
            DownloadSink::Writer {
                mut writer,
                publish,
            } => {
                let progress = writer.progress();
                if progress.bytes_written != 0 {
                    let _ = writer.abort();
                    return Err(TransferJobError::InvalidRequest(
                        "TransferWriter must start at offset 0",
                    ));
                }
                if let Some(exp) = expected_size
                    && progress.declared_size.is_some_and(|decl| decl != exp)
                {
                    let _ = writer.abort();
                    return Err(TransferJobError::Conflict(
                        "Writer declared size conflicts with expected_size",
                    ));
                }
                let effective_max = max_bytes.min(progress.max_bytes).min(MAX_TRANSFER_BYTES);
                Ok(PreparedDownloadSink {
                    writer,
                    publish,
                    effective_max_bytes: effective_max,
                    ephemeral_staging: None,
                    memory_limit: None,
                })
            }
            DownloadSink::ProjectFile {
                scope,
                filename,
                target_subdir,
                create_subdir,
                publish,
                expected_sha256,
            } => {
                let writer = scope.open_writer(
                    &filename,
                    target_subdir.as_deref(),
                    create_subdir,
                    expected_size,
                    expected_sha256,
                    max_bytes,
                    idle_timeout,
                )?;
                Ok(PreparedDownloadSink {
                    writer,
                    publish,
                    effective_max_bytes: max_bytes,
                    ephemeral_staging: None,
                    memory_limit: None,
                })
            }
            DownloadSink::Memory { max_bytes: limit } => {
                if limit > MAX_MEMORY_DOWNLOAD_BYTES {
                    return Err(TransferJobError::Oversize {
                        limit: MAX_MEMORY_DOWNLOAD_BYTES as u64,
                    });
                }
                let effective_max = max_bytes.min(limit as u64);
                if let Some(exp) = expected_size
                    && exp > effective_max
                {
                    return Err(TransferJobError::Oversize {
                        limit: effective_max,
                    });
                }
                let staging = StagingDir::create(self.config.staging_base_dir.as_deref())?;
                let mut writer_opts = WriterOpenOptions::new(STAGING_PAYLOAD_NAME);
                writer_opts.declared_size = expected_size;
                writer_opts.max_bytes = effective_max;
                writer_opts.mode = STAGING_FILE_MODE;
                writer_opts.sync_on_finish = false;
                writer_opts.idle_timeout = idle_timeout;
                let writer = TransferWriter::open(staging.root(), writer_opts)
                    .map_err(TransferJobError::Stream)?;
                Ok(PreparedDownloadSink {
                    writer,
                    publish: PublishMode::CreateNew,
                    effective_max_bytes: effective_max,
                    ephemeral_staging: Some(staging),
                    memory_limit: Some(limit),
                })
            }
        }
    }

    fn spawn_staged_upload_worker(
        &self,
        job: Arc<JobEntry>,
        pending: PendingStagedUpload,
    ) -> Result<(), TransferJobError> {
        let hub = Arc::clone(&self.hub);
        let inner = Arc::clone(&self.inner);
        let job_bg = Arc::clone(&job);

        let handle = thread::Builder::new()
            .name("ssh-transfer-staged-up".to_string())
            .spawn(move || {
                let _done_guard = WorkerDoneGuard {
                    job: Arc::clone(&job_bg),
                    inner: Arc::clone(&inner),
                };
                job_bg.record_worker_thread();

                let open_res = (|| -> Result<SourceReader, TransferBridgeError> {
                    let state = job_bg.state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(ref staging) = state.staging else {
                        return Err(TransferBridgeError::Cancelled);
                    };
                    staging.verify_unchanged().map_err(|_| {
                        TransferBridgeError::LocalStream(StreamError::PathRejected(
                            "Staging directory changed before upload",
                        ))
                    })?;
                    let mut src_opts = SourceOpenOptions::new(STAGING_PAYLOAD_NAME);
                    src_opts.require_single_link = true;
                    src_opts.max_bytes = pending.options.max_bytes;
                    src_opts.idle_timeout = pending.options.idle_timeout;
                    src_opts.expected_version = Some(ExpectedFileVersion {
                        size: Some(pending.declared_size),
                        mtime_ms: None,
                        sha256: None,
                    });
                    SourceReader::open(staging.root(), src_opts).map_err(|err| match err {
                        StreamError::Transfer(TransferError::SizeOverflow) => {
                            TransferBridgeError::Oversize {
                                limit: pending.options.max_bytes,
                            }
                        }
                        other => TransferBridgeError::LocalStream(other),
                    })
                })();

                let outcome = match open_res {
                    Ok(mut source) => upload_file(
                        &*hub,
                        &job_bg.scope.host_id,
                        job_bg.scope.generation,
                        &pending.descriptor,
                        &mut source,
                        &pending.options,
                        |p| update_job_progress(&job_bg, &inner, p, true),
                    ),
                    Err(err) => Err(err),
                };

                match outcome {
                    Ok(res) => finish_upload_job(
                        &job_bg,
                        &inner,
                        res.done.bytes_written,
                        TransferJobOutcome::UploadDone(res),
                    ),
                    Err(err) => fail_running_job(&job_bg, &inner, err),
                }
            })
            .map_err(|_| {
                fail_running_job(
                    &job,
                    &self.inner,
                    TransferBridgeError::Protocol("Failed to spawn transfer worker"),
                );
                job.mark_worker_finished();
                TransferJobError::RequestFailed("Failed to spawn transfer worker")
            })?;

        store_worker_handle(&job, handle);
        Ok(())
    }

    fn spawn_staged_download_worker(
        &self,
        job: Arc<JobEntry>,
        work: StagedDownloadWork,
        options: TransferOptions,
        caller_guard: Option<CancelListenerGuard>,
    ) -> Result<(), TransferJobError> {
        let hub = Arc::clone(&self.hub);
        let inner = Arc::clone(&self.inner);
        let job_bg = Arc::clone(&job);

        let handle = thread::Builder::new()
            .name("ssh-transfer-staged-dl".to_string())
            .spawn(move || {
                let _caller_guard = caller_guard;
                let _done_guard = WorkerDoneGuard {
                    job: Arc::clone(&job_bg),
                    inner: Arc::clone(&inner),
                };
                job_bg.record_worker_thread();

                let writer_res = (|| -> Result<TransferWriter, TransferBridgeError> {
                    let state = job_bg.state.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(ref staging) = state.staging else {
                        return Err(TransferBridgeError::Cancelled);
                    };
                    staging.verify_unchanged().map_err(|_| {
                        TransferBridgeError::LocalStream(StreamError::PathRejected(
                            "Staging directory changed before download",
                        ))
                    })?;
                    let mut w_opts = WriterOpenOptions::new(STAGING_PAYLOAD_NAME);
                    w_opts.max_bytes = options.max_bytes;
                    w_opts.mode = STAGING_FILE_MODE;
                    w_opts.idle_timeout = options.idle_timeout;
                    if let StagedDownloadWork::File(ref desc) = work {
                        w_opts.declared_size = desc.expected_size;
                    }
                    TransferWriter::open(staging.root(), w_opts)
                        .map_err(TransferBridgeError::LocalStream)
                })();

                let mut writer = match writer_res {
                    Ok(w) => w,
                    Err(err) => {
                        fail_running_job(&job_bg, &inner, err);
                        return;
                    }
                };

                match work {
                    StagedDownloadWork::File(desc) => {
                        match download_file(
                            &*hub,
                            &job_bg.scope.host_id,
                            job_bg.scope.generation,
                            &desc,
                            &mut writer,
                            PublishMode::CreateNew,
                            &options,
                            |p| update_job_progress(&job_bg, &inner, p, true),
                        ) {
                            Ok(res) => finish_staged_download_job(
                                &job_bg,
                                &inner,
                                StagedDownloadReady {
                                    name: res.ack.filename,
                                    bytes_written: res.published.bytes_written,
                                    sha256: res.published.sha256,
                                    entry_count: None,
                                },
                            ),
                            Err(err) => fail_running_job(&job_bg, &inner, err),
                        }
                    }
                    StagedDownloadWork::Archive(desc) => {
                        match download_archive(
                            &*hub,
                            &job_bg.scope.host_id,
                            job_bg.scope.generation,
                            &desc,
                            &mut writer,
                            PublishMode::CreateNew,
                            &options,
                            |p| update_job_progress(&job_bg, &inner, p, false),
                        ) {
                            Ok(res) => finish_staged_download_job(
                                &job_bg,
                                &inner,
                                StagedDownloadReady {
                                    name: res.ack.archive_name,
                                    bytes_written: res.published.bytes_written,
                                    sha256: res.published.sha256,
                                    entry_count: Some(res.ack.entry_count),
                                },
                            ),
                            Err(err) => fail_running_job(&job_bg, &inner, err),
                        }
                    }
                }
            })
            .map_err(|_| {
                fail_running_job(
                    &job,
                    &self.inner,
                    TransferBridgeError::Protocol("Failed to spawn transfer worker"),
                );
                job.mark_worker_finished();
                TransferJobError::RequestFailed("Failed to spawn transfer worker")
            })?;

        store_worker_handle(&job, handle);
        Ok(())
    }

    fn spawn_direct_upload_worker(
        &self,
        job: Arc<JobEntry>,
        work: DirectUploadWork,
        mut source: SourceReader,
        options: TransferOptions,
        caller_guard: Option<CancelListenerGuard>,
    ) -> Result<(), TransferJobError> {
        let hub = Arc::clone(&self.hub);
        let inner = Arc::clone(&self.inner);
        let job_bg = Arc::clone(&job);

        let handle = thread::Builder::new()
            .name("ssh-transfer-upload".to_string())
            .spawn(move || {
                let _caller_guard = caller_guard;
                let _done_guard = WorkerDoneGuard {
                    job: Arc::clone(&job_bg),
                    inner: Arc::clone(&inner),
                };
                job_bg.record_worker_thread();

                match work {
                    DirectUploadWork::File(desc) => {
                        match upload_file(
                            &*hub,
                            &job_bg.scope.host_id,
                            job_bg.scope.generation,
                            &desc,
                            &mut source,
                            &options,
                            |p| update_job_progress(&job_bg, &inner, p, true),
                        ) {
                            Ok(res) => {
                                let written = res.done.bytes_written;
                                finish_upload_job(
                                    &job_bg,
                                    &inner,
                                    written,
                                    TransferJobOutcome::UploadDone(res),
                                );
                            }
                            Err(err) => fail_running_job(&job_bg, &inner, err),
                        }
                    }
                    DirectUploadWork::Inbox(desc) => {
                        match upload_to_inbox(
                            &*hub,
                            &job_bg.scope.host_id,
                            job_bg.scope.generation,
                            &desc,
                            &mut source,
                            &options,
                            |p| update_job_progress(&job_bg, &inner, p, true),
                        ) {
                            Ok(res) => {
                                let written = res.bytes_written;
                                finish_upload_job(
                                    &job_bg,
                                    &inner,
                                    written,
                                    TransferJobOutcome::InboxDone(res),
                                );
                            }
                            Err(err) => fail_running_job(&job_bg, &inner, err),
                        }
                    }
                }
            })
            .map_err(|_| {
                fail_running_job(
                    &job,
                    &self.inner,
                    TransferBridgeError::Protocol("Failed to spawn transfer worker"),
                );
                job.mark_worker_finished();
                TransferJobError::RequestFailed("Failed to spawn transfer worker")
            })?;

        store_worker_handle(&job, handle);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_direct_download_worker(
        &self,
        job: Arc<JobEntry>,
        work: DirectDownloadWork,
        mut writer: TransferWriter,
        publish: PublishMode,
        memory_limit: Option<usize>,
        options: TransferOptions,
        caller_guard: Option<CancelListenerGuard>,
    ) -> Result<(), TransferJobError> {
        let hub = Arc::clone(&self.hub);
        let inner = Arc::clone(&self.inner);
        let job_bg = Arc::clone(&job);

        let handle = thread::Builder::new()
            .name("ssh-transfer-download".to_string())
            .spawn(move || {
                let _caller_guard = caller_guard;
                let _done_guard = WorkerDoneGuard {
                    job: Arc::clone(&job_bg),
                    inner: Arc::clone(&inner),
                };
                job_bg.record_worker_thread();

                match work {
                    DirectDownloadWork::File(desc) => {
                        match download_file(
                            &*hub,
                            &job_bg.scope.host_id,
                            job_bg.scope.generation,
                            &desc,
                            &mut writer,
                            publish,
                            &options,
                            |p| update_job_progress(&job_bg, &inner, p, false),
                        ) {
                            Ok(res) => {
                                if let Some(limit) = memory_limit {
                                    finish_memory_download_job(
                                        &job_bg,
                                        &inner,
                                        res.ack.filename,
                                        res.published,
                                        None,
                                        limit,
                                    );
                                } else {
                                    let written = res.published.bytes_written;
                                    finish_direct_download_job(
                                        &job_bg,
                                        &inner,
                                        written,
                                        TransferJobOutcome::DownloadDone(res),
                                    );
                                }
                            }
                            Err(err) => fail_running_job(&job_bg, &inner, err),
                        }
                    }
                    DirectDownloadWork::Archive(desc) => {
                        match download_archive(
                            &*hub,
                            &job_bg.scope.host_id,
                            job_bg.scope.generation,
                            &desc,
                            &mut writer,
                            publish,
                            &options,
                            |p| update_job_progress(&job_bg, &inner, p, false),
                        ) {
                            Ok(res) => {
                                if let Some(limit) = memory_limit {
                                    finish_memory_download_job(
                                        &job_bg,
                                        &inner,
                                        res.ack.archive_name,
                                        res.published,
                                        Some(res.ack.entry_count),
                                        limit,
                                    );
                                } else {
                                    let written = res.published.bytes_written;
                                    finish_direct_download_job(
                                        &job_bg,
                                        &inner,
                                        written,
                                        TransferJobOutcome::ArchiveDone(res),
                                    );
                                }
                            }
                            Err(err) => fail_running_job(&job_bg, &inner, err),
                        }
                    }
                }
            })
            .map_err(|_| {
                // A failed spawn drops the closure and its abort-on-drop writer.
                fail_running_job(
                    &job,
                    &self.inner,
                    TransferBridgeError::Protocol("Failed to spawn transfer worker"),
                );
                job.mark_worker_finished();
                TransferJobError::RequestFailed("Failed to spawn transfer worker")
            })?;

        store_worker_handle(&job, handle);
        Ok(())
    }
}

impl Drop for TransferJobController {
    fn drop(&mut self) {
        self.close();
    }
}

struct PreparedUploadSource {
    reader: SourceReader,
    ephemeral_staging: Option<StagingDir>,
    precomputed_sha256: Option<String>,
}

struct PreparedDownloadSink {
    writer: TransferWriter,
    publish: PublishMode,
    effective_max_bytes: u64,
    ephemeral_staging: Option<StagingDir>,
    memory_limit: Option<usize>,
}

enum StagedDownloadWork {
    File(RemoteFileDescriptor),
    Archive(RemoteArchiveDescriptor),
}

enum DirectUploadWork {
    File(RemoteUploadDescriptor),
    Inbox(InboxUploadDescriptor),
}

enum DirectDownloadWork {
    File(RemoteFileDescriptor),
    Archive(RemoteArchiveDescriptor),
}

fn store_worker_handle(job: &JobEntry, handle: JoinHandle<()>) {
    let mut slot = job.worker.lock().unwrap_or_else(|e| e.into_inner());
    *slot = Some(handle);
}

fn update_job_progress(
    job: &JobEntry,
    inner: &ControllerInner,
    progress: TransferProgress,
    preserve_total: bool,
) {
    let snapshot = {
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase != HostTransferPhase::Running {
            return;
        }
        let max_bytes = state.max_bytes;
        let clamped_bytes = progress.bytes_transferred.min(max_bytes);
        if clamped_bytes > state.bytes {
            state.bytes = clamped_bytes;
        }
        if !preserve_total
            && let Some(total) = progress.total_bytes
            && total <= max_bytes
        {
            state.total = Some(total.max(state.bytes));
        }
        state.resume_offset = progress.resume_offset;
        state.touch(Instant::now());
        state.snapshot(job)
    };
    inner.emit(TransferJobEventKind::Progress, snapshot);
}

fn finish_upload_job(
    job: &JobEntry,
    inner: &ControllerInner,
    bytes_written: u64,
    outcome: TransferJobOutcome,
) {
    let (staging, snapshot) = {
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase != HostTransferPhase::Running {
            return;
        }
        let clamped = bytes_written.min(state.max_bytes);
        state.bytes = state.bytes.max(clamped);
        state.total = Some(state.bytes);
        state.phase = HostTransferPhase::Done;
        state.error_code = None;
        state.outcome = Some(outcome);
        let staging = state.staging.take();
        state.caller_cancel_guard = None;
        (staging, state.snapshot(job))
    };
    if let Some(mut dir) = staging {
        dir.remove();
    }
    inner.notify_reaper_and_prune();
    inner.emit(TransferJobEventKind::Completed, snapshot);
    job.mark_worker_finished();
}

fn finish_staged_download_job(job: &JobEntry, inner: &ControllerInner, ready: StagedDownloadReady) {
    let abort_intent = {
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase != HostTransferPhase::Running {
            return;
        }
        if let Some(intent) = state.abort_intent {
            Some(intent)
        } else if job.cancel.is_cancelled() {
            Some(AbortIntent::Cancelled)
        } else {
            let clamped = ready.bytes_written.min(state.max_bytes);
            state.bytes = state.bytes.max(clamped);
            state.total = Some(state.bytes);
            state.phase = HostTransferPhase::Save;
            state.error_code = None;
            state.outcome = Some(TransferJobOutcome::StagedDownloadReady(ready));
            state.touch(Instant::now());
            None
        }
    };
    if let Some(intent) = abort_intent {
        let err = match intent {
            AbortIntent::TimedOut => TransferBridgeError::TimedOut,
            AbortIntent::Disconnected => TransferBridgeError::StaleGeneration,
            AbortIntent::Cancelled => TransferBridgeError::Cancelled,
        };
        fail_running_job(job, inner, err);
        return;
    }
    let snapshot = job.snapshot();
    inner.notify_reaper();
    inner.emit(TransferJobEventKind::ReadyToSave, snapshot);
    job.mark_worker_finished();
}

fn finish_direct_download_job(
    job: &JobEntry,
    inner: &ControllerInner,
    bytes_written: u64,
    outcome: TransferJobOutcome,
) {
    let (staging, snapshot) = {
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase != HostTransferPhase::Running {
            return;
        }
        let clamped = bytes_written.min(state.max_bytes);
        state.bytes = state.bytes.max(clamped);
        state.total = Some(state.bytes);
        state.phase = HostTransferPhase::Done;
        state.error_code = None;
        state.outcome = Some(outcome);
        let staging = state.staging.take();
        state.caller_cancel_guard = None;
        (staging, state.snapshot(job))
    };
    if let Some(mut dir) = staging {
        dir.remove();
    }
    inner.notify_reaper_and_prune();
    inner.emit(TransferJobEventKind::Completed, snapshot);
    job.mark_worker_finished();
}

fn finish_memory_download_job(
    job: &JobEntry,
    inner: &ControllerInner,
    name: String,
    published: PublishOutcome,
    entry_count: Option<u64>,
    limit: usize,
) {
    let (staging, cancelled) = {
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase != HostTransferPhase::Running {
            return;
        }
        let cancelled = state.abort_intent.is_some() || job.cancel.is_cancelled();
        (state.staging.take(), cancelled)
    };

    if cancelled {
        if let Some(mut dir) = staging {
            dir.remove();
        }
        fail_running_job(job, inner, TransferBridgeError::Cancelled);
        return;
    }

    let read_res = match staging {
        Some(mut dir) => {
            let res = read_staged_memory_bytes(&dir, published.bytes_written, limit);
            dir.remove();
            res
        }
        None => Err(TransferBridgeError::Cancelled),
    };

    match read_res {
        Ok(bytes) => {
            let written = bytes.len() as u64;
            finish_direct_download_job(
                job,
                inner,
                written,
                TransferJobOutcome::MemoryDownload(MemoryDownloadOutput {
                    name,
                    bytes,
                    sha256: published.sha256,
                    entry_count,
                }),
            );
        }
        Err(err) => fail_running_job(job, inner, err),
    }
}

fn read_staged_memory_bytes(
    staging: &StagingDir,
    expected_bytes: u64,
    limit: usize,
) -> Result<Vec<u8>, TransferBridgeError> {
    if expected_bytes > limit as u64 {
        return Err(TransferBridgeError::Oversize {
            limit: limit as u64,
        });
    }
    let mut opts = SourceOpenOptions::new(STAGING_PAYLOAD_NAME);
    opts.require_single_link = true;
    opts.max_bytes = limit as u64;
    let mut reader =
        SourceReader::open(staging.root(), opts).map_err(TransferBridgeError::LocalStream)?;
    if reader.length() != expected_bytes {
        return Err(TransferBridgeError::SizeMismatch {
            received: reader.length(),
            expected: expected_bytes,
        });
    }
    let cap = (expected_bytes as usize).min(limit);
    let mut out = Vec::with_capacity(cap);
    while let Some(chunk) = reader
        .read_next(MAX_CHUNK_BYTES)
        .map_err(TransferBridgeError::LocalStream)?
    {
        if out.len().saturating_add(chunk.len()) > limit {
            return Err(TransferBridgeError::Oversize {
                limit: limit as u64,
            });
        }
        out.extend_from_slice(&chunk);
    }
    if out.len() as u64 != expected_bytes {
        return Err(TransferBridgeError::SizeMismatch {
            received: out.len() as u64,
            expected: expected_bytes,
        });
    }
    Ok(out)
}

fn fail_running_job(job: &JobEntry, inner: &ControllerInner, err: TransferBridgeError) {
    let (staging, event_kind, snapshot) = {
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.is_active() {
            return;
        }
        let (phase, error_code, event_kind) = match err {
            TransferBridgeError::Oversize { .. } => (
                HostTransferPhase::Oversize,
                "operation_restricted",
                TransferJobEventKind::Oversize,
            ),
            TransferBridgeError::Cancelled => match state.abort_intent {
                Some(AbortIntent::TimedOut) => (
                    HostTransferPhase::Failed,
                    "timeout",
                    TransferJobEventKind::TimedOut,
                ),
                Some(AbortIntent::Disconnected) => (
                    HostTransferPhase::Failed,
                    "session_closed",
                    TransferJobEventKind::Disconnected,
                ),
                _ => (
                    HostTransferPhase::Failed,
                    "session_closed",
                    TransferJobEventKind::Cancelled,
                ),
            },
            TransferBridgeError::TimedOut => (
                HostTransferPhase::Failed,
                "timeout",
                TransferJobEventKind::TimedOut,
            ),
            TransferBridgeError::StaleGeneration | TransferBridgeError::HostOffline => (
                HostTransferPhase::Failed,
                err.safe_code(),
                TransferJobEventKind::Disconnected,
            ),
            other => (
                HostTransferPhase::Failed,
                other.safe_code(),
                TransferJobEventKind::Failed,
            ),
        };
        state.phase = phase;
        state.error_code = Some(error_code);
        state.pending_upload = None;
        state.caller_cancel_guard = None;
        state.outcome = None;
        let staging = state.staging.take();
        (staging, event_kind, state.snapshot(job))
    };
    if let Some(mut dir) = staging {
        dir.remove();
    }
    inner.notify_reaper_and_prune();
    inner.emit(event_kind, snapshot);
    job.mark_worker_finished();
}

fn abort_job(job: &JobEntry, intent: AbortIntent, inner: &ControllerInner) -> bool {
    let (was_running, non_running_transition) = {
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.is_active() {
            return false;
        }
        if state.abort_intent.is_none() {
            state.abort_intent = Some(intent);
        }
        if state.phase == HostTransferPhase::Running {
            (true, None)
        } else {
            let (error_code, event_kind) = match intent {
                AbortIntent::Cancelled => ("session_closed", TransferJobEventKind::Cancelled),
                AbortIntent::TimedOut => ("timeout", TransferJobEventKind::TimedOut),
                AbortIntent::Disconnected => ("session_closed", TransferJobEventKind::Disconnected),
            };
            state.phase = HostTransferPhase::Failed;
            state.error_code = Some(error_code);
            state.pending_upload = None;
            state.caller_cancel_guard = None;
            state.outcome = None;
            let staging = state.staging.take();
            (false, Some((staging, event_kind, state.snapshot(job))))
        }
    };

    let reason = match intent {
        AbortIntent::Cancelled => "Transfer cancelled",
        AbortIntent::TimedOut => "Transfer timed out",
        AbortIntent::Disconnected => "Host disconnected",
    };
    job.cancel.cancel(reason);

    if was_running {
        job.wait_for_worker();
        let leftover = {
            let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
            state.staging.take()
        };
        if let Some(mut dir) = leftover {
            dir.remove();
        }
        inner.notify_reaper();
        return true;
    }

    if let Some((staging, event_kind, snapshot)) = non_running_transition {
        job.wait_for_worker();
        if let Some(mut dir) = staging {
            dir.remove();
        }
        inner.notify_reaper_and_prune();
        inner.emit(event_kind, snapshot);
        return true;
    }
    false
}

fn expire_job_if_due(job: &JobEntry, now: Instant, inner: &ControllerInner) -> bool {
    let is_due = {
        let state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        state.is_active() && now >= state.idle_deadline
    };
    if !is_due {
        return false;
    }
    abort_job(job, AbortIntent::TimedOut, inner)
}

fn dispose_job_entry(job: &JobEntry) {
    {
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.abort_intent.is_none() && state.is_active() {
            state.abort_intent = Some(AbortIntent::Cancelled);
        }
        state.pending_upload = None;
    }
    job.cancel.cancel("Transfer released");
    job.wait_for_worker();
    let staging = {
        let mut state = job.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase == HostTransferPhase::Stage {
            state.phase = HostTransferPhase::Failed;
            state.error_code = Some("session_closed");
        }
        state.caller_cancel_guard = None;
        state.staging.take()
    };
    if let Some(mut dir) = staging {
        dir.remove();
    }
}

fn run_idle_reaper(inner: Arc<ControllerInner>) {
    loop {
        let expired: Vec<Arc<JobEntry>> = {
            let guard = inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return;
            }
            let now = Instant::now();
            let mut due = Vec::new();
            let mut earliest: Option<Instant> = None;
            for job in guard.jobs.values() {
                if let Some(deadline) = job.active_idle_deadline() {
                    if now >= deadline {
                        due.push(Arc::clone(job));
                    } else {
                        earliest = Some(match earliest {
                            Some(cur) => cur.min(deadline),
                            None => deadline,
                        });
                    }
                }
            }
            if due.is_empty() {
                match earliest {
                    Some(next) => {
                        let wait = next
                            .saturating_duration_since(now)
                            .max(Duration::from_millis(1));
                        drop(inner.reaper_cv.wait_timeout(guard, wait));
                    }
                    None => {
                        drop(inner.reaper_cv.wait(guard));
                    }
                }
                continue;
            }
            due
        };

        let now = Instant::now();
        for job in expired {
            let _ = expire_job_if_due(&job, now, &inner);
        }
    }
}

fn prune_finished_locked(guard: &mut ControllerState, max_retained: usize) {
    let finished_count = guard.jobs.values().filter(|j| !j.is_active()).count();
    if finished_count <= max_retained {
        return;
    }
    let mut to_evict = finished_count - max_retained;
    let mut evicted = Vec::new();
    for ticket in guard.order.iter().rev() {
        if to_evict == 0 {
            break;
        }
        if guard.jobs.get(ticket).is_some_and(|j| !j.is_active()) {
            evicted.push(ticket.clone());
            to_evict -= 1;
        }
    }
    for ticket in &evicted {
        guard.jobs.remove(ticket);
    }
    if !evicted.is_empty() {
        guard.order.retain(|id| guard.jobs.contains_key(id));
    }
}

fn is_valid_host_id(host_id: &str) -> bool {
    let utf16_len = host_id.encode_utf16().count();
    !host_id.is_empty()
        && utf16_len <= MAX_HOST_ID_CHARS
        && host_id.trim() == host_id
        && !has_unsafe_control_chars(host_id)
        && !host_id.chars().any(|c| c.is_whitespace() || c == '*')
}

fn normalize_local_root_compare(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let normalized = if trimmed.is_empty() { raw } else { trimmed };
    let bytes = normalized.as_bytes();
    let looks_windows = (bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || matches!(bytes[2], b'\\' | b'/')))
        || normalized.starts_with(r"\\");
    if looks_windows {
        normalized.replace('\\', "/").to_lowercase()
    } else {
        normalized.to_owned()
    }
}

fn same_local_root(a: &str, b: &str) -> bool {
    normalize_local_root_compare(a) == normalize_local_root_compare(b)
}

fn has_unsafe_control_chars(text: &str) -> bool {
    text.chars().any(|ch| {
        let code = ch as u32;
        code < 0x20
            || code == 0x7f
            || matches!(
                ch,
                '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}'
            )
    })
}

fn validate_checked_filename(raw: &str, block_sensitive: bool) -> Result<String, TransferJobError> {
    let safe = validate_transfer_filename(raw)
        .map_err(|_| TransferJobError::InvalidPath("Invalid transfer filename"))?;
    if block_sensitive && is_sensitive_transfer_path(&safe) {
        return Err(TransferJobError::OperationRestricted(
            "Sensitive filenames are restricted",
        ));
    }
    Ok(safe)
}

fn validate_project_relative_path(
    raw: &str,
    block_sensitive: bool,
) -> Result<(), TransferJobError> {
    if raw.is_empty()
        || raw.len() > MAX_REMOTE_PATH_BYTES
        || has_unsafe_control_chars(raw)
        || raw.starts_with('/')
        || raw.ends_with('/')
        || raw.contains('\\')
    {
        return Err(TransferJobError::InvalidPath(
            "Invalid project relative path",
        ));
    }
    for seg in raw.split('/') {
        if validate_inbox_filename(seg).is_err() {
            return Err(TransferJobError::InvalidPath(
                "Invalid project relative path segment",
            ));
        }
    }
    if block_sensitive && is_sensitive_transfer_path(raw) {
        return Err(TransferJobError::OperationRestricted(
            "Sensitive project paths are restricted",
        ));
    }
    Ok(())
}

fn map_desktop_files_error(code: &'static str, fallback: &'static str) -> TransferJobError {
    match code {
        "invalid_request" => TransferJobError::InvalidRequest(fallback),
        "invalid_path" => TransferJobError::InvalidPath(fallback),
        "not_found" => TransferJobError::NotFound(fallback),
        "conflict" => TransferJobError::Conflict(fallback),
        _ => TransferJobError::OperationRestricted(fallback),
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
        let ft = meta.file_type();
        ft.is_symlink() || ft.is_symlink_dir() || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn remove_staging_path_safe(dir: &Path) -> io::Result<()> {
    for attempt in 0..STAGING_REMOVE_RETRIES {
        let meta = match fs::symlink_metadata(dir) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Ok(());
        }

        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let child = entry.path();
                if let Ok(child_meta) = fs::symlink_metadata(&child) {
                    if child_meta.is_dir() && !is_symlink_or_reparse(&child_meta) {
                        let _ = fs::remove_dir(&child);
                    } else {
                        let _ = fs::remove_file(&child);
                    }
                }
            }
        }

        match fs::remove_dir(dir) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) if attempt + 1 < STAGING_REMOVE_RETRIES => {
                let _ = err;
                thread::sleep(STAGING_REMOVE_RETRY_DELAY);
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
