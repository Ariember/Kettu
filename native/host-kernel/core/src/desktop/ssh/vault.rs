//! Managed SSH Servers vault reader, writer, validator, CSV parser, and wire projector.
//!
//! Mirrors `native/desktop/preview/live-ssh.ts`, `native/desktop/preview/live-ssh-trust.ts`,
//! `src/host-services/ssh-vault.ts`, `src/host-services/ssh-audit.ts`, and
//! `src/shared/ssh-vault.ts`.
//!
//! Invariants:
//! - Cold reads never decrypt `ssh-secrets.json`, never return secret material or raw key paths,
//!   and never create/modify/quarantine files.
//! - Refuses symlinks, Windows reparse points, hardlinks (`nlink != 1`), and non-regular store
//!   files (and their `.tmp` siblings).
//! - Fails closed with precise domain errors on corrupt, newer-version, or unreadable files before
//!   any mutation so existing data is never overwritten or lost.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::alphabet::STANDARD as BASE64_ALPHABET;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use regex::Regex;
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::transport::transfer::format_host_key_fingerprint;

pub(crate) const OPERATION_RESTRICTED: &str = "operation_restricted";
pub(crate) const REQUEST_FAILED: &str = "request_failed";
pub(crate) const INVALID_REQUEST: &str = "invalid_request";
pub(crate) const UNSUPPORTED_VERSION: &str = "unsupported_version";
pub(crate) const CONFLICT: &str = "conflict";

pub(crate) const VAULT_FILE: &str = "ssh-servers.json";
pub(crate) const SECRETS_FILE: &str = "ssh-secrets.json";
const AUDIT_FILE: &str = "ssh-audit.jsonl";
const AUDIT_ROTATED_FILE: &str = "ssh-audit.jsonl.1";
const KNOWN_HOSTS_FILE: &str = "ssh-known-hosts";

const MAX_VAULT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SEALED_CHARS: usize = 32 * 1024 * 1024;
pub(crate) const MAX_SECRETS_FILE_BYTES: u64 = 34 * 1024 * 1024;
const MAX_AUDIT_FILE_BYTES: u64 = 12 * 1024 * 1024;

const AUDIT_RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_AUDIT_RETURN: usize = 200;
const MAX_AUDIT_SERVERS: usize = 16;
pub(crate) const MAX_ID_CHARS: usize = 128;
pub(crate) const MAX_SSH_ALIAS_CHARS: usize = 64;
const MAX_SSH_SERVER_NAME_CHARS: usize = 40;
pub(crate) const MAX_NOTE_CHARS: usize = 240;
pub(crate) const MAX_MANAGED_SSH_SERVERS: usize = 500;
pub(crate) const MAX_SSH_CREDENTIALS: usize = 100;
const MAX_SSH_JUMP_HOPS: usize = 3;
const MAX_AGENT_PUBLIC_KEY_CHARS: usize = 16_384;
const MAX_RAW_SSH_ERROR_CHARS: usize = 1024;
const MAX_DIAGNOSTIC_CHARS: usize = 512;
const MAX_PUBLIC_KEY_B64_CHARS: usize = 16_384;
pub(crate) const MAX_SAFE_REVISION: u64 = 9_007_199_254_740_991;

const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);

const AUDIT_ACTIONS: &[&str] = &[
    "grant",
    "revoke",
    "read_file",
    "exec",
    "list_ports",
    "port_forward",
    "blocked",
];

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// Parsed contents of `<profile>/ssh-servers.json` preserving schema v1 and tombstones.
#[derive(Clone, Debug)]
pub(crate) struct VaultDocument {
    pub(crate) enabled: bool,
    pub(crate) config_sign_in_migrated: bool,
    pub(crate) servers: Vec<Value>,
    pub(crate) credentials: Vec<Value>,
}

impl VaultDocument {
    pub(crate) fn active_server_count(&self) -> usize {
        self.servers
            .iter()
            .filter_map(Value::as_object)
            .filter(|obj| is_valid_stored_server(obj) && !is_deleted(obj))
            .count()
    }

    pub(crate) fn active_credential_count(&self) -> usize {
        self.credentials
            .iter()
            .filter_map(Value::as_object)
            .filter(|obj| is_valid_stored_credential(obj) && !is_deleted(obj))
            .count()
    }
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

pub(crate) fn generate_uuid_v4() -> Result<String, &'static str> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| REQUEST_FAILED)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    ))
}

/// Reads a cold `WireSshSnapshot` from `<profile>` without decrypting `ssh-secrets.json`,
/// touching `~/.ssh`, or writing to disk.
pub fn read_snapshot(
    profile: &Path,
    login_details: bool,
    revision: u64,
) -> Result<Value, &'static str> {
    let can_encrypt = cfg!(windows);
    read_snapshot_with_env(profile, login_details, now_ms(), can_encrypt, revision)
}

pub(crate) fn read_snapshot_with_env(
    profile: &Path,
    login_details: bool,
    now_ms_val: i64,
    can_encrypt: bool,
    revision: u64,
) -> Result<Value, &'static str> {
    if revision == 0 {
        return Err(INVALID_REQUEST);
    }
    if revision > MAX_SAFE_REVISION {
        return Err(CONFLICT);
    }
    check_all_store_paths(profile)?;

    let doc = read_vault_document(profile)?;
    let (encrypted_secrets, plain_text_secrets) =
        check_secrets_metadata(&profile.join(SECRETS_FILE), can_encrypt)?;
    project_snapshot_from_doc(
        profile,
        &doc,
        login_details,
        now_ms_val,
        encrypted_secrets,
        plain_text_secrets,
        revision,
    )
}

