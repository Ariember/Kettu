//! Shared pure-Rust remote file transfer primitives: bounded byte reassembly,
//! error taxonomy, collision-safe filenames, inbox/transfer validation, and
//! SHA-256 / OpenSSH host-key digest formatting.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const MAX_TRANSFER_BYTES: u64 = 1024 * 1024 * 1024;
pub const DEFAULT_CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_CHUNK_BYTES: usize = 1024 * 1024;
pub const MAX_ASSEMBLER_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_UPLOAD_READ_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_COLLISION_ATTEMPTS: usize = 10_000;
pub const MAX_FILENAME_UTF8_BYTES: usize = 255;
pub const INBOX_PART_PREFIX: &str = ".kettu-drop-";
pub const INBOX_PART_SUFFIX: &str = ".part";
pub const INBOX_META_SUFFIX: &str = ".part.json";
pub const MAX_SAFE_JS_INT: u64 = 9_007_199_254_740_991;
pub const MAX_SAFE_JS_INT_F64: f64 = 9_007_199_254_740_991.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferError {
    InvalidArg(&'static str),
    OutsideProject,
    RealpathMismatch,
    NotFound,
    Forbidden,
    IsDirectory,
    NotFile,
    OffsetExceedsSize,
    EndedEarly {
        sent: u64,
        expected: u64,
    },
    SizeOverflow,
    SizeMismatch {
        received: u64,
        expected: u64,
    },
    PersistedSizeMismatch {
        expected: u64,
        actual: u64,
    },
    CollisionLimit,
    Closed,
    Io {
        code: &'static str,
        detail: &'static str,
    },
}

impl TransferError {
    /// Formats a sanitized wire/bridge error string without file paths or payload bytes.
    pub fn reason(&self) -> String {
        match self {
            Self::InvalidArg(msg) => (*msg).to_string(),
            Self::OutsideProject => {
                "TRANSFER_OUTSIDE_PROJECT: File path escapes project root".to_string()
            }
            Self::RealpathMismatch => {
                "TRANSFER_REALPATH_MISMATCH: File path changed after authorization".to_string()
            }
            Self::NotFound => "TRANSFER_NOT_FOUND: File not found".to_string(),
            Self::Forbidden => "TRANSFER_FORBIDDEN: Permission denied".to_string(),
            Self::IsDirectory => "TRANSFER_IS_DIRECTORY: Target path is a directory".to_string(),
            Self::NotFile => "TRANSFER_NOT_FILE: Target path is not a regular file".to_string(),
            Self::OffsetExceedsSize => {
                "TRANSFER_OFFSET_EXCEEDS_SIZE: offset exceeds file size".to_string()
            }
            Self::EndedEarly { sent, expected } => format!(
                "TRANSFER_ENDED_EARLY: File ended early while reading (sent {sent} of {expected} bytes)"
            ),
            Self::SizeOverflow => {
                "TRANSFER_SIZE_OVERFLOW: Received more bytes than declared size".to_string()
            }
            Self::SizeMismatch { received, expected } => format!(
                "TRANSFER_SIZE_MISMATCH: Incomplete transfer: received {received} of {expected} bytes"
            ),
            Self::PersistedSizeMismatch { expected, actual } => format!(
                "TRANSFER_PERSISTED_SIZE_MISMATCH: Persisted file size mismatch: expected {expected} bytes on disk, found {actual}"
            ),
            Self::CollisionLimit => {
                "TRANSFER_COLLISION_LIMIT: Too many filename collisions in target directory"
                    .to_string()
            }
            Self::Closed => "TRANSFER_CLOSED: Transfer handle is closed".to_string(),
            Self::Io { code, detail } => format!("TRANSFER_IO:{code}: {detail}"),
        }
    }
}

pub type TransferResult<T> = Result<T, TransferError>;

/// Parses a JS-origin `f64` as a non-negative safe integer (`0..=2^53 - 1`).
pub fn parse_safe_u64(value: f64, msg: &'static str) -> TransferResult<u64> {
    if !value.is_finite() || value < 0.0 || value > MAX_SAFE_JS_INT_F64 || value.fract() != 0.0 {
        return Err(TransferError::InvalidArg(msg));
    }
    Ok(value as u64)
}

/// Validates a declared transfer byte size against JS safe integer and [`MAX_TRANSFER_BYTES`].
pub fn check_transfer_size(value: &Value) -> Result<u64, &'static str> {
    let size = if let Some(n) = value.as_u64() {
        if n > MAX_SAFE_JS_INT {
            return Err("invalid_request");
        }
        n
    } else if let Some(n) = value.as_i64() {
        if n < 0 || (n as u64) > MAX_SAFE_JS_INT {
            return Err("invalid_request");
        }
        n as u64
    } else if let Some(f) = value.as_f64() {
        if !f.is_finite() || f < 0.0 || f.fract() != 0.0 || f > MAX_SAFE_JS_INT_F64 {
            return Err("invalid_request");
        }
        f as u64
    } else {
        return Err("invalid_request");
    };
    if size > MAX_TRANSFER_BYTES {
        return Err("operation_restricted");
    }
    Ok(size)
}

