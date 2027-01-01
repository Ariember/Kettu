//! Symlink/reparse-point/hardlink-safe reading, full schema validation, pruning,
//! and atomic persistence for `<profile>/composer-drafts.json`.
//!
//! Safety and corruption failures (reparse points, symlinks, hardlinks,
//! directory obstacles, corrupt JSON, invalid schema, sensitive text on disk)
//! fail closed with `Err("request_failed")` before touching disk.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};

use crate::desktop::attachments::AttachmentType;

use super::sensitive::is_sensitive_text;
use super::{
    DRAFTS_FILE_NAME, MAX_DRAFT_ATTACHMENTS, MAX_DRAFT_QUOTES, MAX_ITEM_BYTES, MAX_SAFE_INT,
    MAX_SESSION_BYTES, MAX_STASH_ITEMS, MAX_STORE_FILE_BYTES, MAX_STORE_SESSIONS,
    OPERATION_RESTRICTED, REQUEST_FAILED, TEXT_TOO_LONG, computer_bindings_for_value,
    has_forbidden_control, is_slash_command, is_valid_store_session_id, parse_wire_attachment,
    parse_wire_quote, parse_wire_quoted_stash_item, trim_js,
};

const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);

fn is_false(value: &bool) -> bool {
    !*value
}

/// Persisted quote selection matching `WireDraftQuote` in
/// `native/desktop/preview/live-drafts.ts`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireDraftQuote {
    pub id: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_number: Option<u64>,
}

/// Persisted host-held attachment metadata matching `WireDraftAttachment` in
/// `native/desktop/preview/live-drafts.ts` and `WireHostAttachment` in
/// `native/desktop/src/composer/attachments/host_sync.rs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireDraftAttachment {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: AttachmentType,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub animated: bool,
}

/// Persisted stashed prompt with attached quotes matching `WireQuotedStashItem`
/// in `native/desktop/preview/live-drafts.ts`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireQuotedStashItem {
    pub text: String,
    pub quotes: Vec<WireDraftQuote>,
}

/// Persisted inline computer mention bindings (`marker -> hostId | null`).
pub type ComputerBindings = BTreeMap<String, Option<String>>;

pub(crate) fn attachment_byte_size(item: &WireDraftAttachment) -> usize {
    item.id.len()
        + item.name.len()
        + item.mime_type.as_deref().map_or(0, str::len)
        + item.thumb.as_deref().map_or(0, str::len)
}

pub(crate) fn quote_byte_size(quote: &WireDraftQuote) -> usize {
    quote.id.len() + quote.text.len() + quote.entry_id.as_deref().map_or(0, str::len)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StoredSessionDraft {
    pub(crate) draft: Option<String>,
    pub(crate) stash: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) quotes: Vec<WireDraftQuote>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) attachments: Vec<WireDraftAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) quoted_stash: Vec<WireQuotedStashItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) computer_bindings: Option<ComputerBindings>,
    pub(crate) updated_at: u64,
}

#[derive(Debug, Default)]
pub(crate) struct DraftsStore {
    pub(crate) sessions: BTreeMap<String, StoredSessionDraft>,
    pub(crate) existed: bool,
}

pub(crate) fn validate_profile_path(profile: &Path) -> Result<(), &'static str> {
    let raw = profile.as_os_str();
    if raw.is_empty()
        || !profile.is_absolute()
        || profile.to_str().is_some_and(|s| s.contains('\0'))
    {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

pub(crate) fn probe_profile_dir(profile: &Path) -> Result<Option<Metadata>, &'static str> {
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
            Ok(Some(meta))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(REQUEST_FAILED),
    }
}

pub(crate) fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err(REQUEST_FAILED);
    }
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty()
            || *seg == "."
            || *seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
        {
            return Err(REQUEST_FAILED);
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(REQUEST_FAILED);
                }
                if !is_last && !meta.is_dir() {
                    return Err(REQUEST_FAILED);
                }
                if is_last {
                    return Ok(Some((current, meta)));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(REQUEST_FAILED),
        }
    }
    Ok(None)
}