pub(crate) fn project_snapshot_from_doc(
    profile: &Path,
    doc: &VaultDocument,
    login_details: bool,
    now_ms_val: i64,
    encrypted_secrets: bool,
    plain_text_secrets: bool,
    revision: u64,
) -> Result<Value, &'static str> {
    let audit = read_audit_entries(profile, now_ms_val)?;

    let mut active_credentials: Vec<&Map<String, Value>> = Vec::new();
    let mut cred_names: HashMap<&str, &str> = HashMap::new();
    for entry in &doc.credentials {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if !is_valid_stored_credential(obj) || is_deleted(obj) {
            continue;
        }
        if let (Some(id), Some(name)) = (
            obj.get("id").and_then(Value::as_str),
            obj.get("name").and_then(Value::as_str),
        ) {
            cred_names.insert(id, name);
            active_credentials.push(obj);
        }
    }

    let mut servers = Vec::new();
    for entry in &doc.servers {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if !is_valid_stored_server(obj) || is_deleted(obj) {
            continue;
        }
        servers.push(project_server(obj, &cred_names));
    }

    let credentials: Vec<Value> = active_credentials
        .into_iter()
        .map(|cred| project_credential(cred, login_details))
        .collect();

    Ok(json!({
        "revision": revision,
        "enabled": doc.enabled,
        "encryptedSecrets": encrypted_secrets,
        "plainTextSecrets": plain_text_secrets,
        "servers": servers,
        "credentials": credentials,
        "audit": audit,
        "leases": [],
        "forwards": [],
        "activeLeases": 0,
        "activeForwards": 0,
    }))
}

pub(crate) fn check_all_store_paths(profile: &Path) -> Result<(), &'static str> {
    check_profile_dir(profile)?;
    for name in [
        VAULT_FILE,
        SECRETS_FILE,
        AUDIT_FILE,
        AUDIT_ROTATED_FILE,
        KNOWN_HOSTS_FILE,
    ] {
        let file = profile.join(name);
        check_regular_file_or_missing(&file)?;
        let mut tmp = file.into_os_string();
        tmp.push(".tmp");
        check_regular_file_or_missing(Path::new(&tmp))?;
    }
    Ok(())
}

pub(crate) fn ensure_private_profile_dir(profile: &Path) -> Result<(), &'static str> {
    check_all_store_paths(profile)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(profile, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn check_profile_dir(profile: &Path) -> Result<(), &'static str> {
    let Some(raw) = profile.to_str() else {
        return Err(OPERATION_RESTRICTED);
    };
    if raw.trim().is_empty() || raw.contains('\0') || !profile.is_absolute() {
        return Err(OPERATION_RESTRICTED);
    }
    let meta = fs::symlink_metadata(profile).map_err(|_| OPERATION_RESTRICTED)?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

fn check_regular_file_or_missing(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            #[cfg(windows)]
            if windows_path_nlink(path) != Some(1) {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => Err(OPERATION_RESTRICTED),
        Err(_) => Err(REQUEST_FAILED),
    }
}

pub(crate) fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub(crate) fn is_regular_single_link_file(meta: &Metadata) -> bool {
    if is_symlink_or_reparse(meta) || !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return false;
        }
    }
    true
}

#[cfg(windows)]
pub(crate) fn windows_handle_nlink(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is a valid open handle and `info` is writable stack storage.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) } != 0;
    ok.then_some(info.nNumberOfLinks)
}

#[cfg(windows)]
pub(crate) fn windows_path_nlink(path: &Path) -> Option<u32> {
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
        // SAFETY: `wide` is NUL-terminated UTF-16; return handle is validated before wrapping.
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

pub(crate) fn open_regular_readonly(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

pub(crate) fn read_checked_file(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            return Err(OPERATION_RESTRICTED);
        }
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) {
        return Err(OPERATION_RESTRICTED);
    }
    if lmeta.len() > max_bytes {
        return Err(REQUEST_FAILED);
    }
    let file = match open_regular_readonly(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => return Err(OPERATION_RESTRICTED),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            return Err(OPERATION_RESTRICTED);
        }
        Err(_) => return Err(REQUEST_FAILED),
    };
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) {
        return Err(OPERATION_RESTRICTED);
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if windows_handle_nlink(file.as_raw_handle()) != Some(1) {
            return Err(OPERATION_RESTRICTED);
        }
    }
    if fmeta.len() > max_bytes {
        return Err(REQUEST_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(max_bytes) as usize);
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > max_bytes {
        return Err(REQUEST_FAILED);
    }
    Ok(Some(bytes))
}

/// Atomically writes `bytes` to `target` using a unique sibling temporary file (`0600` on Unix),
/// `sync_all`, and Windows-safe retry rename.
pub(crate) fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let Some(parent) = target.parent() else {
        return Err(REQUEST_FAILED);
    };
    if parent.as_os_str().is_empty() {
        return Err(REQUEST_FAILED);
    }
    let parent_meta = fs::symlink_metadata(parent).map_err(|_| REQUEST_FAILED)?;
    if is_symlink_or_reparse(&parent_meta) || !parent_meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }

    // Refuse symlinks, reparse points, hardlinks, or directories at target or `<target>.tmp`.
    check_writable_regular_or_missing(target)?;
    let mut legacy_tmp_os = target.as_os_str().to_os_string();
    legacy_tmp_os.push(".tmp");
    let legacy_tmp = PathBuf::from(legacy_tmp_os);
    check_writable_regular_or_missing(&legacy_tmp)?;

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

