//! Exact NDJSON control-frame codec and wire types grounded in
//! `src/remote-host/file-transfer.ts`, `src/shared/remote/inbox.ts`, and
//! `native/desktop/preview/live-host-transfer.ts`.
//!
//! No new wire protocol is invented here: every field name, limit, and error
//! code mirrors the existing TypeScript schemas.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::transport::transfer::{
    MAX_SAFE_JS_INT, is_valid_transfer_id, normalize_sha256_hex, validate_inbox_filename,
};

use super::{StreamError, StreamResult};

/// Maximum single NDJSON control frame size (16 KiB), matching
/// `MAX_CONTROL_FRAME_BYTES` in `file-transfer.ts` and `INBOX_MAX_CONTROL_FRAME_BYTES`.
pub const MAX_CONTROL_FRAME_BYTES: usize = 16 * 1024;

/// Maximum cumulative control-reply bytes accepted on upload streams (32 KiB),
/// matching `safeStream` in `live-host-transfer.ts`.
pub const MAX_UPLOAD_REPLY_BUDGET_BYTES: usize = 32 * 1024;

/// Default sliding idle timeout (120 seconds), matching `IDLE_MS` in
/// `live-host-transfer.ts` and `INBOX_SEND_TIMEOUT_MS` in `src/shared/remote/inbox.ts`.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// Maximum archive paths accepted in a single `pull-archive` request, matching
/// `MAX_ARCHIVE_PATHS` in `src/remote-host/file-transfer.ts`.
pub const MAX_ARCHIVE_PATHS: usize = 200;