/// Bounded single-buffer byte stream assembler for control-lane downloads and streamed responses.
///
/// Accumulates incoming frames directly into one capacity-bounded `Vec<u8>` without
/// double-copying on stream completion. Initial reservation is capped to avoid
/// allocation DoS from overstated declared sizes.
#[derive(Debug)]
pub struct ByteAssembler {
    expected_size: usize,
    received: usize,
    buf: Vec<u8>,
    finished: bool,
}

impl ByteAssembler {
    pub fn new(expected_size: usize, max_bytes: usize) -> TransferResult<Self> {
        if max_bytes > MAX_ASSEMBLER_BYTES {
            return Err(TransferError::InvalidArg(
                "Invalid byte assembler maxBytes limit",
            ));
        }
        if expected_size > max_bytes {
            return Err(TransferError::SizeOverflow);
        }
        // Cap initial reservation so a peer declaring a large size cannot force
        // immediate upfront allocation before sending actual bytes.
        let initial_cap = expected_size.min(DEFAULT_CHUNK_BYTES);
        Ok(Self {
            expected_size,
            received: 0,
            buf: Vec::with_capacity(initial_cap),
            finished: false,
        })
    }

    pub fn received(&self) -> usize {
        self.received
    }

    pub fn expected_size(&self) -> usize {
        self.expected_size
    }

    pub fn push(&mut self, chunk: &[u8]) -> TransferResult<usize> {
        if self.finished {
            return Err(TransferError::Closed);
        }
        let next = self
            .received
            .checked_add(chunk.len())
            .ok_or(TransferError::SizeOverflow)?;
        if next > self.expected_size {
            return Err(TransferError::SizeOverflow);
        }
        if !chunk.is_empty() {
            if self.buf.capacity() < next {
                // Grow geometrically while never overshooting `expected_size`.
                let target_cap = self
                    .buf
                    .capacity()
                    .saturating_mul(2)
                    .max(next)
                    .min(self.expected_size);
                self.buf
                    .reserve_exact(target_cap.saturating_sub(self.buf.len()));
            }
            self.buf.extend_from_slice(chunk);
            self.received = next;
        }
        Ok(self.received)
    }

    pub fn finish(&mut self) -> TransferResult<Vec<u8>> {
        if self.finished {
            return Err(TransferError::Closed);
        }
        if self.received != self.expected_size {
            return Err(TransferError::SizeMismatch {
                received: self.received as u64,
                expected: self.expected_size as u64,
            });
        }
        self.finished = true;
        let mut out = std::mem::take(&mut self.buf);
        out.shrink_to_fit();
        Ok(out)
    }

    pub fn reset(&mut self) {
        self.finished = true;
        self.received = 0;
        self.buf.clear();
        self.buf.shrink_to_fit();
    }
}