fn check_writable_regular_or_missing(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            #[cfg(windows)]
            if windows_path_nlink(path) != Some(1) {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}

fn open_unique_temp_file(target: &Path) -> Result<(PathBuf, File), &'static str> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = target.with_file_name(format!(
        ".kettu-ssh-{}-{start:x}-{id:x}.tmp",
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
        io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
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

pub(crate) fn read_vault_document(profile: &Path) -> Result<VaultDocument, &'static str> {
    let path = profile.join(VAULT_FILE);
    let Some(bytes) = read_checked_file(&path, MAX_VAULT_BYTES)? else {
        return Ok(VaultDocument {
            enabled: false,
            config_sign_in_migrated: true,
            servers: Vec::new(),
            credentials: Vec::new(),
        });
    };
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let raw: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    match json_i64_opt(obj.get("version")) {
        Some(1) => {}
        Some(v) if v > 1 => return Err(UNSUPPORTED_VERSION),
        _ => return Err(REQUEST_FAILED),
    }
    let enabled = obj
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or(REQUEST_FAILED)?;
    let config_sign_in_migrated = obj
        .get("configSignInMigrated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let servers = obj
        .get("servers")
        .and_then(Value::as_array)
        .cloned()
        .ok_or(REQUEST_FAILED)?;
    let credentials = obj
        .get("credentials")
        .and_then(Value::as_array)
        .cloned()
        .ok_or(REQUEST_FAILED)?;
    Ok(VaultDocument {
        enabled,
        config_sign_in_migrated,
        servers,
        credentials,
    })
}

pub(crate) fn write_vault_document(
    profile: &Path,
    doc: &VaultDocument,
) -> Result<(), &'static str> {
    ensure_private_profile_dir(profile)?;
    let mut obj = Map::new();
    obj.insert("version".to_owned(), Value::from(1));
    obj.insert("enabled".to_owned(), Value::Bool(doc.enabled));
    if doc.config_sign_in_migrated {
        obj.insert("configSignInMigrated".to_owned(), Value::Bool(true));
    }
    obj.insert("servers".to_owned(), Value::Array(doc.servers.clone()));
    obj.insert(
        "credentials".to_owned(),
        Value::Array(doc.credentials.clone()),
    );
    let mut serialized =
        serde_json::to_string_pretty(&Value::Object(obj)).map_err(|_| REQUEST_FAILED)?;
    serialized.push('\n');
    write_file_atomic(&profile.join(VAULT_FILE), serialized.as_bytes())
}

pub(crate) fn check_secrets_metadata(
    path: &Path,
    can_encrypt: bool,
) -> Result<(bool, bool), &'static str> {
    let Some(bytes) = read_checked_file(path, MAX_SECRETS_FILE_BYTES)? else {
        return Ok((can_encrypt, !can_encrypt));
    };
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let raw: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    let obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    match json_i64_opt(obj.get("version")) {
        Some(1) => {}
        Some(v) if v > 1 => return Err(UNSUPPORTED_VERSION),
        _ => return Err(REQUEST_FAILED),
    }
    let encrypted = obj
        .get("encrypted")
        .and_then(Value::as_bool)
        .ok_or(REQUEST_FAILED)?;
    let plain_text = obj
        .get("plainText")
        .and_then(Value::as_bool)
        .ok_or(REQUEST_FAILED)?;
    let payload = obj.get("payload").ok_or(REQUEST_FAILED)?;
    if encrypted {
        if !can_encrypt {
            return Err(OPERATION_RESTRICTED);
        }
        let sealed = payload.as_str().ok_or(REQUEST_FAILED)?;
        if sealed.len() > MAX_SEALED_CHARS {
            return Err(REQUEST_FAILED);
        }
        Ok((can_encrypt, plain_text))
    } else {
        if !payload.is_object() {
            return Err(REQUEST_FAILED);
        }
        Ok((can_encrypt, true))
    }
}

fn read_audit_entries(profile: &Path, now_ms_val: i64) -> Result<Vec<Value>, &'static str> {
    let cutoff = now_ms_val.saturating_sub(AUDIT_RETENTION_MS);
    let mut all_records: Vec<Value> = Vec::new();
    for name in [AUDIT_ROTATED_FILE, AUDIT_FILE] {
        let path = profile.join(name);
        let Some(bytes) = read_checked_file(&path, MAX_AUDIT_FILE_BYTES)? else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        for line in text.split('\n') {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if let Some(projected) = project_audit_entry(&parsed, cutoff) {
                all_records.push(projected);
            }
        }
    }
    let mut out = Vec::with_capacity(all_records.len().min(MAX_AUDIT_RETURN));
    for record in all_records.into_iter().rev().take(MAX_AUDIT_RETURN) {
        out.push(record);
    }
    Ok(out)
}

fn project_audit_entry(raw: &Value, cutoff: i64) -> Option<Value> {
    let obj = raw.as_object()?;
    let id = obj.get("id")?.as_str()?;
    if id.is_empty() || utf16_len(id) > MAX_ID_CHARS {
        return None;
    }
    let ts_val = obj.get("timestamp")?;
    let ts = json_finite_f64(ts_val)?;
    if ts < cutoff as f64 {
        return None;
    }
    let action = obj.get("action")?.as_str()?;
    if !AUDIT_ACTIONS.contains(&action) {
        return None;
    }
    let raw_servers = obj.get("servers")?.as_array()?;
    let ok = obj.get("ok")?.as_bool()?;

    let servers: Vec<Value> = raw_servers
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty() && utf16_len(s) <= MAX_SSH_ALIAS_CHARS)
        .take(MAX_AUDIT_SERVERS)
        .map(|s| Value::String(s.to_owned()))
        .collect();

    Some(json!({
        "id": id,
        "timestamp": ts_val.clone(),
        "action": action,
        "servers": servers,
        "ok": ok,
    }))
}

pub(crate) fn is_deleted(obj: &Map<String, Value>) -> bool {
    match obj.get("deletedAt") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0 && !v.is_nan()),
        Some(_) => true,
    }
}

pub(crate) fn server_sign_in_mode(obj: &Map<String, Value>) -> &'static str {
    match obj.get("signIn").and_then(Value::as_str) {
        Some("ssh_config") => "ssh_config",
        _ => "credential",
    }
}

pub(crate) fn is_config_ssh_server(obj: &Map<String, Value>) -> bool {
    obj.get("source").and_then(Value::as_str) == Some("ssh_config")
        || obj.get("signIn").and_then(Value::as_str) == Some("ssh_config")
}

pub(crate) fn credential_may_store_secret(obj: &Map<String, Value>) -> bool {
    match obj.get("authType").and_then(Value::as_str) {
        Some("managed_key" | "managed_password") => true,
        Some("key_file") => obj.get("hasPassphrase").and_then(Value::as_bool) == Some(true),
        _ => false,
    }
}