pub(crate) fn read_safe_json_rel(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    let bytes = read_safe_regular_file(&path, &meta, max_bytes, false)?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| REQUEST_FAILED)?;
    Ok(Some(value))
}

/// Reads and strictly validates `<profile>/composer-drafts.json`.
///
/// Missing file returns an empty store (`existed: false`). Any symlink,
/// reparse point, hardlink (`nlink != 1`), non-regular file, size overflow,
/// corrupt JSON, invalid entry, or sensitive stored text returns
/// `Err("request_failed")`.
pub(crate) fn read_store(profile: &Path) -> Result<DraftsStore, &'static str> {
    if probe_profile_dir(profile)?.is_none() {
        return Err(REQUEST_FAILED);
    }

    let file_path = profile.join(DRAFTS_FILE_NAME);
    let lmeta = match fs::symlink_metadata(&file_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Ok(DraftsStore {
                sessions: BTreeMap::new(),
                existed: false,
            });
        }
        Err(_) => return Err(REQUEST_FAILED),
    };

    let bytes = read_safe_regular_file(&file_path, &lmeta, MAX_STORE_FILE_BYTES, true)?;
    let raw: Value = serde_json::from_slice(&bytes).map_err(|_| REQUEST_FAILED)?;
    let sessions = parse_store_value(&raw)?;
    Ok(DraftsStore {
        sessions,
        existed: true,
    })
}

/// Verifies profile directory, `composer-drafts.json`, and `composer-drafts.json.tmp`
/// are safe regular single-link files (or missing) BEFORE any disk mutation.
pub(crate) fn assert_writable_store_paths(profile: &Path) -> Result<(), &'static str> {
    if probe_profile_dir(profile)?.is_none() {
        return Err(REQUEST_FAILED);
    }
    let file_path = profile.join(DRAFTS_FILE_NAME);
    let tmp_path = legacy_temp_path(&file_path);
    assert_safe_regular_or_missing(&file_path)?;
    assert_safe_regular_or_missing(&tmp_path)?;
    Ok(())
}

/// Evicts the oldest sessions (by `updated_at`) other than `keep_session_id`
/// whenever the store exceeds `MAX_STORE_SESSIONS`.
pub(crate) fn prune_store(store: &mut DraftsStore, keep_session_id: Option<&str>) {
    if store.sessions.len() <= MAX_STORE_SESSIONS {
        return;
    }
    let excess = store.sessions.len() - MAX_STORE_SESSIONS;
    let mut removable: Vec<(u64, String)> = store
        .sessions
        .iter()
        .filter(|(key, _)| keep_session_id != Some(key.as_str()))
        .map(|(key, entry)| (entry.updated_at, key.clone()))
        .collect();
    removable.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    for (_, key) in removable.into_iter().take(excess) {
        store.sessions.remove(&key);
    }
}

/// Persists `store` atomically to `<profile>/composer-drafts.json`, or deletes
/// the file when `store.sessions` is empty.
///
/// Pre-commit size overflow returns `Err("text_too_long")` without touching disk.
/// Once disk commit begins, failures return `Err("request_failed")`.
pub(crate) fn write_or_remove_store(
    profile: &Path,
    store: &DraftsStore,
) -> Result<(), &'static str> {
    let file_path = profile.join(DRAFTS_FILE_NAME);

    if store.sessions.is_empty() {
        if !store.existed {
            return Ok(());
        }
        match fs::remove_file(&file_path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(REQUEST_FAILED),
        }
    }

    let mut serialized = serde_json::to_string_pretty(&json!({
        "version": 1,
        "sessions": store.sessions,
    }))
    .map_err(|_| REQUEST_FAILED)?;
    serialized.push('\n');
    if serialized.len() > MAX_STORE_FILE_BYTES {
        return Err(TEXT_TOO_LONG);
    }

    write_file_atomic(&file_path, serialized.as_bytes())
}