const MAX_MIME_BYTES: usize = 128;
const MAX_ERROR_MESSAGE_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PushOverwriteMode {
    Rename,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullFileMeta {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullArchiveMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushFileMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer_id: Option<String>,
    pub filename: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<PushOverwriteMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum FileTransferMeta {
    #[serde(rename = "pull-file")]
    PullFile(PullFileMeta),
    #[serde(rename = "pull-archive")]
    PullArchive(PullArchiveMeta),
    #[serde(rename = "push-file")]
    PushFile(PushFileMeta),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullFileAck {
    pub ok: bool,
    pub filename: String,
    pub size_bytes: u64,
    pub offset: u64,
    pub length: u64,
    pub mtime_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullArchiveAck {
    pub ok: bool,
    pub archive_name: String,
    pub entry_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushFileAck {
    pub ok: bool,
    pub resume_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushFileDone {
    pub done: bool,
    pub saved_path: String,
    pub saved_name: String,
    pub bytes_written: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferErrorFrame {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxOffer {
    pub transfer_id: String,
    pub filename: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxOfferErrorCode {
    InvalidOffer,
    InvalidFilename,
    DiskFull,
    Declined,
    Busy,
    IoError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxCompleteErrorCode {
    SizeOverflow,
    SizeMismatch,
    HashMismatch,
    DiskFull,
    IoError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InboxOfferReply {
    Accepted {
        ok: bool,
        #[serde(rename = "resumeOffset")]
        resume_offset: u64,
    },
    Rejected {
        ok: bool,
        error: InboxOfferErrorCode,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InboxCompleteReply {
    Done {
        done: bool,
        #[serde(rename = "savedName")]
        saved_name: String,
        #[serde(rename = "bytesWritten")]
        bytes_written: u64,
        sha256: String,
    },
    Failed {
        done: bool,
        error: InboxCompleteErrorCode,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostTransferPhase {
    Stage,
    Running,
    Save,
    Done,
    Failed,
    Oversize,
}

/// Wire snapshot matching `TransferView` in `native/desktop/preview/live-host-transfer.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostTransferView {
    pub kind: String,
    pub ticket: String,
    pub phase: HostTransferPhase,
    pub bytes: u64,
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
}

impl HostTransferView {
    pub fn new(
        ticket: String,
        phase: HostTransferPhase,
        bytes: u64,
        total: Option<u64>,
        directory: Option<String>,
    ) -> Self {
        let directory = if matches!(phase, HostTransferPhase::Stage | HostTransferPhase::Save) {
            directory
        } else {
            None
        };
        Self {
            kind: "transfer".to_string(),
            ticket,
            phase,
            bytes,
            total,
            directory,
        }
    }
}

/// Encodes a control frame as single-line UTF-8 NDJSON (`<json>\n`), ensuring
/// the encoded line stays within [`MAX_CONTROL_FRAME_BYTES`].
pub fn encode_ndjson_frame<T: Serialize>(frame: &T) -> StreamResult<Vec<u8>> {
    let mut bytes =
        serde_json::to_vec(frame).map_err(|_| StreamError::Protocol("Failed to encode frame"))?;
    bytes.push(b'\n');
    if bytes.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(StreamError::FrameTooLarge {
            received: bytes.len(),
            limit: MAX_CONTROL_FRAME_BYTES,
        });
    }
    Ok(bytes)
}

/// Bounded streaming NDJSON control-frame decoder.
///
/// Handles control frames split across arbitrary transport chunks as well as
/// leading control headers that share their packet with body bytes (matching
/// `readFirstFrameAndRemainder` in `src/remote-host/file-transfer.ts`). Memory
/// usage is strictly bounded by `max_frame_bytes`.
#[derive(Debug)]
pub struct ControlFrameDecoder {
    buf: Vec<u8>,
    max_frame_bytes: usize,
    total_budget: Option<usize>,
    total_consumed: usize,
}

impl Default for ControlFrameDecoder {
    fn default() -> Self {
        Self::new(MAX_CONTROL_FRAME_BYTES, None)
    }
}

impl ControlFrameDecoder {
    pub fn new(max_frame_bytes: usize, total_budget: Option<usize>) -> Self {
        let capped = max_frame_bytes.clamp(1, MAX_CONTROL_FRAME_BYTES);
        Self {
            buf: Vec::new(),
            max_frame_bytes: capped,
            total_budget,
            total_consumed: 0,
        }
    }

    /// Consumes the leading control header line (terminated by `\n`) from `chunk`,
    /// returning `Ok(Some((frame_json, remainder)))` once the delimiter arrives.
    /// `remainder` carries any trailing body bytes from the same packet so the
    /// caller can stream them directly to disk without copying the entire file.
    pub fn feed_header<'a>(&mut self, chunk: &'a [u8]) -> StreamResult<Option<(Value, &'a [u8])>> {
        if let Some(nl) = chunk.iter().position(|&b| b == b'\n') {
            let prefix = &chunk[..nl];
            let frame_len =
                self.buf
                    .len()
                    .checked_add(prefix.len())
                    .ok_or(StreamError::FrameTooLarge {
                        received: usize::MAX,
                        limit: self.max_frame_bytes,
                    })?;
            if frame_len > self.max_frame_bytes {
                return Err(StreamError::FrameTooLarge {
                    received: frame_len,
                    limit: self.max_frame_bytes,
                });
            }
            self.account_budget(prefix.len() + 1)?;
            self.buf.extend_from_slice(prefix);
            let parsed = serde_json::from_slice::<Value>(&self.buf)
                .map_err(|_| StreamError::Protocol("Malformed JSON control frame"))?;
            self.buf.clear();
            Ok(Some((parsed, &chunk[nl + 1..])))
        } else {
            let next_len =
                self.buf
                    .len()
                    .checked_add(chunk.len())
                    .ok_or(StreamError::FrameTooLarge {
                        received: usize::MAX,
                        limit: self.max_frame_bytes,
                    })?;
            if next_len > self.max_frame_bytes {
                return Err(StreamError::FrameTooLarge {
                    received: next_len,
                    limit: self.max_frame_bytes,
                });
            }
            self.account_budget(chunk.len())?;
            self.buf.extend_from_slice(chunk);
            Ok(None)
        }
    }

    /// Feeds a chunk on a control-only stream (such as upload ACK/Done replies),
    /// returning all complete JSON frames decoded from `chunk`.
    pub fn feed_control_only(&mut self, mut chunk: &[u8]) -> StreamResult<Vec<Value>> {
        let mut out = Vec::new();
        while !chunk.is_empty() {
            match self.feed_header(chunk)? {
                Some((frame, rest)) => {
                    out.push(frame);
                    chunk = rest;
                }
                None => break,
            }
        }
        Ok(out)
    }

    /// Flushes a trailing non-empty control frame without a final newline on clean EOF.
    pub fn finish_control_only(&mut self) -> StreamResult<Option<Value>> {
        if self.buf.is_empty() {
            return Ok(None);
        }
        let trimmed = std::str::from_utf8(&self.buf)
            .map_err(|_| StreamError::Protocol("Control frame is not valid UTF-8"))?
            .trim();
        if trimmed.is_empty() {
            self.buf.clear();
            return Ok(None);
        }
        let parsed = serde_json::from_str::<Value>(trimmed)
            .map_err(|_| StreamError::Protocol("Malformed trailing JSON control frame"))?;
        self.buf.clear();
        Ok(Some(parsed))
    }

    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    fn account_budget(&mut self, bytes: usize) -> StreamResult<()> {
        if let Some(budget) = self.total_budget {
            let next =
                self.total_consumed
                    .checked_add(bytes)
                    .ok_or(StreamError::FrameTooLarge {
                        received: usize::MAX,
                        limit: budget,
                    })?;
            if next > budget {
                return Err(StreamError::FrameTooLarge {
                    received: next,
                    limit: budget,
                });
            }
            self.total_consumed = next;
        }
        Ok(())
    }
}

fn is_valid_mime_type(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_MIME_BYTES {
        return false;
    }
    let Some((major, minor)) = raw.split_once('/') else {
        return false;
    };
    let valid_part = |part: &str| {
        let bytes = part.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 64
            && bytes[0].is_ascii_alphanumeric()
            && bytes.iter().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(
                        b,
                        b'!' | b'#' | b'$' | b'&' | b'^' | b'_' | b'.' | b'+' | b'-'
                    )
            })
    };
    valid_part(major) && valid_part(minor)
}

fn parse_safe_u64_value(value: Option<&Value>, label: &'static str) -> StreamResult<u64> {
    let val = value.ok_or(StreamError::Protocol(label))?;
    if let Some(n) = val.as_u64() {
        if n <= MAX_SAFE_JS_INT {
            return Ok(n);
        }
    } else if let Some(n) = val.as_i64() {
        if n >= 0 && (n as u64) <= MAX_SAFE_JS_INT {
            return Ok(n as u64);
        }
    } else if let Some(f) = val.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= MAX_SAFE_JS_INT as f64
    {
        return Ok(f as u64);
    }
    Err(StreamError::Protocol(label))
}

/// Validates and parses an incoming `core:file-transfer` `lane.open.meta`
/// matching `FileTransferMeta` in `src/remote-host/file-transfer.ts`.
pub fn parse_file_transfer_meta(meta: &Value) -> StreamResult<FileTransferMeta> {
    let obj = meta.as_object().ok_or(StreamError::Protocol(
        "file-transfer meta must be an object",
    ))?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or(StreamError::Protocol("file-transfer meta.op is required"))?;
    match op {
        "pull-file" => {
            let path = obj
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && !s.contains('\0'))
                .ok_or(StreamError::PathRejected("Invalid pull-file path"))?
                .to_string();
            let project_path = parse_optional_non_nul_str(obj.get("projectPath"))?;
            let offset = match obj.get("offset") {
                None | Some(Value::Null) => None,
                v => Some(parse_safe_u64_value(v, "Invalid pull-file offset")?),
            };
            let length = match obj.get("length") {
                None | Some(Value::Null) => None,
                v => Some(parse_safe_u64_value(v, "Invalid pull-file length")?),
            };
            Ok(FileTransferMeta::PullFile(PullFileMeta {
                path,
                project_path,
                offset,
                length,
            }))
        }
        "pull-archive" => {
            let raw_paths = obj
                .get("paths")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty() && a.len() <= MAX_ARCHIVE_PATHS)
                .ok_or(StreamError::Protocol(
                    "paths must be a non-empty bounded array",
                ))?;
            let mut paths = Vec::with_capacity(raw_paths.len());
            for item in raw_paths {
                let s = item
                    .as_str()
                    .filter(|p| !p.is_empty() && !p.contains('\0'))
                    .ok_or(StreamError::PathRejected("Invalid pull-archive path"))?;
                paths.push(s.to_string());
            }
            let format = match obj.get("format") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s == "zip" => Some(s.clone()),
                _ => return Err(StreamError::Protocol("Unsupported pull-archive format")),
            };
            let project_path = parse_optional_non_nul_str(obj.get("projectPath"))?;
            let archive_name = match obj.get("archiveName") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let safe = validate_inbox_filename(s).map_err(|_| {
                        StreamError::PathRejected("pull-archive archiveName is invalid")
                    })?;
                    Some(safe)
                }
                _ => return Err(StreamError::Protocol("Invalid pull-archive archiveName")),
            };
            Ok(FileTransferMeta::PullArchive(PullArchiveMeta {
                format,
                paths,
                project_path,
                archive_name,
            }))
        }
        "push-file" => {
            let transfer_id = match obj.get("transferId") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if is_valid_transfer_id(s) => Some(s.clone()),
                _ => return Err(StreamError::Protocol("Invalid push-file transferId")),
            };
            let filename_raw = obj
                .get("filename")
                .and_then(Value::as_str)
                .ok_or(StreamError::PathRejected("Invalid push-file filename"))?;
            let filename = validate_inbox_filename(filename_raw)
                .map_err(|_| StreamError::PathRejected("Invalid push-file filename"))?;
            let size_bytes = parse_safe_u64_value(
                obj.get("sizeBytes"),
                "push-file sizeBytes must be a non-negative safe integer",
            )?;
            let sha256 = match obj.get("sha256") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(normalize_sha256_hex(s)?),
                _ => return Err(StreamError::Protocol("Invalid push-file sha256")),
            };
            let target_dir = parse_optional_non_nul_str(obj.get("targetDir"))?;
            let project_path = parse_optional_non_nul_str(obj.get("projectPath"))?;
            let overwrite = match obj.get("overwrite") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s == "rename" => Some(PushOverwriteMode::Rename),
                Some(Value::String(s)) if s == "replace" => Some(PushOverwriteMode::Replace),
                _ => return Err(StreamError::Protocol("Invalid push-file overwrite mode")),
            };
            Ok(FileTransferMeta::PushFile(PushFileMeta {
                transfer_id,
                filename,
                size_bytes,
                sha256,
                target_dir,
                project_path,
                overwrite,
            }))
        }
        _ => Err(StreamError::Protocol("Unsupported file-transfer op")),
    }
}

fn parse_optional_non_nul_str(value: Option<&Value>) -> StreamResult<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.contains('\0') => Ok(Some(s.clone())),
        _ => Err(StreamError::Protocol("Expected string without NUL bytes")),
    }
}