pub(crate) fn is_valid_stored_server(obj: &Map<String, Value>) -> bool {
    let has_str = |k: &str| obj.get(k).and_then(Value::as_str).is_some();
    let opt_str = |k: &str| match obj.get(k) {
        None => true,
        Some(Value::String(_)) => true,
        _ => false,
    };
    let tier_ok = matches!(
        obj.get("tier").and_then(Value::as_str),
        Some("standard" | "production")
    );
    let issue_ok = match obj.get("syncCredentialIssue") {
        None => true,
        Some(Value::String(s)) => matches!(s.as_str(), "waiting_credential" | "source_conflict"),
        _ => false,
    };
    has_str("id")
        && has_str("alias")
        && has_str("host")
        && obj.get("port").and_then(json_finite_f64).is_some()
        && has_str("username")
        && obj.get("groups").and_then(Value::as_array).is_some()
        && tier_ok
        && has_str("note")
        && opt_str("name")
        && opt_str("configFile")
        && issue_ok
        && obj.get("updatedAt").and_then(json_finite_f64).is_some()
}

pub(crate) fn is_valid_stored_credential(obj: &Map<String, Value>) -> bool {
    if obj.get("id").and_then(Value::as_str).is_none()
        || obj.get("name").and_then(Value::as_str).is_none()
        || obj.get("updatedAt").and_then(json_finite_f64).is_none()
    {
        return false;
    }
    match obj.get("authType").and_then(Value::as_str) {
        Some("managed_key" | "managed_password" | "key_file") => true,
        Some("ssh_agent") => {
            let provider_ok = match obj.get("agentProvider") {
                None => true,
                Some(Value::String(s)) => matches!(s.as_str(), "1password" | "system" | "custom"),
                _ => false,
            };
            let socket_ok = match obj.get("agentSocketPath") {
                None => true,
                Some(Value::String(s)) => is_ssh_agent_socket_path(s),
                _ => false,
            };
            let key_ok = match obj.get("agentPublicKey") {
                None => true,
                Some(Value::String(s)) => utf16_len(s) <= MAX_AGENT_PUBLIC_KEY_CHARS,
                _ => false,
            };
            provider_ok && socket_ok && key_ok
        }
        _ => false,
    }
}

pub(crate) fn is_ssh_agent_socket_path(path: &str) -> bool {
    if path.is_empty() || utf16_len(path) > 4096 || path.contains(['\0', '\r', '\n']) {
        return false;
    }
    if cfg!(windows) {
        windows_agent_pipe_re().is_match(path)
    } else {
        path.starts_with('/') || path.starts_with("~/")
    }
}

pub(crate) fn normalize_ssh_agent_socket_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return trimmed[1..trimmed.len() - 1].trim().to_owned();
    }
    trimmed.to_owned()
}

fn windows_agent_pipe_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^[/\\][/\\]\.[/\\]pipe[/\\][^/\\]+$")
            .expect("valid windows agent pipe regex")
    })
}

pub(crate) fn validate_ssh_alias(alias: &str) -> Option<&'static str> {
    if alias.is_empty() {
        return Some("empty");
    }
    let all_allowed = alias
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !all_allowed {
        if alias.chars().any(|c| (c as u32) > 0x7f) {
            return Some("nonAscii");
        }
        let allowed_with_ws = alias.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') || c.is_whitespace()
        });
        if alias.chars().any(char::is_whitespace) && allowed_with_ws {
            return Some("whitespace");
        }
        return Some("invalidChars");
    }
    if !alias.as_bytes()[0].is_ascii_alphanumeric() {
        return Some("invalidStart");
    }
    if alias.len() > MAX_SSH_ALIAS_CHARS {
        return Some("tooLong");
    }
    None
}

pub(crate) fn is_valid_ssh_alias(alias: &str) -> bool {
    validate_ssh_alias(alias).is_none()
}

pub(crate) fn is_valid_ssh_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('-') {
        return false;
    }
    if host.contains(':') {
        let addr_part = if let Some((addr, zone)) = host.split_once('%') {
            let zone_ok = !zone.is_empty()
                && zone.len() <= 64
                && zone.as_bytes()[0].is_ascii_alphanumeric()
                && zone
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
            if !zone_ok {
                return false;
            }
            addr
        } else {
            host
        };
        return Ipv6Addr::from_str(addr_part).is_ok();
    }
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn is_valid_ssh_username(username: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^[\p{L}\p{N}._][\p{L}\p{N}\p{M}._-]{0,63}$").expect("valid username regex")
    });
    !username.starts_with('-')
        && re.is_match(username)
        && !username.chars().any(is_invisible_name_char)
}

pub(crate) fn is_valid_ssh_port(port: i64) -> bool {
    (1..=65_535).contains(&port)
}

pub(crate) fn normalize_ssh_groups(groups: &[String]) -> Vec<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^[\p{L}\p{N}._-][\p{L}\p{N}\p{M}._-]{0,47}$").expect("valid group regex")
    });
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in groups {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !re.is_match(trimmed) {
            continue;
        }
        let key = trimmed.to_lowercase();
        if seen.insert(key) {
            out.push(trimmed.to_owned());
            if out.len() >= 16 {
                break;
            }
        }
    }
    out
}

pub(crate) fn generate_ssh_server_alias(
    host: &str,
    taken_lower: &HashSet<String>,
    port: u16,
) -> String {
    let address = if port == 22 {
        host.trim().to_owned()
    } else {
        format!("{}-{port}", host.trim())
    };
    let unbracketed = address
        .strip_prefix('[')
        .unwrap_or(&address)
        .strip_suffix(']')
        .unwrap_or(&address);

    // Replace runs of disallowed chars with a single `-`.
    let mut replaced = String::new();
    let mut in_dash = false;
    for ch in unbracketed.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            replaced.push(ch);
            in_dash = false;
        } else if !in_dash {
            replaced.push('-');
            in_dash = true;
        }
    }
    let trimmed_start = replaced.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let mut base: String = trimmed_start
        .chars()
        .take(MAX_SSH_ALIAS_CHARS - 4)
        .collect();
    if base.is_empty() {
        base = "server".to_owned();
    }
    if !taken_lower.contains(&base.to_ascii_lowercase()) {
        return base;
    }
    for n in 2..10_000u32 {
        let candidate = format!("{base}-{n}");
        if !taken_lower.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    format!("{base}-{}", now_ms())
}