/// Safely removes `<profile>/composer-drafts.json` and any stale `.tmp` file
/// after verifying directory and regular single-link ownership. Never touches
/// `<profile>/state/attachments.json` or any attachment blobs.
pub(crate) fn purge_store_files(profile: &Path) -> Result<(), &'static str> {
    validate_profile_path(profile)?;
    if probe_profile_dir(profile)?.is_none() {
        return Err(REQUEST_FAILED);
    }
    let file_path = profile.join(DRAFTS_FILE_NAME);
    let tmp_path = legacy_temp_path(&file_path);
    for candidate in [&file_path, &tmp_path] {
        assert_safe_regular_or_missing(candidate)?;
        match fs::remove_file(candidate) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(REQUEST_FAILED),
        }
    }
    Ok(())
}

fn parse_store_value(raw: &Value) -> Result<BTreeMap<String, StoredSessionDraft>, &'static str> {
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    for key in obj.keys() {
        if key != "version" && key != "sessions" {
            return Err(REQUEST_FAILED);
        }
    }
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let sessions_obj = obj
        .get("sessions")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    if sessions_obj.len() > MAX_STORE_SESSIONS {
        return Err(REQUEST_FAILED);
    }

    let mut out = BTreeMap::new();
    for (session_id, value) in sessions_obj {
        if !is_valid_store_session_id(session_id) {
            return Err(REQUEST_FAILED);
        }
        let entry = validate_stored_entry(value)?;
        out.insert(session_id.clone(), entry);
    }
    Ok(out)
}

fn validate_stored_quote(raw: &Value) -> Result<WireDraftQuote, &'static str> {
    let quote = parse_wire_quote(raw).map_err(|_| REQUEST_FAILED)?;
    if trim_js(&quote.text).is_empty()
        || quote.text.len() > MAX_ITEM_BYTES
        || is_sensitive_text(&quote.text)
    {
        return Err(REQUEST_FAILED);
    }
    Ok(quote)
}