/// Validates and parses an incoming `core:inbox` offer matching `parseInboxOffer`.
pub fn parse_inbox_offer(meta: &Value) -> StreamResult<InboxOffer> {
    let obj = meta.as_object().ok_or(StreamError::Protocol(
        "Inbox offer metadata must be an object",
    ))?;
    let transfer_id = obj
        .get("transferId")
        .and_then(Value::as_str)
        .filter(|s| is_valid_transfer_id(s))
        .ok_or(StreamError::Protocol(
            "Inbox offer has an invalid transferId",
        ))?
        .to_string();
    let filename = obj
        .get("filename")
        .and_then(Value::as_str)
        .ok_or(StreamError::PathRejected("Inbox offer filename is missing"))?;
    let filename = validate_inbox_filename(filename)
        .map_err(|_| StreamError::PathRejected("Inbox offer filename is invalid or unsafe"))?;
    let size_bytes = parse_safe_u64_value(
        obj.get("sizeBytes"),
        "Inbox offer sizeBytes must be a non-negative safe integer",
    )?;
    let sha_raw = obj
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or(StreamError::Protocol("Inbox offer sha256 is required"))?;
    let sha256 = normalize_sha256_hex(sha_raw)?;
    let mime_type = match obj.get("mimeType") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if is_valid_mime_type(s) => Some(s.clone()),
        _ => return Err(StreamError::Protocol("Inbox offer mimeType is invalid")),
    };
    Ok(InboxOffer {
        transfer_id,
        filename,
        size_bytes,
        sha256,
        mime_type,
    })
}