pub(crate) fn find_duplicate_ssh_server(
    servers: &[Value],
    host: &str,
    port: u16,
    username: &str,
    except_id: Option<&str>,
) -> bool {
    let host_lower = host.trim().to_ascii_lowercase();
    let user = username.trim();
    servers.iter().filter_map(Value::as_object).any(|s| {
        !is_deleted(s)
            && s.get("id").and_then(Value::as_str) != except_id
            && s.get("host")
                .and_then(Value::as_str)
                .is_some_and(|h| h.to_ascii_lowercase() == host_lower)
            && json_i64_opt(s.get("port")) == Some(i64::from(port))
            && s.get("username").and_then(Value::as_str) == Some(user)
    })
}

pub(crate) fn find_ssh_server_name_conflict(
    servers: &[Value],
    name: &str,
    except_id: Option<&str>,
) -> bool {
    let key = normalize_ssh_server_name(name).to_lowercase();
    if key.is_empty() {
        return false;
    }
    servers.iter().filter_map(Value::as_object).any(|s| {
        if is_deleted(s) || s.get("id").and_then(Value::as_str) == except_id {
            return false;
        }
        let alias_match = s
            .get("alias")
            .and_then(Value::as_str)
            .is_some_and(|a| a.to_lowercase() == key);
        let name_match = s
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| normalize_ssh_server_name(n).to_lowercase() == key);
        alias_match || name_match
    })
}