fn validate_stored_entry(raw: &Value) -> Result<StoredSessionDraft, &'static str> {
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "draft"
                | "stash"
                | "quotes"
                | "attachments"
                | "quotedStash"
                | "computerBindings"
                | "updatedAt"
        ) {
            return Err(REQUEST_FAILED);
        }
    }

    let updated_at = obj
        .get("updatedAt")
        .and_then(json_safe_nonneg_u64)
        .ok_or(REQUEST_FAILED)?;

    let mut session_bytes: usize = 0;
    let clean_draft = match obj.get("draft") {
        Some(Value::Null) => None,
        Some(Value::String(text)) => {
            if has_forbidden_control(text)
                || is_slash_command(text)
                || text.len() > MAX_ITEM_BYTES
                || is_sensitive_text(text)
            {
                return Err(REQUEST_FAILED);
            }
            session_bytes += text.len();
            Some(text.clone())
        }
        _ => return Err(REQUEST_FAILED),
    };

    let raw_stash = obj
        .get("stash")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    if raw_stash.len() > MAX_STASH_ITEMS {
        return Err(REQUEST_FAILED);
    }

    let mut clean_stash = Vec::with_capacity(raw_stash.len());
    for item in raw_stash {
        let text = item.as_str().ok_or(REQUEST_FAILED)?;
        if trim_js(text).is_empty()
            || has_forbidden_control(text)
            || is_slash_command(text)
            || text.len() > MAX_ITEM_BYTES
            || is_sensitive_text(text)
        {
            return Err(REQUEST_FAILED);
        }
        session_bytes = session_bytes.saturating_add(text.len());
        if session_bytes > MAX_SESSION_BYTES {
            return Err(REQUEST_FAILED);
        }
        clean_stash.push(text.to_owned());
    }

    let mut clean_quotes = Vec::new();
    if let Some(raw_quotes) = obj.get("quotes") {
        let arr = raw_quotes.as_array().ok_or(REQUEST_FAILED)?;
        if arr.len() > MAX_DRAFT_QUOTES {
            return Err(REQUEST_FAILED);
        }
        let mut seen = HashSet::with_capacity(arr.len());
        for raw_quote in arr {
            let q = validate_stored_quote(raw_quote)?;
            if !seen.insert(q.id.clone()) {
                return Err(REQUEST_FAILED);
            }
            session_bytes = session_bytes.saturating_add(quote_byte_size(&q));
            if session_bytes > MAX_SESSION_BYTES {
                return Err(REQUEST_FAILED);
            }
            clean_quotes.push(q);
        }
    }

    let mut clean_attachments = Vec::new();
    if let Some(raw_attachments) = obj.get("attachments") {
        let arr = raw_attachments.as_array().ok_or(REQUEST_FAILED)?;
        if arr.len() > MAX_DRAFT_ATTACHMENTS {
            return Err(REQUEST_FAILED);
        }
        let mut seen = HashSet::with_capacity(arr.len());
        for raw_att in arr {
            let att = parse_wire_attachment(raw_att).map_err(|_| REQUEST_FAILED)?;
            if is_sensitive_text(&att.name) || !seen.insert(att.id.clone()) {
                return Err(REQUEST_FAILED);
            }
            session_bytes = session_bytes.saturating_add(attachment_byte_size(&att));
            if session_bytes > MAX_SESSION_BYTES {
                return Err(REQUEST_FAILED);
            }
            clean_attachments.push(att);
        }
    }

    let mut clean_quoted_stash = Vec::new();
    if let Some(raw_quoted_stash) = obj.get("quotedStash") {
        let arr = raw_quoted_stash.as_array().ok_or(REQUEST_FAILED)?;
        if clean_stash.len().saturating_add(arr.len()) > MAX_STASH_ITEMS {
            return Err(REQUEST_FAILED);
        }
        for raw_item in arr {
            let parsed = parse_wire_quoted_stash_item(raw_item).map_err(|_| REQUEST_FAILED)?;
            if parsed.quotes.is_empty() || parsed.quotes.len() > MAX_DRAFT_QUOTES {
                return Err(REQUEST_FAILED);
            }
            if !trim_js(&parsed.text).is_empty()
                && (is_slash_command(&parsed.text)
                    || parsed.text.len() > MAX_ITEM_BYTES
                    || is_sensitive_text(&parsed.text))
            {
                return Err(REQUEST_FAILED);
            }
            session_bytes = session_bytes.saturating_add(parsed.text.len());
            if session_bytes > MAX_SESSION_BYTES {
                return Err(REQUEST_FAILED);
            }
            let mut seen = HashSet::with_capacity(parsed.quotes.len());
            let mut validated_quotes = Vec::with_capacity(parsed.quotes.len());
            for q in parsed.quotes {
                if trim_js(&q.text).is_empty()
                    || q.text.len() > MAX_ITEM_BYTES
                    || is_sensitive_text(&q.text)
                    || !seen.insert(q.id.clone())
                {
                    return Err(REQUEST_FAILED);
                }
                session_bytes = session_bytes.saturating_add(quote_byte_size(&q));
                if session_bytes > MAX_SESSION_BYTES {
                    return Err(REQUEST_FAILED);
                }
                validated_quotes.push(q);
            }
            clean_quoted_stash.push(WireQuotedStashItem {
                text: parsed.text,
                quotes: validated_quotes,
            });
        }
    }

    let computer_bindings = computer_bindings_for_value(
        obj.get("computerBindings"),
        clean_draft.as_deref(),
        &clean_stash,
        &clean_quoted_stash,
        REQUEST_FAILED,
    )?;

    Ok(StoredSessionDraft {
        draft: clean_draft,
        stash: clean_stash,
        quotes: clean_quotes,
        attachments: clean_attachments,
        quoted_stash: clean_quoted_stash,
        computer_bindings,
        updated_at,
    })
}

pub(crate) fn json_safe_nonneg_u64(value: &Value) -> Option<u64> {
    let num = value.as_number()?;
    if let Some(u) = num.as_u64() {
        return (u <= MAX_SAFE_INT).then_some(u);
    }
    if let Some(i) = num.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_SAFE_INT).then_some(i as u64);
    }
    let f = num.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INT as f64 {
        Some(f as u64)
    } else {
        None
    }
}

fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn is_regular_single_link_meta(meta: &Metadata, require_single_link: bool) -> bool {
    if is_symlink_or_reparse(meta) || !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    if require_single_link {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return false;
        }
    }
    let _ = require_single_link;
    true
}

#[cfg(windows)]
fn windows_handle_nlink(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is a valid open handle and `info` is writable stack storage.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) } != 0;
    ok.then_some(info.nNumberOfLinks)
}

#[cfg(windows)]
fn windows_path_nlink(path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    for access in [FILE_READ_ATTRIBUTES, 0u32] {
        // SAFETY: `wide` is NUL-terminated UTF-16; handle is checked before wrapping.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                share,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if raw != INVALID_HANDLE_VALUE {
            // SAFETY: `raw` is a fresh valid handle owned by `OwnedHandle`.
            let owned = unsafe { OwnedHandle::from_raw_handle(raw) };
            return windows_handle_nlink(owned.as_raw_handle());
        }
    }
    None
}

pub(crate) fn assert_safe_regular_or_missing(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !is_regular_single_link_meta(&meta, true) {
                return Err(REQUEST_FAILED);
            }
            #[cfg(windows)]
            if windows_path_nlink(path) != Some(1) {
                return Err(REQUEST_FAILED);
            }
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}

fn read_safe_regular_file(
    path: &Path,
    lmeta: &Metadata,
    max_bytes: usize,
    require_single_link: bool,
) -> Result<Vec<u8>, &'static str> {
    if !is_regular_single_link_meta(lmeta, require_single_link) || lmeta.len() > max_bytes as u64 {
        return Err(REQUEST_FAILED);
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    let file = opts.open(path).map_err(|_| REQUEST_FAILED)?;
    let opened = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_meta(&opened, require_single_link) || opened.len() > max_bytes as u64
    {
        return Err(REQUEST_FAILED);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.dev() != lmeta.dev() || opened.ino() != lmeta.ino() {
            return Err(REQUEST_FAILED);
        }
    }
    #[cfg(windows)]
    if require_single_link {
        use std::os::windows::io::AsRawHandle;
        if windows_handle_nlink(file.as_raw_handle()) != Some(1) {
            return Err(REQUEST_FAILED);
        }
    }

    let mut buf = Vec::with_capacity((opened.len() as usize).min(max_bytes));
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| REQUEST_FAILED)?;
    if buf.len() > max_bytes {
        return Err(REQUEST_FAILED);
    }
    Ok(buf)
}

fn legacy_temp_path(target: &Path) -> PathBuf {
    let mut os = target.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

pub(crate) fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let (tmp_path, mut file) = open_unique_temp_file(target)?;
    let write_res = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| REQUEST_FAILED);
    drop(file);

    let rename_res = write_res.and_then(|()| rename_with_retries(&tmp_path, target));
    if rename_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    rename_res
}

fn open_unique_temp_file(target: &Path) -> Result<(PathBuf, File), &'static str> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = target.with_file_name(format!(
        ".kettu-drafts-{}-{start:x}-{id:x}.tmp",
        std::process::id()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(&tmp)
        .map(|file| (tmp, file))
        .map_err(|_| REQUEST_FAILED)
}

fn is_transient_rename_error(err: &io::Error) -> bool {
    #[cfg(windows)]
    {
        if matches!(
            err.raw_os_error(),
            Some(5 | 16 | 32 | 33 | 108 | 170 | 1314 | 1920)
        ) {
            return true;
        }
    }
    matches!(
        err.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ResourceBusy
    )
}

fn rename_with_retries(from: &Path, to: &Path) -> Result<(), &'static str> {
    for attempt in 0..=RENAME_RETRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                if !is_transient_rename_error(&err) || attempt >= RENAME_RETRIES {
                    return Err(REQUEST_FAILED);
                }
                #[cfg(windows)]
                if fs::symlink_metadata(to).is_ok_and(|meta| meta.is_dir()) {
                    return Err(REQUEST_FAILED);
                }
                let wait = RENAME_RETRY_BASE.saturating_mul(attempt + 1);
                thread::sleep(wait);
            }
        }
    }
    Err(REQUEST_FAILED)
}