pub fn parse_inbox_offer_reply(value: &Value) -> StreamResult<InboxOfferReply> {
    let obj = value
        .as_object()
        .ok_or(StreamError::Protocol("Inbox offer reply must be an object"))?;
    let ok = obj
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or(StreamError::Protocol("Inbox offer reply missing ok flag"))?;
    if ok {
        let resume_offset = parse_safe_u64_value(
            obj.get("resumeOffset"),
            "Inbox offer reply missing valid resumeOffset",
        )?;
        Ok(InboxOfferReply::Accepted {
            ok: true,
            resume_offset,
        })
    } else {
        let error: InboxOfferErrorCode = serde_json::from_value(obj.get("error").cloned().ok_or(
            StreamError::Protocol("Inbox offer reply missing error code"),
        )?)
        .map_err(|_| StreamError::Protocol("Inbox offer reply has unknown error code"))?;
        let message = parse_optional_message(obj.get("message"))?;
        Ok(InboxOfferReply::Rejected {
            ok: false,
            error,
            message,
        })
    }
}

pub fn parse_inbox_complete_reply(value: &Value) -> StreamResult<InboxCompleteReply> {
    let obj = value.as_object().ok_or(StreamError::Protocol(
        "Inbox complete reply must be an object",
    ))?;
    let done = obj
        .get("done")
        .and_then(Value::as_bool)
        .ok_or(StreamError::Protocol(
            "Inbox complete reply missing done flag",
        ))?;
    if done {
        let saved_name = obj
            .get("savedName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(StreamError::Protocol(
                "Inbox complete reply missing savedName",
            ))?
            .to_string();
        let bytes_written = parse_safe_u64_value(
            obj.get("bytesWritten"),
            "Inbox complete reply missing valid bytesWritten",
        )?;
        let sha_raw = obj
            .get("sha256")
            .and_then(Value::as_str)
            .ok_or(StreamError::Protocol("Inbox complete reply missing sha256"))?;
        let sha256 = normalize_sha256_hex(sha_raw)?;
        Ok(InboxCompleteReply::Done {
            done: true,
            saved_name,
            bytes_written,
            sha256,
        })
    } else {
        let error: InboxCompleteErrorCode =
            serde_json::from_value(obj.get("error").cloned().ok_or(StreamError::Protocol(
                "Inbox complete reply missing error code",
            ))?)
            .map_err(|_| StreamError::Protocol("Inbox complete reply has unknown error code"))?;
        let message = parse_optional_message(obj.get("message"))?;
        Ok(InboxCompleteReply::Failed {
            done: false,
            error,
            message,
        })
    }
}