/// Formats a collision-avoiding filename (`foo (1).ext`, `foo (2).ext`, ...) while
/// keeping UTF-8 byte length <= 255 and preserving the extension.
pub fn format_collision_filename(safe_name: &str, index: usize) -> String {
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

pub fn is_valid_transfer_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 || id.contains("..") {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let lower = stem.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

fn has_forbidden_filename_chars(text: &str) -> bool {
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

/// Validates a single-segment inbox or remote transfer filename, returning a
/// specific static reason string when rejected.
pub fn validate_inbox_filename(raw: &str) -> Result<String, &'static str> {
    if raw.is_empty() || has_forbidden_filename_chars(raw) {
        return Err("Inbox filename is invalid or unsafe");
    }
    if raw.contains('/') || raw.contains('\\') {
        return Err("Inbox filename must not contain directory separators");
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("Inbox filename must not contain drive prefixes");
    }
    if raw.trim() != raw {
        return Err("Inbox filename must not have leading or trailing whitespace");
    }
    if raw == "." || raw == ".." || raw.ends_with('.') {
        return Err("Inbox filename is invalid or unsafe");
    }
    if raw
        .bytes()
        .any(|b| matches!(b, b'<' | b'>' | b':' | b'"' | b'|' | b'?' | b'*'))
    {
        return Err("Inbox filename contains forbidden characters");
    }
    if is_windows_reserved_name(raw) || raw.starts_with(INBOX_PART_PREFIX) {
        return Err("Inbox filename is reserved or forbidden");
    }
    if raw.len() > MAX_FILENAME_UTF8_BYTES {
        return Err("Inbox filename exceeds maximum UTF-8 byte length");
    }
    Ok(raw.to_string())
}

/// Validates a single-segment remote transfer filename and maps errors to `"invalid_path"`.
pub fn validate_transfer_filename(raw: &str) -> Result<String, &'static str> {
    validate_inbox_filename(raw).map_err(|_| "invalid_path")
}

/// Validates a direct single-segment destination name for `commit_to_dir`.
pub fn is_valid_commit_filename(safe_name: &str) -> bool {
    !(safe_name.is_empty()
        || matches!(safe_name, "." | "..")
        || (cfg!(windows) && safe_name.contains(':'))
        || safe_name.contains('/')
        || safe_name.contains('\\')
        || safe_name.contains('\0'))
}

/// Joins a single child filename onto `real_root`, rejecting any traversal or multi-segment name.
pub fn join_single_child_name(real_root: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return None;
    }
    let candidate = real_root.join(name);
    if candidate.parent() != Some(real_root)
        || candidate.file_name().and_then(|s| s.to_str()) != Some(name)
    {
        return None;
    }
    Some(candidate)
}

/// Validates and lowercases a 64-character hex SHA-256 digest string.
pub fn normalize_sha256_hex(raw: &str) -> TransferResult<String> {
    if raw.len() != 64 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(TransferError::InvalidArg(
            "sha256 must be a 64-character hex digest",
        ));
    }
    Ok(raw.to_ascii_lowercase())
}

/// Formats a finished [`Sha256`] hasher as 64 lowercase hex characters.
pub fn finalize_sha256_hex(hasher: Sha256) -> String {
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Computes lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    finalize_sha256_hex(hasher)
}

/// Formats a raw SSH host public key blob as OpenSSH `SHA256:<unpadded-base64>`.
pub fn format_host_key_fingerprint(key_blob: &[u8]) -> String {
    let digest = Sha256::digest(key_blob);
    format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn byte_assembler_enforces_bounds_and_state() {
        let mut asm = ByteAssembler::new(10, MAX_ASSEMBLER_BYTES).unwrap();
        assert_eq!(asm.push(b"abc").unwrap(), 3);
        assert_eq!(asm.push(b"defghij").unwrap(), 10);
        assert_eq!(asm.push(b"!"), Err(TransferError::SizeOverflow));
        assert_eq!(asm.finish().unwrap(), b"abcdefghij");
        assert_eq!(asm.finish(), Err(TransferError::Closed));

        let mut short = ByteAssembler::new(5, MAX_ASSEMBLER_BYTES).unwrap();
        short.push(b"ab").unwrap();
        assert_eq!(
            short.finish(),
            Err(TransferError::SizeMismatch {
                received: 2,
                expected: 5,
            })
        );
    }

    #[test]
    fn collision_filenames_ids_sizes_and_digests_hold_invariants() {
        assert_eq!(format_collision_filename("report.pdf", 0), "report.pdf");
        assert_eq!(format_collision_filename("report.pdf", 2), "report (2).pdf");
        let long = format!("{}.bin", "a".repeat(250));
        let collided = format_collision_filename(&long, 9);
        assert!(collided.len() <= MAX_FILENAME_UTF8_BYTES && collided.ends_with(" (9).bin"));

        assert_eq!(
            validate_transfer_filename("notes.txt"),
            Ok("notes.txt".into())
        );
        for bad in [
            "",
            "..",
            "a/b",
            "a\\b",
            "CON.txt",
            ".kettu-drop-1.part",
            "evil\u{202E}txt",
        ] {
            assert_eq!(validate_transfer_filename(bad), Err("invalid_path"));
        }
        assert!(is_valid_transfer_id("transfer_01-abc.ok"));
        assert!(!is_valid_transfer_id("../escape"));
        assert_eq!(check_transfer_size(&json!(1024)), Ok(1024));
        assert_eq!(
            check_transfer_size(&json!(MAX_TRANSFER_BYTES + 1)),
            Err("operation_restricted")
        );
        assert_eq!(
            sha256_hex(b"hello"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert!(normalize_sha256_hex(&"A".repeat(64)).is_ok());
        assert!(normalize_sha256_hex("short").is_err());
    }
}