pub(crate) fn validate_jump_chain(
    servers: &[Value],
    server_id: Option<&str>,
    jump_server_id: &str,
) -> Result<(), &'static str> {
    if jump_server_id.is_empty() {
        return Ok(());
    }
    if server_id == Some(jump_server_id) {
        return Err(INVALID_REQUEST);
    }
    let by_id: HashMap<&str, &Map<String, Value>> = servers
        .iter()
        .filter_map(Value::as_object)
        .filter(|s| !is_deleted(s))
        .filter_map(|s| Some((s.get("id")?.as_str()?, s)))
        .collect();
    if !by_id.contains_key(jump_server_id) {
        return Err(INVALID_REQUEST);
    }
    let mut visited: HashSet<&str> = HashSet::new();
    if let Some(id) = server_id {
        visited.insert(id);
    }
    let mut current: Option<&str> = Some(jump_server_id);
    let mut hops = 0usize;
    while let Some(id) = current {
        if !visited.insert(id) {
            return Err(INVALID_REQUEST);
        }
        hops += 1;
        if hops > MAX_SSH_JUMP_HOPS {
            return Err(INVALID_REQUEST);
        }
        current = by_id
            .get(id)
            .and_then(|s| s.get("jumpServerId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(crate) struct CsvCandidate {
    pub(crate) alias: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    pub(crate) groups: Vec<String>,
    pub(crate) tier: &'static str,
    pub(crate) already_added: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CsvError {
    pub(crate) line: usize,
    pub(crate) code: &'static str,
}

#[derive(Clone, Debug)]
pub(crate) struct CsvParseResult {
    pub(crate) candidates: Vec<CsvCandidate>,
    pub(crate) errors: Vec<CsvError>,
}

/// Parses multi-line CSV / quick-paste batches (`parseSshCsvBatch` in `src/shared/ssh-vault.ts`).
pub(crate) fn parse_ssh_csv_batch(
    text: &str,
    existing_aliases_lower: &HashSet<String>,
) -> CsvParseResult {
    let mut candidates = Vec::new();
    let mut errors = Vec::new();
    let mut seen = HashSet::new();

    for (idx, raw_line) in text.replace('\r', "").split('\n').enumerate() {
        let raw = raw_line.trim();
        if raw.is_empty() || raw.starts_with('#') {
            continue;
        }
        let line_no = idx + 1;
        let cols: Vec<&str> = raw.split(',').map(str::trim).collect();

        let (alias, endpoint, group_col, tier_col) = if cols.len() == 1 {
            let ep = cols[0];
            let host_port = match ep.find('@') {
                Some(at) => &ep[at + 1..],
                None => ep,
            };
            let host_only = match host_port.rfind(':') {
                Some(colon) if colon > 0 => &host_port[..colon],
                _ => host_port,
            };
            let sanitized: String = host_only
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                        c
                    } else {
                        '-'
                    }
                })
                .take(MAX_SSH_ALIAS_CHARS)
                .collect();
            (sanitized, ep, "", "")
        } else {
            (
                cols.first().copied().unwrap_or_default().to_owned(),
                cols.get(1).copied().unwrap_or_default(),
                cols.get(2).copied().unwrap_or_default(),
                cols.get(3).copied().unwrap_or_default(),
            )
        };

        let Some(at) = endpoint.find('@') else {
            errors.push(CsvError {
                line: line_no,
                code: "endpoint",
            });
            continue;
        };
        if at == 0 {
            errors.push(CsvError {
                line: line_no,
                code: "endpoint",
            });
            continue;
        }
        let username = &endpoint[..at];
        let host_port = &endpoint[at + 1..];
        let mut host = host_port;
        let mut port: u16 = 22;
        if let Some(colon) = host_port.rfind(':')
            && colon > 0
            && !host_port.ends_with(']')
        {
            let port_str = &host_port[colon + 1..];
            match port_str.parse::<i64>() {
                Ok(parsed_port) if is_valid_ssh_port(parsed_port) => {
                    host = &host_port[..colon];
                    port = parsed_port as u16;
                }
                _ => {
                    errors.push(CsvError {
                        line: line_no,
                        code: "port",
                    });
                    continue;
                }
            }
        }

        if let Some(alias_err) = validate_ssh_alias(&alias) {
            errors.push(CsvError {
                line: line_no,
                code: alias_err,
            });
            continue;
        }
        if !is_valid_ssh_username(username) {
            errors.push(CsvError {
                line: line_no,
                code: "user",
            });
            continue;
        }
        if !is_valid_ssh_host(host) {
            errors.push(CsvError {
                line: line_no,
                code: "host",
            });
            continue;
        }
        let lower_alias = alias.to_ascii_lowercase();
        if !seen.insert(lower_alias.clone()) {
            errors.push(CsvError {
                line: line_no,
                code: "duplicate",
            });
            continue;
        }
        let tier = if tier_col.eq_ignore_ascii_case("production")
            || tier_col.eq_ignore_ascii_case("prod")
        {
            "production"
        } else {
            "standard"
        };
        let raw_groups: Vec<String> = if group_col.is_empty() {
            Vec::new()
        } else {
            group_col
                .split(|c: char| c == ';' || c == '|' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        };
        let groups = normalize_ssh_groups(&raw_groups);

        candidates.push(CsvCandidate {
            alias,
            host: host.to_owned(),
            port,
            username: username.to_owned(),
            groups,
            tier,
            already_added: existing_aliases_lower.contains(&lower_alias),
        });
    }

    CsvParseResult { candidates, errors }
}

fn project_server(obj: &Map<String, Value>, cred_names: &HashMap<&str, &str>) -> Value {
    let sign_in = server_sign_in_mode(obj);
    let source = match obj.get("source").and_then(Value::as_str) {
        Some("ssh_config") => "ssh_config",
        Some("manual") => "manual",
        _ => {
            if sign_in == "ssh_config" {
                "ssh_config"
            } else {
                "manual"
            }
        }
    };
    let cleaned_name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(normalize_ssh_server_name)
        .filter(|s| !s.is_empty());

    let cred_id = obj.get("credentialId").and_then(Value::as_str);
    let cred_name = cred_id.and_then(|id| cred_names.get(id).copied());

    let trusted = project_trusted_key(obj);
    let host_key_algorithm = trusted
        .as_ref()
        .and_then(|v| v.get("algorithm"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let has_host_key = obj.get("hostKey").is_some_and(|v| !v.is_null());

    let host = obj.get("host").and_then(Value::as_str).unwrap_or_default();
    let port = obj.get("port").cloned().unwrap_or(json!(22));
    let port_u16 = json_i64_opt(obj.get("port")).and_then(|p| u16::try_from(p).ok());
    let review = project_key_review(obj, sign_in, host, port_u16);

    let last_check = obj.get("lastCheck").and_then(Value::as_object);
    let last_error = last_check
        .and_then(|c| c.get("error"))
        .and_then(Value::as_str)
        .and_then(sanitize_diagnostic_text);

    let groups: Vec<Value> = obj
        .get("groups")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| Value::String(s.to_owned()))
                .collect()
        })
        .unwrap_or_default();

    let opt_str = |key: &str| {
        obj.get(key)
            .and_then(Value::as_str)
            .map_or(Value::Null, |s| Value::String(s.to_owned()))
    };
    let check_str = |key: &str| {
        last_check
            .and_then(|c| c.get(key))
            .and_then(Value::as_str)
            .map_or(Value::Null, |s| Value::String(s.to_owned()))
    };
    let check_num = |key: &str| {
        last_check
            .and_then(|c| c.get(key))
            .filter(|v| json_finite_f64(v).is_some())
            .cloned()
            .unwrap_or(Value::Null)
    };

    json!({
        "id": obj.get("id").cloned().unwrap_or(Value::Null),
        "alias": obj.get("alias").cloned().unwrap_or(Value::Null),
        "name": cleaned_name.map_or(Value::Null, Value::String),
        "host": host,
        "port": port,
        "username": obj.get("username").cloned().unwrap_or(Value::Null),
        "groups": groups,
        "tier": obj.get("tier").cloned().unwrap_or(Value::Null),
        "note": obj.get("note").cloned().unwrap_or(Value::Null),
        "signIn": sign_in,
        "source": source,
        "proxyJump": opt_str("proxyJump"),
        "jumpServerId": opt_str("jumpServerId"),
        "credentialId": cred_id.map_or(Value::Null, |s| Value::String(s.to_owned())),
        "syncCredentialIssue": opt_str("syncCredentialIssue"),
        "credentialName": cred_name.map_or(Value::Null, |s| Value::String(s.to_owned())),
        "hasHostKey": has_host_key,
        "hostKeyAlgorithm": host_key_algorithm.map_or(Value::Null, Value::String),
        "trustedKey": trusted.unwrap_or(Value::Null),
        "keyReview": review.unwrap_or(Value::Null),
        "checkStatus": check_str("status"),
        "checkedAt": check_num("checkedAt"),
        "remoteOs": opt_str("remoteOs"),
        "remoteOsLabel": opt_str("remoteOsLabel"),
        "errorCode": check_str("errorCode"),
        "authReason": check_str("authReason"),
        "unreachableCause": check_str("unreachableCause"),
        "lastError": last_error.map_or(Value::Null, Value::String),
        "latencyMs": check_num("latencyMs"),
        "updatedAt": obj.get("updatedAt").cloned().unwrap_or(Value::Null),
    })
}

