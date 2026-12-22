//! Non-blocking resumable inbox file receiver with symlink/hardlink hardening,
//! streaming prefix SHA-256 verification, atomic sidecar persistence, and
//! collision-safe no-overwrite finalization.

use std::fs::{self, File};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use napi::Status;
use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result, Uint8Array};
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::file_io::platform::{
    EntryKind, EntryMetadata, fstat_file, lstat_path, os_error_code, read_bytes_at,
};
use crate::file_io::read::open_resolved_file;
use crate::file_io::write::{close_file, open_exclusive_file, unique_hex_token};
use crate::host_paths::path_key;

use super::upload::format_collision_filename;
use super::{DEFAULT_CHUNK_BYTES, FileWorker, TransferError, canonicalize_strip, parse_safe_u64};
use crate::file_io::platform::move_file_new;

const INBOX_PART_PREFIX: &str = ".kettu-drop-";
const INBOX_PART_SUFFIX: &str = ".part";
const INBOX_META_SUFFIX: &str = ".part.json";
const FILE_MODE: u32 = 0o600;
const MAX_COLLISION_ATTEMPTS: usize = 10_000;
const MAX_FILENAME_UTF8_BYTES: usize = 255;
const MAX_SIDECAR_BYTES: u64 = 16 * 1024;
const MAX_DEVICE_ID_BYTES: usize = 256;
const SIDECAR_VERSION: u32 = 1;
const TEMP_CREATE_RETRIES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InboxError {
    Transfer(TransferError),
    InvalidFilename(&'static str),
    HashMismatch,
    Symlink(&'static str),
    Hardlink(&'static str),
    PathEscape(&'static str),
}

impl From<TransferError> for InboxError {
    fn from(err: TransferError) -> Self {
        Self::Transfer(err)
    }
}

impl InboxError {
    fn from_io(err: &io::Error, detail: &'static str) -> Self {
        if os_error_code(err) == "ELOOP" {
            return Self::Symlink("Refusing to follow symbolic link inside inbox");
        }
        Self::Transfer(TransferError::from_io(err, detail))
    }

    fn into_napi(self) -> Error {
        // Error strings cross N-API and may reach logs or remote peers; never include paths or data.
        match self {
            Self::Transfer(err) => err.into_napi(),
            Self::InvalidFilename(msg) => {
                Error::from_reason(format!("INBOX_INVALID_FILENAME: {msg}"))
            }
            Self::HashMismatch => Error::from_reason(
                "INBOX_HASH_MISMATCH: SHA-256 verification failed for received inbox file",
            ),
            Self::Symlink(msg) => Error::from_reason(format!("INBOX_SYMLINK: {msg}")),
            Self::Hardlink(msg) => Error::from_reason(format!("INBOX_HARDLINK: {msg}")),
            Self::PathEscape(msg) => Error::from_reason(format!("INBOX_PATH_ESCAPE: {msg}")),
        }
    }
}

type InboxResult<T> = std::result::Result<T, InboxError>;

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeInboxProbeOptions {
    pub root_dir: String,
    pub transfer_id: String,
    pub filename: String,
    pub size_bytes: f64,
    pub sha256: String,
    pub device_id: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeInboxProbeResult {
    pub real_root: String,
    pub resume_offset: f64,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeInboxOpenOptions {
    pub real_root: String,
    pub transfer_id: String,
    pub filename: String,
    pub size_bytes: f64,
    pub sha256: String,
    pub device_id: String,
    pub expected_resume_offset: f64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeInboxFinalizeResult {
    pub saved_name: String,
    pub saved_path: String,
    pub bytes_written: f64,
    pub sha256: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PartSidecarWrite<'a> {
    version: u32,
    transfer_id: &'a str,
    filename: &'a str,
    size_bytes: u64,
    sha256: &'a str,
    device_id: &'a str,
    updated_at: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartSidecarRead {
    version: u32,
    transfer_id: String,
    filename: String,
    size_bytes: u64,
    sha256: String,
    device_id: String,
    updated_at: f64,
}

#[derive(Debug, Clone)]
struct ValidatedOffer {
    transfer_id: String,
    filename: String,
    size_bytes: u64,
    sha256: String,
    device_id: String,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn is_valid_transfer_id(id: &str) -> bool {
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

fn has_forbidden_chars(text: &str) -> bool {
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

fn validate_inbox_filename(raw: &str) -> InboxResult<String> {
    if raw.is_empty() || has_forbidden_chars(raw) {
        return Err(InboxError::InvalidFilename(
            "Inbox filename is invalid or unsafe",
        ));
    }
    if raw.contains('/') || raw.contains('\\') {
        return Err(InboxError::InvalidFilename(
            "Inbox filename must not contain directory separators",
        ));
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(InboxError::InvalidFilename(
            "Inbox filename must not contain drive prefixes",
        ));
    }
    if raw.trim() != raw {
        return Err(InboxError::InvalidFilename(
            "Inbox filename must not have leading or trailing whitespace",
        ));
    }
    if raw == "." || raw == ".." || raw.ends_with('.') {
        return Err(InboxError::InvalidFilename(
            "Inbox filename is invalid or unsafe",
        ));
    }
    if raw
        .bytes()
        .any(|b| matches!(b, b'<' | b'>' | b':' | b'"' | b'|' | b'?' | b'*'))
    {
        return Err(InboxError::InvalidFilename(
            "Inbox filename contains forbidden characters",
        ));
    }
    if is_windows_reserved_name(raw) || raw.starts_with(INBOX_PART_PREFIX) {
        return Err(InboxError::InvalidFilename(
            "Inbox filename is reserved or forbidden",
        ));
    }
    if raw.len() > MAX_FILENAME_UTF8_BYTES {
        return Err(InboxError::InvalidFilename(
            "Inbox filename exceeds maximum UTF-8 byte length",
        ));
    }
    Ok(raw.to_string())
}

fn normalize_sha256(raw: &str) -> InboxResult<String> {
    if raw.len() != 64 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(TransferError::InvalidArg("sha256 must be a 64-character hex digest").into());
    }
    Ok(raw.to_ascii_lowercase())
}

fn validate_offer(
    transfer_id: String,
    filename: String,
    size_bytes: u64,
    sha256: String,
    device_id: String,
) -> InboxResult<ValidatedOffer> {
    if !is_valid_transfer_id(&transfer_id) {
        return Err(TransferError::InvalidArg("Invalid inbox transferId").into());
    }
    let safe_filename = validate_inbox_filename(&filename)?;
    let normalized_sha = normalize_sha256(&sha256)?;
    if device_id.is_empty() || device_id.len() > MAX_DEVICE_ID_BYTES || device_id.contains('\0') {
        return Err(TransferError::InvalidArg("Invalid inbox deviceId").into());
    }
    Ok(ValidatedOffer {
        transfer_id,
        filename: safe_filename,
        size_bytes,
        sha256: normalized_sha,
        device_id,
    })
}

fn join_single_child(real_root: &Path, name: &str) -> InboxResult<PathBuf> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(InboxError::PathEscape(
            "Target path escaped inbox root directory",
        ));
    }
    let candidate = real_root.join(name);
    if candidate.parent() != Some(real_root)
        || candidate.file_name().and_then(|s| s.to_str()) != Some(name)
    {
        return Err(InboxError::PathEscape(
            "Target path escaped inbox root directory",
        ));
    }
    Ok(candidate)
}

fn part_and_meta_paths(real_root: &Path, transfer_id: &str) -> InboxResult<(PathBuf, PathBuf)> {
    let part_name = format!("{INBOX_PART_PREFIX}{transfer_id}{INBOX_PART_SUFFIX}");
    let meta_name = format!("{INBOX_PART_PREFIX}{transfer_id}{INBOX_META_SUFFIX}");
    let part_path = join_single_child(real_root, &part_name)?;
    let meta_path = join_single_child(real_root, &meta_name)?;
    Ok((part_path, meta_path))
}

fn verify_same_root_dir(expected_real_root: &str) -> InboxResult<()> {
    let current = canonicalize_strip(Path::new(expected_real_root))
        .map_err(|err| InboxError::from_io(&err, "Failed to verify inbox directory"))?;
    let is_windows = cfg!(windows);
    if path_key(&current, is_windows) != path_key(expected_real_root, is_windows) {
        return Err(InboxError::PathEscape(
            "Inbox directory changed or escaped root",
        ));
    }
    Ok(())
}

fn lstat_optional(path: &Path) -> InboxResult<Option<EntryMetadata>> {
    match lstat_path(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if os_error_code(&err) == "ENOENT" => Ok(None),
        Err(err) => Err(InboxError::from_io(&err, "Failed to stat inbox entry")),
    }
}

fn assert_safe_single_link_file(meta: &EntryMetadata, label: &'static str) -> InboxResult<()> {
    match meta.kind {
        EntryKind::Symlink => Err(InboxError::Symlink(
            "Refusing to follow symbolic link inside inbox",
        )),
        EntryKind::Directory => Err(TransferError::IsDirectory.into()),
        EntryKind::Other => Err(TransferError::NotFile.into()),
        EntryKind::File => {
            if meta.nlink != Some(1) {
                return Err(InboxError::Hardlink(label));
            }
            Ok(())
        }
    }
}

fn read_sidecar_matching(meta_path: &Path, offer: &ValidatedOffer) -> InboxResult<bool> {
    let file = match open_resolved_file(meta_path, false) {
        Ok(file) => file,
        Err(err) if os_error_code(&err) == "ENOENT" => return Ok(false),
        Err(err) => {
            if os_error_code(&err) == "ELOOP" {
                return Err(InboxError::Symlink(
                    "Refusing to follow symbolic link inside inbox",
                ));
            }
            return Ok(false);
        }
    };
    let meta = match fstat_file(&file) {
        Ok(meta) => meta,
        Err(_) => return Ok(false),
    };
    assert_safe_single_link_file(&meta, "Refusing to read hardlinked sidecar inside inbox")?;
    if meta.size > MAX_SIDECAR_BYTES {
        return Ok(false);
    }
    let bytes = match read_bytes_at(&file, 0, (meta.size as usize).saturating_add(1)) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(false),
    };
    if (bytes.len() as u64) > MAX_SIDECAR_BYTES {
        return Ok(false);
    }
    let Ok(sidecar) = serde_json::from_slice::<PartSidecarRead>(&bytes) else {
        return Ok(false);
    };
    Ok(sidecar.version == SIDECAR_VERSION
        && !sidecar.filename.is_empty()
        && sidecar.transfer_id == offer.transfer_id
        && sidecar.size_bytes == offer.size_bytes
        && sidecar.sha256 == offer.sha256
        && sidecar.device_id == offer.device_id
        && sidecar.updated_at.is_finite())
}

fn write_sidecar_atomic(
    real_root: &Path,
    meta_path: &Path,
    offer: &ValidatedOffer,
    existing_meta: Option<&EntryMetadata>,
) -> InboxResult<()> {
    let payload = PartSidecarWrite {
        version: SIDECAR_VERSION,
        transfer_id: &offer.transfer_id,
        filename: &offer.filename,
        size_bytes: offer.size_bytes,
        sha256: &offer.sha256,
        device_id: &offer.device_id,
        updated_at: now_epoch_ms(),
    };
    let mut json = serde_json::to_vec(&payload)
        .map_err(|_| TransferError::InvalidArg("Failed to serialize inbox sidecar"))?;
    json.push(b'\n');

    let mut tmp_path = None;
    let mut tmp_file = None;
    for _ in 0..TEMP_CREATE_RETRIES {
        let tmp_name = format!(
            "{INBOX_PART_PREFIX}{}.{}.meta.tmp",
            offer.transfer_id,
            unique_hex_token(8)
        );
        let candidate = join_single_child(real_root, &tmp_name)?;
        match open_exclusive_file(&candidate, FILE_MODE) {
            Ok(file) => {
                tmp_path = Some(candidate);
                tmp_file = Some(file);
                break;
            }
            Err(err) if os_error_code(&err) == "EEXIST" => continue,
            Err(err) => {
                return Err(InboxError::from_io(
                    &err,
                    "Failed to create inbox sidecar temp file",
                ));
            }
        }
    }
    let (Some(tmp_path), Some(mut tmp_file)) = (tmp_path, tmp_file) else {
        return Err(TransferError::CollisionLimit.into());
    };

    if let Err(err) = tmp_file.write_all(&json).and_then(|_| close_file(tmp_file)) {
        let _ = fs::remove_file(&tmp_path);
        return Err(InboxError::from_io(&err, "Failed to write inbox sidecar"));
    }

    let replace_res = (|| {
        if let Some(expected_meta) = existing_meta {
            match lstat_optional(meta_path)? {
                None => move_file_new(&tmp_path, meta_path)
                    .map_err(|err| InboxError::from_io(&err, "Failed to commit inbox sidecar")),
                Some(current_meta) => {
                    assert_safe_single_link_file(
                        &current_meta,
                        "Refusing to overwrite hardlinked sidecar inside inbox",
                    )?;
                    if expected_meta.file_id.is_some()
                        && current_meta.file_id != expected_meta.file_id
                    {
                        Err(InboxError::PathEscape(
                            "Inbox sidecar identity changed before update",
                        ))
                    } else {
                        fs::rename(&tmp_path, meta_path).map_err(|err| {
                            InboxError::from_io(&err, "Failed to replace inbox sidecar")
                        })
                    }
                }
            }
        } else {
            move_file_new(&tmp_path, meta_path)
                .map_err(|err| InboxError::from_io(&err, "Failed to commit inbox sidecar"))
        }
    })();

    if let Err(err) = replace_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

fn hash_prefix_from_file(file: &File, expected_bytes: u64, hasher: &mut Sha256) -> io::Result<u64> {
    let mut remaining = expected_bytes;
    let mut pos = 0u64;
    while remaining > 0 {
        let want = remaining.min(DEFAULT_CHUNK_BYTES as u64) as usize;
        let chunk = read_bytes_at(file, pos, want)?;
        if chunk.is_empty() {
            break;
        }
        hasher.update(&chunk);
        pos += chunk.len() as u64;
        remaining -= chunk.len() as u64;
        if chunk.len() < want {
            break;
        }
    }
    Ok(pos)
}

fn safe_remove_regular_file(path: &Path, expected_file_id: Option<(u64, u64)>) {
    let Ok(meta) = lstat_path(path) else {
        return;
    };
    if meta.kind != EntryKind::File || meta.nlink != Some(1) {
        return;
    }
    if let Some(expected_id) = expected_file_id
        && meta.file_id.is_some()
        && meta.file_id != Some(expected_id)
    {
        return;
    }
    let _ = fs::remove_file(path);
}

fn sha256_to_hex(hasher: Sha256) -> String {
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn probe_inbox_sync(root_dir: &str, offer: ValidatedOffer) -> InboxResult<NativeInboxProbeResult> {
    if root_dir.is_empty() || root_dir.contains('\0') {
        return Err(TransferError::InvalidArg("Invalid inbox directory path").into());
    }
    let root_path = Path::new(root_dir);
    fs::create_dir_all(root_path)
        .map_err(|err| InboxError::from_io(&err, "Could not prepare inbox directory"))?;
    let real_root_str = canonicalize_strip(root_path)
        .map_err(|err| InboxError::from_io(&err, "Could not resolve inbox directory"))?;
    let real_root = PathBuf::from(&real_root_str);
    let root_meta = fs::metadata(&real_root)
        .map_err(|err| InboxError::from_io(&err, "Could not stat inbox directory"))?;
    if !root_meta.is_dir() {
        return Err(TransferError::Io {
            code: "ENOTDIR",
            detail: "Configured inbox path is not a directory",
        }
        .into());
    }

    let _ = join_single_child(&real_root, &offer.filename)?;
    let (part_path, meta_path) = part_and_meta_paths(&real_root, &offer.transfer_id)?;

    let part_meta = lstat_optional(&part_path)?;
    let meta_meta = lstat_optional(&meta_path)?;
    if let Some(ref pm) = part_meta {
        assert_safe_single_link_file(pm, "Refusing to access hardlinked part file inside inbox")?;
    }
    if let Some(ref mm) = meta_meta {
        assert_safe_single_link_file(mm, "Refusing to access hardlinked sidecar inside inbox")?;
    }

    let mut resume_offset = 0u64;
    if let (Some(pm), Some(mm)) = (part_meta, meta_meta)
        && pm.size > 0
        && pm.size <= offer.size_bytes
        && mm.size <= MAX_SIDECAR_BYTES
        && read_sidecar_matching(&meta_path, &offer)?
    {
        resume_offset = pm.size;
    }

    Ok(NativeInboxProbeResult {
        real_root: real_root_str,
        resume_offset: resume_offset as f64,
    })
}

struct InboxReceiverState {
    real_root: PathBuf,
    real_root_str: String,
    part_path: PathBuf,
    meta_path: PathBuf,
    offer: ValidatedOffer,
    resume_offset: u64,
    bytes_written: u64,
    part_file_id: Option<(u64, u64)>,
    file: Option<File>,
    hasher: Option<Sha256>,
    closed: bool,
    committed: bool,
}

impl InboxReceiverState {
    fn open(
        real_root_str: String,
        offer: ValidatedOffer,
        expected_resume_offset: u64,
    ) -> InboxResult<Self> {
        if real_root_str.is_empty() || real_root_str.contains('\0') {
            return Err(TransferError::InvalidArg("Invalid inbox root directory").into());
        }
        if expected_resume_offset > offer.size_bytes {
            return Err(TransferError::InvalidArg(
                "expectedResumeOffset exceeds declared sizeBytes",
            )
            .into());
        }

        verify_same_root_dir(&real_root_str)?;
        let real_root = PathBuf::from(&real_root_str);
        let root_meta = fs::metadata(&real_root)
            .map_err(|err| InboxError::from_io(&err, "Could not stat inbox directory"))?;
        if !root_meta.is_dir() {
            return Err(TransferError::Io {
                code: "ENOTDIR",
                detail: "Configured inbox path is not a directory",
            }
            .into());
        }

        let _ = join_single_child(&real_root, &offer.filename)?;
        let (part_path, meta_path) = part_and_meta_paths(&real_root, &offer.transfer_id)?;

        let part_meta = lstat_optional(&part_path)?;
        let meta_meta = lstat_optional(&meta_path)?;
        if let Some(ref pm) = part_meta {
            assert_safe_single_link_file(
                pm,
                "Refusing to modify hardlinked part file inside inbox",
            )?;
        }
        if let Some(ref mm) = meta_meta {
            assert_safe_single_link_file(mm, "Refusing to modify hardlinked sidecar inside inbox")?;
        }

        if expected_resume_offset == 0 {
            if let Some(ref pm) = part_meta {
                safe_remove_regular_file(&part_path, pm.file_id);
            }
            if let Some(ref mm) = meta_meta {
                safe_remove_regular_file(&meta_path, mm.file_id);
            }

            let file = open_exclusive_file(&part_path, FILE_MODE)
                .map_err(|err| InboxError::from_io(&err, "Failed to open inbox part file"))?;
            let open_meta = fstat_file(&file)
                .map_err(|err| InboxError::from_io(&err, "Failed to stat inbox part file"))?;
            if let Err(err) = assert_safe_single_link_file(
                &open_meta,
                "Refusing to write hardlinked part file inside inbox",
            ) {
                drop(file);
                return Err(err);
            }

            if let Err(err) = write_sidecar_atomic(&real_root, &meta_path, &offer, None) {
                drop(file);
                safe_remove_regular_file(&part_path, open_meta.file_id);
                return Err(err);
            }

            return Ok(Self {
                real_root,
                real_root_str,
                part_path,
                meta_path,
                offer,
                resume_offset: 0,
                bytes_written: 0,
                part_file_id: open_meta.file_id,
                file: Some(file),
                hasher: Some(Sha256::new()),
                closed: false,
                committed: false,
            });
        }

        // Resuming an existing partial file: verify sidecar, open without following symlinks or
        // truncating, re-check fstat identity/link count/size, and stream-hash the prefix.
        let Some(ref existing_meta) = meta_meta else {
            return Err(TransferError::Io {
                code: "ENOENT",
                detail: "Inbox resume sidecar disappeared before open",
            }
            .into());
        };
        if !read_sidecar_matching(&meta_path, &offer)? {
            return Err(TransferError::Io {
                code: "EIO",
                detail: "Inbox resume sidecar no longer matches offer",
            }
            .into());
        }

        let mut file = open_resolved_file(&part_path, true)
            .map_err(|err| InboxError::from_io(&err, "Failed to open existing partial file"))?;
        let open_meta = fstat_file(&file)
            .map_err(|err| InboxError::from_io(&err, "Failed to stat existing partial file"))?;
        assert_safe_single_link_file(
            &open_meta,
            "Refusing to append to hardlinked part file inside inbox",
        )?;
        if open_meta.size != expected_resume_offset {
            drop(file);
            safe_remove_regular_file(&part_path, open_meta.file_id);
            safe_remove_regular_file(&meta_path, existing_meta.file_id);
            return Err(TransferError::Io {
                code: "EIO",
                detail: "Part file size changed before hashing resume prefix",
            }
            .into());
        }

        let mut hasher = Sha256::new();
        let hashed = match hash_prefix_from_file(&file, expected_resume_offset, &mut hasher) {
            Ok(n) => n,
            Err(err) => {
                drop(file);
                safe_remove_regular_file(&part_path, open_meta.file_id);
                safe_remove_regular_file(&meta_path, existing_meta.file_id);
                return Err(InboxError::from_io(
                    &err,
                    "Failed to read existing partial file",
                ));
            }
        };
        if hashed != expected_resume_offset {
            drop(file);
            safe_remove_regular_file(&part_path, open_meta.file_id);
            safe_remove_regular_file(&meta_path, existing_meta.file_id);
            return Err(TransferError::Io {
                code: "EIO",
                detail: "Part file truncated while hashing resume prefix",
            }
            .into());
        }

        file.seek(SeekFrom::Start(expected_resume_offset))
            .map_err(|err| InboxError::from_io(&err, "Failed to seek inbox part file"))?;

        write_sidecar_atomic(&real_root, &meta_path, &offer, Some(existing_meta))?;

        Ok(Self {
            real_root,
            real_root_str,
            part_path,
            meta_path,
            offer,
            resume_offset: expected_resume_offset,
            bytes_written: expected_resume_offset,
            part_file_id: open_meta.file_id,
            file: Some(file),
            hasher: Some(hasher),
            closed: false,
            committed: false,
        })
    }

    fn write_chunk(&mut self, data: &[u8]) -> InboxResult<u64> {
        if self.closed || self.committed {
            return Err(TransferError::Closed.into());
        }
        let next = self
            .bytes_written
            .checked_add(data.len() as u64)
            .ok_or(TransferError::SizeOverflow)?;
        if next > self.offer.size_bytes {
            return Err(TransferError::SizeOverflow.into());
        }
        if !data.is_empty() {
            let Some(file) = self.file.as_mut() else {
                return Err(TransferError::Closed.into());
            };
            file.write_all(data)
                .map_err(|err| InboxError::from_io(&err, "Failed to write chunk to disk"))?;
            if let Some(hasher) = self.hasher.as_mut() {
                hasher.update(data);
            }
            self.bytes_written = next;
        }
        Ok(self.bytes_written)
    }

    fn finalize(&mut self) -> InboxResult<NativeInboxFinalizeResult> {
        if self.closed || self.committed {
            return Err(TransferError::Closed.into());
        }
        // Early EOF: close handle cleanly while keeping .part and sidecar for resume.
        if self.bytes_written != self.offer.size_bytes {
            self.close_keep()?;
            return Err(TransferError::SizeMismatch {
                received: self.bytes_written,
                expected: self.offer.size_bytes,
            }
            .into());
        }

        let Some(file) = self.file.take() else {
            self.closed = true;
            return Err(TransferError::Closed.into());
        };
        let Some(hasher) = self.hasher.take() else {
            drop(file);
            self.closed = true;
            return Err(TransferError::Closed.into());
        };

        if let Err(err) = file.sync_all() {
            drop(file);
            self.closed = true;
            return Err(InboxError::from_io(&err, "Failed to sync inbox part file"));
        }

        let handle_meta = match fstat_file(&file) {
            Ok(meta) => meta,
            Err(err) => {
                drop(file);
                self.closed = true;
                return Err(InboxError::from_io(&err, "Failed to stat inbox part file"));
            }
        };
        if let Err(err) = assert_safe_single_link_file(
            &handle_meta,
            "Refusing to publish hardlinked part file inside inbox",
        ) {
            drop(file);
            self.closed = true;
            return Err(err);
        }
        if handle_meta.size != self.bytes_written {
            drop(file);
            self.closed = true;
            return Err(TransferError::PersistedSizeMismatch {
                expected: self.bytes_written,
                actual: handle_meta.size,
            }
            .into());
        }
        if let Err(err) = close_file(file) {
            self.closed = true;
            return Err(InboxError::from_io(&err, "Failed to close inbox part file"));
        }

        let actual_sha256 = sha256_to_hex(hasher);
        if actual_sha256 != self.offer.sha256 {
            self.closed = true;
            safe_remove_regular_file(&self.part_path, self.part_file_id);
            safe_remove_regular_file(&self.meta_path, None);
            return Err(InboxError::HashMismatch);
        }

        // Verify the inbox root and part file identity before publishing without overwrite.
        if let Err(err) = verify_same_root_dir(&self.real_root_str) {
            self.closed = true;
            return Err(err);
        }
        let disk_meta = match lstat_path(&self.part_path) {
            Ok(meta) => meta,
            Err(err) => {
                self.closed = true;
                return Err(InboxError::from_io(
                    &err,
                    "Failed to verify inbox part file",
                ));
            }
        };
        if let Err(err) = assert_safe_single_link_file(
            &disk_meta,
            "Refusing to publish hardlinked part file inside inbox",
        ) {
            self.closed = true;
            return Err(err);
        }
        if self.part_file_id.is_some() && disk_meta.file_id != self.part_file_id {
            self.closed = true;
            return Err(InboxError::PathEscape(
                "Inbox part file identity changed before finalization",
            ));
        }

        for attempt in 0..MAX_COLLISION_ATTEMPTS {
            let saved_name = format_collision_filename(&self.offer.filename, attempt);
            let dest = join_single_child(&self.real_root, &saved_name)?;
            // Skip any existing file, directory, or dangling symlink before attempting rename.
            if fs::symlink_metadata(&dest).is_ok() {
                continue;
            }
            match move_file_new(&self.part_path, &dest) {
                Ok(()) => {
                    let parent_ok = dest
                        .parent()
                        .and_then(|parent| canonicalize_strip(parent).ok())
                        .is_some_and(|real_parent| {
                            let is_windows = cfg!(windows);
                            path_key(&real_parent, is_windows)
                                == path_key(&self.real_root_str, is_windows)
                        });
                    if !parent_ok {
                        safe_remove_regular_file(&dest, self.part_file_id);
                        self.closed = true;
                        return Err(InboxError::PathEscape(
                            "Destination parent escaped inbox root",
                        ));
                    }
                    safe_remove_regular_file(&self.meta_path, None);
                    self.committed = true;
                    self.closed = true;
                    return Ok(NativeInboxFinalizeResult {
                        saved_name,
                        saved_path: dest.to_string_lossy().into_owned(),
                        bytes_written: self.bytes_written as f64,
                        sha256: actual_sha256,
                    });
                }
                Err(err) if os_error_code(&err) == "EEXIST" => continue,
                Err(err)
                    if cfg!(windows)
                        && os_error_code(&err) == "EACCES"
                        && fs::symlink_metadata(&dest).is_ok() =>
                {
                    continue;
                }
                Err(err) => {
                    self.closed = true;
                    return Err(InboxError::from_io(&err, "Failed to finalize inbox file"));
                }
            }
        }

        self.closed = true;
        Err(TransferError::CollisionLimit.into())
    }

    fn close_keep(&mut self) -> super::TransferResult<()> {
        self.hasher = None;
        self.closed = true;
        if let Some(file) = self.file.take() {
            close_file(file)
                .map_err(|err| TransferError::from_io(&err, "Failed to close inbox part file"))?;
        }
        Ok(())
    }

    fn discard(&mut self) {
        self.file = None;
        self.hasher = None;
        self.closed = true;
        if !self.committed {
            safe_remove_regular_file(&self.part_path, self.part_file_id);
            safe_remove_regular_file(&self.meta_path, None);
        }
    }
}

struct ReceiverShared {
    resume_offset: u64,
    declared_size: u64,
    bytes_written: AtomicU64,
    file: FileWorker<InboxReceiverState>,
}

impl ReceiverShared {
    fn new(state: InboxReceiverState) -> Self {
        Self {
            resume_offset: state.resume_offset,
            declared_size: state.offer.size_bytes,
            bytes_written: AtomicU64::new(state.bytes_written),
            file: FileWorker::new(state),
        }
    }

    async fn write_chunk(&self, bytes: Vec<u8>) -> Result<f64> {
        let total = self
            .file
            .run(false, move |state, _| Ok(state.write_chunk(&bytes)))
            .await?
            .map_err(InboxError::into_napi)?;
        self.bytes_written.fetch_max(total, Ordering::Release);
        Ok(total as f64)
    }

    async fn finalize(&self) -> Result<NativeInboxFinalizeResult> {
        // A finalization attempt consumes the receiver even on early EOF.
        // The state owns the policy for retaining or discarding partial data.
        self.file
            .run(true, |state, _| Ok(state.finalize()))
            .await?
            .map_err(InboxError::into_napi)
    }
}

#[napi]
pub struct NativeInboxReceiver {
    inner: Arc<ReceiverShared>,
}

#[napi]
impl NativeInboxReceiver {
    #[napi(getter)]
    pub fn resume_offset(&self) -> f64 {
        self.inner.resume_offset as f64
    }

    #[napi(getter)]
    pub fn bytes_written(&self) -> f64 {
        self.inner.bytes_written.load(Ordering::Acquire) as f64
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
        let current = self.inner.bytes_written.load(Ordering::Acquire);
        if current
            .checked_add(data.len() as u64)
            .is_none_or(|n| n > self.inner.declared_size)
        {
            return Err(TransferError::SizeOverflow.into_napi());
        }
        let bytes = data.as_ref().to_vec();
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.write_chunk(bytes).await })
    }

    #[napi]
    pub fn finalize<'env>(
        &self,
        env: &'env Env,
    ) -> Result<PromiseRaw<'env, NativeInboxFinalizeResult>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.finalize().await })
    }

    #[napi]
    pub fn close_keep<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move { inner.file.close(InboxReceiverState::close_keep).await })
    }

    #[napi]
    pub fn discard<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let inner = Arc::clone(&self.inner);
        env.spawn_future(async move {
            inner
                .file
                .close(|state| {
                    state.discard();
                    Ok(())
                })
                .await
        })
    }
}

#[napi]
pub fn transfer_inbox_probe<'env>(
    env: &'env Env,
    options: NativeInboxProbeOptions,
) -> Result<PromiseRaw<'env, NativeInboxProbeResult>> {
    let size_bytes = parse_safe_u64(
        options.size_bytes,
        "sizeBytes must be a non-negative safe integer",
    )
    .map_err(TransferError::into_napi)?;
    let offer = validate_offer(
        options.transfer_id,
        options.filename,
        size_bytes,
        options.sha256,
        options.device_id,
    )
    .map_err(InboxError::into_napi)?;
    let root_dir = options.root_dir;
    if root_dir.is_empty() || root_dir.contains('\0') {
        return Err(Error::new(
            Status::InvalidArg,
            "Invalid inbox directory path",
        ));
    }

    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || probe_inbox_sync(&root_dir, offer))
            .await
            .map_err(|_| Error::from_reason("TRANSFER_IO:EIO: Inbox probe background task failed"))?
            .map_err(InboxError::into_napi)
    })
}