pub fn parse_pull_file_ack(value: &Value) -> StreamResult<PullFileAck> {
    let obj = value
        .as_object()
        .ok_or(StreamError::Protocol("Pull file ACK must be an object"))?;
    if obj.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(StreamError::Protocol("Remote file pull rejected"));
    }
    let filename = obj
        .get("filename")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(StreamError::Protocol("Pull file ACK missing filename"))?
        .to_string();
    let size_bytes = parse_safe_u64_value(obj.get("sizeBytes"), "Pull file ACK invalid sizeBytes")?;
    let offset = parse_safe_u64_value(obj.get("offset"), "Pull file ACK invalid offset")?;
    let length = parse_safe_u64_value(obj.get("length"), "Pull file ACK invalid length")?;
    let mtime_ms = obj
        .get("mtimeMs")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or(StreamError::Protocol("Pull file ACK invalid mtimeMs"))?;
    Ok(PullFileAck {
        ok: true,
        filename,
        size_bytes,
        offset,
        length,
        mtime_ms,
    })
}

pub fn parse_pull_archive_ack(value: &Value) -> StreamResult<PullArchiveAck> {
    let obj = value
        .as_object()
        .ok_or(StreamError::Protocol("Pull archive ACK must be an object"))?;
    if obj.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(StreamError::Protocol("Remote archive pull rejected"));
    }
    let archive_name = obj
        .get("archiveName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(StreamError::Protocol(
            "Pull archive ACK missing archiveName",
        ))?
        .to_string();
    let entry_count =
        parse_safe_u64_value(obj.get("entryCount"), "Pull archive ACK invalid entryCount")?;
    Ok(PullArchiveAck {
        ok: true,
        archive_name,
        entry_count,
    })
}

pub fn parse_push_file_ack(value: &Value) -> StreamResult<PushFileAck> {
    let obj = value
        .as_object()
        .ok_or(StreamError::Protocol("Push file ACK must be an object"))?;
    if obj.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(StreamError::Protocol("Remote file push rejected"));
    }
    let resume_offset = parse_safe_u64_value(
        obj.get("resumeOffset"),
        "Push file ACK invalid resumeOffset",
    )?;
    Ok(PushFileAck {
        ok: true,
        resume_offset,
    })
}

pub fn parse_push_file_done(value: &Value) -> StreamResult<PushFileDone> {
    let obj = value.as_object().ok_or(StreamError::Protocol(
        "Push file done frame must be an object",
    ))?;
    if obj.get("done").and_then(Value::as_bool) != Some(true) {
        return Err(StreamError::Protocol("Remote file push failed"));
    }
    let saved_path = obj
        .get("savedPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(StreamError::Protocol("Push file done missing savedPath"))?
        .to_string();
    let saved_name = obj
        .get("savedName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(StreamError::Protocol("Push file done missing savedName"))?
        .to_string();
    let bytes_written = parse_safe_u64_value(
        obj.get("bytesWritten"),
        "Push file done invalid bytesWritten",
    )?;
    let sha_raw = obj
        .get("sha256")
        .and_then(Value::as_str)
        .ok_or(StreamError::Protocol("Push file done missing sha256"))?;
    let sha256 = normalize_sha256_hex(sha_raw)?;
    Ok(PushFileDone {
        done: true,
        saved_path,
        saved_name,
        bytes_written,
        sha256,
    })
}

fn parse_optional_message(value: Option<&Value>) -> StreamResult<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.len() <= MAX_ERROR_MESSAGE_BYTES => Ok(Some(s.clone())),
        _ => Err(StreamError::Protocol("Control frame message is invalid")),
    }
}