fn project_credential(obj: &Map<String, Value>, login_details: bool) -> Value {
    let auth_type = obj
        .get("authType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let key_algorithm = obj.get("keyAlgorithm").and_then(Value::as_str);

    let mut out = Map::new();
    if login_details && auth_type == "key_file" {
        if let Some(raw_path) = obj.get("keyFilePath").and_then(Value::as_str)
            && let Some(base) = raw_path.split(['/', '\\']).next_back()
            && !base.is_empty()
            && is_safe_string(base, 255)
        {
            out.insert("keyFileName".to_owned(), Value::String(base.to_owned()));
        }
    }
    if login_details {
        if let Some(fp) = obj.get("keyFingerprint").and_then(Value::as_str)
            && is_valid_host_key_digest(key_algorithm.unwrap_or("key"), fp)
        {
            out.insert("keyFingerprint".to_owned(), Value::String(fp.to_owned()));
        }
    }

    out.insert(
        "id".to_owned(),
        obj.get("id").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "name".to_owned(),
        obj.get("name").cloned().unwrap_or(Value::Null),
    );
    out.insert("authType".to_owned(), Value::String(auth_type.to_owned()));
    out.insert(
        "keyAlgorithm".to_owned(),
        key_algorithm.map_or(Value::Null, |s| Value::String(s.to_owned())),
    );
    out.insert(
        "hasPassphrase".to_owned(),
        Value::Bool(obj.get("hasPassphrase").and_then(Value::as_bool) == Some(true)),
    );
    out.insert(
        "agentProvider".to_owned(),
        obj.get("agentProvider")
            .and_then(Value::as_str)
            .map_or(Value::Null, |s| Value::String(s.to_owned())),
    );
    out.insert(
        "hasAgentKeyFilter".to_owned(),
        Value::Bool(
            obj.get("agentPublicKey")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
        ),
    );
    out.insert(
        "hasAgentSocket".to_owned(),
        Value::Bool(
            obj.get("agentSocketPath")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
        ),
    );
    out.insert(
        "hasKeyFile".to_owned(),
        Value::Bool(
            obj.get("keyFilePath")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
        ),
    );
    out.insert(
        "updatedAt".to_owned(),
        obj.get("updatedAt").cloned().unwrap_or(Value::Null),
    );
    Value::Object(out)
}

fn project_trusted_key(server: &Map<String, Value>) -> Option<Value> {
    let key = server.get("hostKey")?.as_object()?;
    let algorithm = key.get("algorithm")?.as_str()?;
    let fingerprint = key.get("fingerprint")?.as_str()?;
    if !is_valid_host_key_digest(algorithm, fingerprint) {
        return None;
    }
    let source = match key.get("trustSource") {
        None | Some(Value::Null) => "vault",
        Some(Value::String(s)) => match s.as_str() {
            "user_known_hosts" | "kettu_known_hosts" | "vault" => s.as_str(),
            _ => return None,
        },
        _ => return None,
    };
    Some(json!({
        "algorithm": algorithm,
        "fingerprint": fingerprint,
        "source": source,
    }))
}

pub(crate) fn project_key_review(
    server: &Map<String, Value>,
    sign_in: &str,
    host: &str,
    port: Option<u16>,
) -> Option<Value> {
    let check = server.get("lastCheck")?.as_object()?;
    let status = check.get("status")?.as_str()?;
    if status != "new_host_key" && status != "host_key_changed" {
        return None;
    }
    let offered = check.get("offeredKey")?.as_object()?;
    let algorithm = offered.get("algorithm")?.as_str()?;
    let fingerprint = offered.get("fingerprint")?.as_str()?;
    if !is_valid_host_key_digest(algorithm, fingerprint) {
        return None;
    }
    let previous = check
        .get("expectedKey")
        .and_then(Value::as_object)
        .and_then(|e| e.get("fingerprint"))
        .and_then(Value::as_str)
        .or_else(|| {
            server
                .get("hostKey")
                .and_then(Value::as_object)
                .and_then(|k| k.get("fingerprint"))
                .and_then(Value::as_str)
        });
    if status == "host_key_changed" && previous.is_none() {
        return None;
    }
    if let Some(prev) = previous
        && (!is_valid_fingerprint(prev) || prev == fingerprint)
    {
        return None;
    }

    if sign_in == "ssh_config" {
        let port = port?;
        let expected_host = format_known_hosts_host_pattern(host, port);
        if let Some(pattern_val) = offered.get("hostPattern")
            && !pattern_val.is_null()
        {
            let pattern = pattern_val.as_str()?;
            if pattern.to_ascii_lowercase() != expected_host {
                return None;
            }
        }
        let payload = offered.get("publicKeyBase64")?.as_str()?;
        if payload.is_empty()
            || payload.len() > MAX_PUBLIC_KEY_B64_CHARS
            || !is_valid_base64_blob(payload)
        {
            return None;
        }
        let bytes = decode_lenient_base64(payload)?;
        let algo_bytes = algorithm.as_bytes();
        if bytes.len() <= 4 + algo_bytes.len() {
            return None;
        }
        let declared_len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        if declared_len != algo_bytes.len() {
            return None;
        }
        if &bytes[4..4 + algo_bytes.len()] != algo_bytes {
            return None;
        }
        if format_host_key_fingerprint(&bytes) != fingerprint {
            return None;
        }
    }

    Some(json!({
        "algorithm": algorithm,
        "fingerprint": fingerprint,
        "expected": previous.map_or(Value::Null, |s| Value::String(s.to_owned())),
    }))
}

pub(crate) fn is_valid_host_key_digest(algorithm: &str, fingerprint: &str) -> bool {
    is_valid_algorithm(algorithm) && is_valid_fingerprint(fingerprint)
}

pub(crate) fn is_valid_algorithm(algorithm: &str) -> bool {
    !algorithm.is_empty()
        && algorithm.len() <= 128
        && algorithm
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'+' | b'-'))
}