#[napi]
pub fn transfer_inbox_open<'env>(
    env: &'env Env,
    options: NativeInboxOpenOptions,
) -> Result<PromiseRaw<'env, NativeInboxReceiver>> {
    let size_bytes = parse_safe_u64(
        options.size_bytes,
        "sizeBytes must be a non-negative safe integer",
    )
    .map_err(TransferError::into_napi)?;
    let expected_resume_offset = parse_safe_u64(
        options.expected_resume_offset,
        "expectedResumeOffset must be a non-negative safe integer",
    )
    .map_err(TransferError::into_napi)?;
    let offer = validate_offer(
        options.transfer_id,
        options.filename,
        size_bytes,
        options.sha256,
        options.device_id,
    )
    .map_err(InboxError::into_napi)?;
    let real_root = options.real_root;
    if real_root.is_empty() || real_root.contains('\0') {
        return Err(Error::new(
            Status::InvalidArg,
            "Invalid inbox root directory",
        ));
    }

    env.spawn_future(async move {
        let state = tokio::task::spawn_blocking(move || {
            InboxReceiverState::open(real_root, offer, expected_resume_offset)
        })
        .await
        .map_err(|_| Error::from_reason("TRANSFER_IO:EIO: Inbox open background task failed"))?
        .map_err(InboxError::into_napi)?;
        Ok(NativeInboxReceiver {
            inner: Arc::new(ReceiverShared::new(state)),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kettu-inbox-test-{label}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        sha256_to_hex(hasher)
    }

    fn offer_for(
        transfer_id: &str,
        filename: &str,
        bytes: &[u8],
        device_id: &str,
    ) -> ValidatedOffer {
        validate_offer(
            transfer_id.to_string(),
            filename.to_string(),
            bytes.len() as u64,
            sha256_hex(bytes),
            device_id.to_string(),
        )
        .expect("valid offer")
    }

    #[test]
    fn fresh_transfer_empty_file_and_collision_avoidance() {
        let dir = make_temp_dir("fresh");
        let root = dir.join("drop");
        let root_str = root.to_string_lossy().into_owned();

        let payload = b"hello resumable inbox";
        let offer = offer_for("tx-1", "report.txt", payload, "dev-1");
        let probe = probe_inbox_sync(&root_str, offer.clone()).expect("probe");
        assert_eq!(probe.resume_offset, 0.0);

        let mut rx = InboxReceiverState::open(probe.real_root.clone(), offer, 0).expect("open");
        assert_eq!(rx.write_chunk(&payload[..6]).expect("chunk 1"), 6);
        assert_eq!(
            rx.write_chunk(&payload[6..]).expect("chunk 2"),
            payload.len() as u64
        );
        let done = rx.finalize().expect("finalize");
        assert_eq!(done.saved_name, "report.txt");
        assert_eq!(done.bytes_written, payload.len() as f64);
        assert_eq!(done.sha256, sha256_hex(payload));
        assert_eq!(fs::read(&done.saved_path).unwrap(), payload);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);

        // Second file with the same name must not overwrite and must rename cleanly.
        let payload2 = b"second version";
        let offer2 = offer_for("tx-2", "report.txt", payload2, "dev-1");
        let mut rx2 = InboxReceiverState::open(probe.real_root.clone(), offer2, 0).expect("open 2");
        rx2.write_chunk(payload2).expect("write 2");
        let done2 = rx2.finalize().expect("finalize 2");
        assert_eq!(done2.saved_name, "report (1).txt");
        assert_eq!(fs::read(&done.saved_path).unwrap(), payload);
        assert_eq!(fs::read(&done2.saved_path).unwrap(), payload2);

        // Zero-byte empty file succeeds.
        let empty_offer = offer_for("tx-empty", "empty.txt", b"", "dev-1");
        let mut rx_empty =
            InboxReceiverState::open(probe.real_root, empty_offer, 0).expect("open empty");
        let done_empty = rx_empty.finalize().expect("finalize empty");
        assert_eq!(done_empty.saved_name, "empty.txt");
        assert_eq!(done_empty.bytes_written, 0.0);
        assert_eq!(fs::read(&done_empty.saved_path).unwrap(), b"");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_after_disconnect_and_early_eof_verifies_full_sha256() {
        let dir = make_temp_dir("resume");
        let root_str = dir.to_string_lossy().into_owned();
        let payload: Vec<u8> = (0..(200 * 1024))
            .map(|i| ((i * 29 + 7) & 0xff) as u8)
            .collect();
        let offer = offer_for("resume-1", "archive.tar.gz", &payload, "dev-1");

        // Round 1: write prefix and simulate disconnect (close_keep).
        let probe1 = probe_inbox_sync(&root_str, offer.clone()).expect("probe 1");
        assert_eq!(probe1.resume_offset, 0.0);
        let mut rx1 =
            InboxReceiverState::open(probe1.real_root.clone(), offer.clone(), 0).expect("open 1");
        rx1.write_chunk(&payload[..80_000]).expect("write prefix");
        rx1.close_keep().unwrap();

        // Round 2: probe reports 80_000; write another slice then hit early EOF (size_mismatch).
        let probe2 = probe_inbox_sync(&root_str, offer.clone()).expect("probe 2");
        assert_eq!(probe2.resume_offset, 80_000.0);
        let mut rx2 = InboxReceiverState::open(probe2.real_root.clone(), offer.clone(), 80_000)
            .expect("open 2");
        rx2.write_chunk(&payload[80_000..140_000])
            .expect("write middle");
        let early_err = rx2.finalize().expect_err("early finalize must fail");
        assert_eq!(
            early_err,
            InboxError::Transfer(TransferError::SizeMismatch {
                received: 140_000,
                expected: payload.len() as u64,
            })
        );

        // Round 3: probe reports 140_000; write remaining bytes and finalize.
        let probe3 = probe_inbox_sync(&root_str, offer.clone()).expect("probe 3");
        assert_eq!(probe3.resume_offset, 140_000.0);
        let mut rx3 = InboxReceiverState::open(probe3.real_root, offer, 140_000).expect("open 3");
        rx3.write_chunk(&payload[140_000..]).expect("write tail");
        let done = rx3.finalize().expect("finalize resumed");
        assert_eq!(done.saved_name, "archive.tar.gz");
        assert_eq!(done.bytes_written, payload.len() as f64);
        assert_eq!(done.sha256, sha256_hex(&payload));
        assert_eq!(fs::read(&done.saved_path).unwrap(), payload);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_overflow_and_hash_mismatch_with_cleanup() {
        let dir = make_temp_dir("errors");
        let root_str = dir.to_string_lossy().into_owned();

        // Size overflow + discard cleans up .part and sidecar.
        let offer = offer_for("tx-overflow", "small.bin", b"1234", "dev-1");
        let probe = probe_inbox_sync(&root_str, offer.clone()).expect("probe");
        let mut rx = InboxReceiverState::open(probe.real_root.clone(), offer, 0).expect("open");
        assert_eq!(
            rx.write_chunk(b"12345").expect_err("overflow must fail"),
            InboxError::Transfer(TransferError::SizeOverflow)
        );
        rx.discard();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // Hash mismatch cleans up .part and sidecar.
        let bad_offer = validate_offer(
            "tx-badhash".to_string(),
            "corrupt.bin".to_string(),
            5,
            "0".repeat(64),
            "dev-1".to_string(),
        )
        .expect("offer");
        let mut rx_bad = InboxReceiverState::open(probe.real_root, bad_offer, 0).expect("open bad");
        rx_bad.write_chunk(b"hello").expect("write");
        assert_eq!(
            rx_bad.finalize().expect_err("hash mismatch must fail"),
            InboxError::HashMismatch
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocks_hardlink_and_symlink_attacks_without_touching_outside_files() {
        let dir = make_temp_dir("links");
        let inbox = dir.join("inbox");
        fs::create_dir_all(&inbox).expect("mkdir inbox");
        let outside = dir.join("outside-secret.txt");
        fs::write(&outside, b"ORIGINAL-SECRET").expect("write outside");

        let inbox_str = inbox.to_string_lossy().into_owned();
        let payload = b"attacker-data";

        // 1) Hardlink pre-placed at .part must be rejected without truncating outside file.
        let hl_part = inbox.join(format!("{INBOX_PART_PREFIX}hl-part{INBOX_PART_SUFFIX}"));
        if fs::hard_link(&outside, &hl_part).is_ok() {
            let offer = offer_for("hl-part", "innocent.txt", payload, "dev-1");
            let err = probe_inbox_sync(&inbox_str, offer).expect_err("hardlinked part must fail");
            assert!(matches!(err, InboxError::Hardlink(_)));
            assert_eq!(fs::read(&outside).unwrap(), b"ORIGINAL-SECRET");
            let _ = fs::remove_file(&hl_part);
        }

        // 2) Hardlink pre-placed at .part.json must be rejected without overwriting outside file.
        let hl_meta = inbox.join(format!("{INBOX_PART_PREFIX}hl-meta{INBOX_META_SUFFIX}"));
        if fs::hard_link(&outside, &hl_meta).is_ok() {
            let offer = offer_for("hl-meta", "innocent.txt", payload, "dev-1");
            let err = probe_inbox_sync(&inbox_str, offer).expect_err("hardlinked meta must fail");
            assert!(matches!(err, InboxError::Hardlink(_)));
            assert_eq!(fs::read(&outside).unwrap(), b"ORIGINAL-SECRET");
            let _ = fs::remove_file(&hl_meta);
        }

        // 3) Hardlink added to .part mid-transfer must block finalization.
        let offer_mid = offer_for("hl-mid", "mid.txt", payload, "dev-1");
        let probe_mid = probe_inbox_sync(&inbox_str, offer_mid.clone()).expect("probe mid");
        let mut rx_mid =
            InboxReceiverState::open(probe_mid.real_root.clone(), offer_mid, 0).expect("open mid");
        rx_mid.write_chunk(payload).expect("write mid");
        let mid_alias = dir.join("sneaky-alias.txt");
        if fs::hard_link(&rx_mid.part_path, &mid_alias).is_ok() {
            let err = rx_mid
                .finalize()
                .expect_err("mid-transfer hardlink must fail finalize");
            assert!(matches!(err, InboxError::Hardlink(_)));
            assert!(!inbox.join("mid.txt").exists());
            let _ = fs::remove_file(&mid_alias);
        } else {
            rx_mid.discard();
        }

        // 4) Symlink pre-placed at .part or target destination must never touch outside file.
        let sym_part = inbox.join(format!("{INBOX_PART_PREFIX}sym-part{INBOX_PART_SUFFIX}"));
        let sym_dest = inbox.join("report.txt");
        #[cfg(unix)]
        let linked = {
            use std::os::unix::fs::symlink;
            symlink(&outside, &sym_part).is_ok() && symlink(&outside, &sym_dest).is_ok()
        };
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::symlink_file;
            symlink_file(&outside, &sym_part).is_ok() && symlink_file(&outside, &sym_dest).is_ok()
        };
        #[cfg(not(any(unix, windows)))]
        let linked = false;

        if linked {
            let offer_sym = offer_for("sym-part", "innocent.txt", payload, "dev-1");
            let err =
                probe_inbox_sync(&inbox_str, offer_sym).expect_err("symlinked part must fail");
            assert!(matches!(err, InboxError::Symlink(_)));
            assert_eq!(fs::read(&outside).unwrap(), b"ORIGINAL-SECRET");

            let offer_dest = offer_for("sym-dest", "report.txt", payload, "dev-1");
            let probe_dest = probe_inbox_sync(&inbox_str, offer_dest.clone()).expect("probe dest");
            let mut rx_dest =
                InboxReceiverState::open(probe_dest.real_root, offer_dest, 0).expect("open dest");
            rx_dest.write_chunk(payload).expect("write dest");
            let done = rx_dest.finalize().expect("finalize around symlink");
            assert_eq!(done.saved_name, "report (1).txt");
            assert_eq!(fs::read(&outside).unwrap(), b"ORIGINAL-SECRET");
            assert_eq!(fs::read(&done.saved_path).unwrap(), payload);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn validates_filenames_and_transfer_ids() {
        for bad_name in [
            "",
            ".",
            "..",
            "../escape.txt",
            "sub/nested.txt",
            "sub\\nested.txt",
            "C:evil.txt",
            "CON",
            "nul.txt",
            "trailing.",
            " leading.txt",
            "bad\0name.txt",
            "bad\nname.txt",
            "invoice\u{202e}fdp.exe",
            ".kettu-drop-forged.part",
            "bad:ads.txt",
        ] {
            assert!(
                validate_inbox_filename(bad_name).is_err(),
                "expected filename to be rejected: {bad_name:?}"
            );
        }

        for bad_id in ["", "..", "a..b", "../x", "a/b", "-leading", "has space"] {
            assert!(!is_valid_transfer_id(bad_id), "expected bad id: {bad_id:?}");
        }
        assert!(is_valid_transfer_id("resume-transfer_001.a"));
        assert!(validate_inbox_filename("archive.tar.gz").is_ok());
    }
}