fn is_valid_fingerprint(fingerprint: &str) -> bool {
    let Some(rest) = fingerprint.strip_prefix("SHA256:") else {
        return false;
    };
    rest.len() == 43
        && rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

pub(crate) fn is_valid_base64_blob(value: &str) -> bool {
    let trimmed_eq = value.trim_end_matches('=');
    let pad = value.len() - trimmed_eq.len();
    pad <= 2
        && !trimmed_eq.is_empty()
        && trimmed_eq
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

pub(crate) fn decode_lenient_base64(value: &str) -> Option<Vec<u8>> {
    static ENGINE: OnceLock<GeneralPurpose> = OnceLock::new();
    let engine = ENGINE.get_or_init(|| {
        GeneralPurpose::new(
            &BASE64_ALPHABET,
            GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
        )
    });
    engine.decode(value.as_bytes()).ok()
}

pub(crate) fn format_known_hosts_host_pattern(hostname: &str, port: u16) -> String {
    let clean = hostname.trim().to_ascii_lowercase();
    let bare = clean
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&clean);
    if port == 22 {
        bare.to_owned()
    } else {
        format!("[{bare}]:{port}")
    }
}

/// Strips PEM keys, PuTTY key bodies, inline secrets, and unsafe control characters from raw SSH
/// diagnostics, matching `sanitizeSshRawError` in `src/shared/ssh-vault.ts`.
pub fn sanitize_ssh_raw_error(raw: &str) -> String {
    static PEM_RE: OnceLock<Regex> = OnceLock::new();
    static PUTTY_RE: OnceLock<Regex> = OnceLock::new();
    static INLINE_RE: OnceLock<Regex> = OnceLock::new();
    static JSON_DQ_RE: OnceLock<Regex> = OnceLock::new();
    static JSON_SQ_RE: OnceLock<Regex> = OnceLock::new();
    static NEWLINES_RE: OnceLock<Regex> = OnceLock::new();

    let pem_re = PEM_RE.get_or_init(|| {
        Regex::new(
            r"(?is)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)",
        )
        .expect("valid pem regex")
    });
    let putty_re = PUTTY_RE.get_or_init(|| {
        Regex::new(r"(?is)(?:Public|Private)-Lines:\s*\d+.*?(?:Private-MAC:\s*\S+|$)")
            .expect("valid putty regex")
    });
    let inline_re = INLINE_RE.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(passphrase|password|passwd|secret|private[_-]?key)\s*=\s*(?:"[^"\n]*"|'[^'\n]*'|[^\s,;]+)"#,
        )
        .expect("valid inline secret regex")
    });
    let json_dq_re = JSON_DQ_RE.get_or_init(|| {
        Regex::new(
            r#"(?i)"(passphrase|password|passwd|secret|private[_-]?key)"\s*:\s*(?:"[^"\n]*"|'[^'\n]*'|[^\s,}\]]+)"#,
        )
        .expect("valid json double-quote secret regex")
    });
    let json_sq_re = JSON_SQ_RE.get_or_init(|| {
        Regex::new(
            r#"(?i)'(passphrase|password|passwd|secret|private[_-]?key)'\s*:\s*(?:"[^"\n]*"|'[^'\n]*'|[^\s,}\]]+)"#,
        )
        .expect("valid json single-quote secret regex")
    });
    let newlines_re =
        NEWLINES_RE.get_or_init(|| Regex::new(r"\n{3,}").expect("valid newlines regex"));

    let lf = raw.replace("\r\n", "\n").replace('\r', "\n");
    let step1 = pem_re.replace_all(&lf, "[REDACTED PRIVATE KEY]");
    let step2 = putty_re.replace_all(&step1, "[REDACTED KEY MATERIAL]");
    let step3 = inline_re.replace_all(&step2, "$1=[REDACTED]");
    let step4 = json_dq_re.replace_all(&step3, r#""$1":"[REDACTED]""#);
    let step5 = json_sq_re.replace_all(&step4, r#"'$1':"[REDACTED]""#);
    let filtered: String = step5
        .chars()
        .filter(|&c| {
            let code = c as u32;
            !((code <= 0x08)
                || code == 0x0b
                || code == 0x0c
                || (0x0e..=0x1f).contains(&code)
                || code == 0x7f)
        })
        .collect();
    let collapsed = newlines_re.replace_all(&filtered, "\n\n");
    let trimmed = collapsed.trim();

    if utf16_len(trimmed) <= MAX_RAW_SSH_ERROR_CHARS {
        return trimmed.to_owned();
    }
    let mut out = String::new();
    let mut units = 0usize;
    let limit = MAX_RAW_SSH_ERROR_CHARS - 1;
    for ch in trimmed.chars() {
        let len = ch.len_utf16();
        if units + len > limit {
            break;
        }
        out.push(ch);
        units += len;
    }
    let trimmed_end = out.trim_end();
    format!("{trimmed_end}\u{2026}")
}

/// Applies `sanitize_ssh_raw_error` and strips remaining control characters for wire diagnostics.
pub fn sanitize_diagnostic_text(raw: &str) -> Option<String> {
    let cleaned = sanitize_ssh_raw_error(raw);
    let mut out = String::new();
    let mut units = 0usize;
    for ch in cleaned.chars() {
        let code = ch as u32;
        if (code < 32 && code != 9 && code != 10 && code != 13) || code == 127 {
            continue;
        }
        let len = ch.len_utf16();
        if units + len > MAX_DIAGNOSTIC_CHARS {
            break;
        }
        out.push(ch);
        units += len;
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

pub(crate) fn normalize_ssh_server_name(raw: &str) -> String {
    let stripped: String = raw
        .chars()
        .filter(|&c| !is_invisible_name_char(c))
        .collect();
    let nfc: String = stripped.nfc().collect();
    let mut collapsed = String::new();
    let mut in_ws = false;
    for ch in nfc.trim().chars() {
        if ch.is_whitespace() {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            collapsed.push(ch);
            in_ws = false;
        }
    }
    let capped: String = collapsed.chars().take(MAX_SSH_SERVER_NAME_CHARS).collect();
    capped.trim_end().to_owned()
}

pub(super) fn is_invisible_name_char(c: char) -> bool {
    if c.is_control() || c == '\u{2800}' || ('\u{FFF9}'..='\u{FFFB}').contains(&c) {
        return true;
    }
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

pub(crate) fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub(crate) fn is_safe_string(value: &str, max_len: usize) -> bool {
    utf16_len(value) <= max_len && !value.chars().any(char::is_control)
}

pub(crate) fn json_i64_opt(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    if let Some(n) = value.as_u64() {
        return i64::try_from(n).ok();
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&f)
    {
        return Some(f as i64);
    }
    None
}

fn json_finite_f64(value: &Value) -> Option<f64> {
    value.as_f64().filter(|f| f.is_finite())
}
