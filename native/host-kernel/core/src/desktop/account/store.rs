//! Safe profile containment, read-only `remote/account.json` inspection, atomic
//! file persistence, and offline sign-out removal for the local desktop account service.
//!
//! Mirrors `src/host-services/account/store.ts` and `native/desktop/preview/live-account.ts`.
//!
//! Invariants:
//! - Read-only paths never create directories, never modify files, and never quarantine
//!   corrupt or newer-version `remote/account.json` files.
//! - Refuses symlinks, Windows reparse points, hardlinks (`nlink != 1`), and non-regular
//!   files for both target files and their `.tmp` siblings.
//! - Atomic writes use unique sibling temporary files (`0600` on Unix), `sync_all`, and
//!   Windows-safe retry rename.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub(crate) const INVALID_REQUEST: &str = "invalid_request";
pub(crate) const OPERATION_RESTRICTED: &str = "operation_restricted";
pub(crate) const REQUEST_FAILED: &str = "request_failed";
pub(crate) const CONFLICT: &str = "conflict";
pub(crate) const UNSUPPORTED_OP: &str = "unsupported_op";

pub(crate) const ACCOUNT_VERSION: i64 = 1;
pub(crate) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub(crate) const MAX_STORED_TOKEN_CHARS: usize = 8192;
const MAX_ACCOUNT_FILE_BYTES: u64 = 64 * 1024;
const MAX_DEVICE_ID_FILE_BYTES: u64 = 4 * 1024;
const DEVICE_ID_VERSION: i64 = 1;

const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// Stored Kettu account profile metadata from `<profile>/remote/account.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredProfile {
    pub id: String,
    pub email: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
}

/// Validated v1 account record from `<profile>/remote/account.json`.
///
/// The `Debug` implementation intentionally omits `token` so secrets never leak in logs.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredAccount {
    pub profile: StoredProfile,
    pub subscription: String,
    pub token: String,
    pub encrypted: bool,
    pub plain_text: bool,
}

impl std::fmt::Debug for StoredAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredAccount")
            .field("profile", &self.profile)
            .field("subscription", &self.subscription)
            .field("encrypted", &self.encrypted)
            .field("plain_text", &self.plain_text)
            .finish()
    }
}

/// Read-only result of inspecting `<profile>/remote/account.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AccountLoadState {
    SignedOut,
    SignedIn(StoredAccount),
    Unavailable,
}

/// Path to `<profile>/remote/account.json`.
pub(crate) fn account_file(profile: &Path) -> PathBuf {
    profile.join("remote").join("account.json")
}

/// Path to `<profile>/remote/device-id.json`.
pub(crate) fn device_id_file(profile: &Path) -> PathBuf {
    profile.join("remote").join("device-id.json")
}

pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub(crate) fn json_i64_opt(val: Option<&Value>) -> Option<i64> {
    let num = val?.as_number()?;
    if let Some(i) = num.as_i64() {
        return Some(i);
    }
    if let Some(u) = num.as_u64() {
        return i64::try_from(u).ok();
    }
    let f = num.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64 {
        return Some(f as i64);
    }
    None
}

pub(crate) fn json_safe_u64(val: &Value) -> Option<u64> {
    let num = val.as_number()?;
    if let Some(u) = num.as_u64() {
        return (u <= MAX_SAFE_INTEGER).then_some(u);
    }
    if let Some(i) = num.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_SAFE_INTEGER).then_some(i as u64);
    }
    let f = num.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f >= 0.0 && f <= MAX_SAFE_INTEGER as f64 {
        return Some(f as u64);
    }
    None
}

pub(crate) fn is_permission_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(unix)]
    if matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM)) {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(5)) {
        return true;
    }
    false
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
    // SAFETY: `handle` is a valid open handle and `info` is stack-allocated writable memory.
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
        // SAFETY: `wide` is NUL-terminated UTF-16; returned handle is checked before wrapping.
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

pub(crate) fn check_profile_dir(profile: &Path) -> Result<(), &'static str> {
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

/// Checks that `path`, if present, is a real directory (not a symlink or reparse point).
/// Returns `Ok(true)` if it exists, `Ok(false)` if missing.
pub(crate) fn check_dir_or_missing(path: &Path) -> Result<bool, io::Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "restricted_path",
                ));
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Checks that `path`, if present, is a regular single-link file (no symlinks, reparse points,
/// or hardlinks). Returns `Ok(true)` if present, `Ok(false)` if missing.
pub(crate) fn check_regular_file_or_missing(path: &Path) -> Result<bool, io::Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "restricted_path",
                ));
            }
            #[cfg(windows)]
            if windows_path_nlink(path) != Some(1) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "restricted_path",
                ));
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Mirrors `checkStore(file)` in `native/desktop/preview/live-account.ts`:
/// verifies the parent directory, `file`, and `file.tmp` are not symlinks/reparse points/hardlinks.
pub(crate) fn check_store_file(file: &Path) -> Result<(), &'static str> {
    let Some(parent) = file.parent() else {
        return Err(OPERATION_RESTRICTED);
    };
    map_store_check_err(check_dir_or_missing(parent))?;
    map_store_check_err(check_regular_file_or_missing(file))?;
    let mut tmp = file.as_os_str().to_os_string();
    tmp.push(".tmp");
    map_store_check_err(check_regular_file_or_missing(Path::new(&tmp)))?;
    Ok(())
}

fn map_store_check_err<T>(res: Result<T, io::Error>) -> Result<T, &'static str> {
    res.map_err(|err| {
        if err.kind() == io::ErrorKind::InvalidInput {
            OPERATION_RESTRICTED
        } else {
            REQUEST_FAILED
        }
    })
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

/// Reads a bounded regular single-link file without following symlinks or reparse points.
/// Returns `Ok(None)` when the file does not exist.
pub(crate) fn read_checked_file(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>, io::Error> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !is_regular_single_link_file(&lmeta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "restricted_path",
        ));
    }
    if lmeta.len() > max_bytes {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file_too_large"));
    }
    let file = match open_regular_readonly(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        #[cfg(unix)]
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "restricted_path",
            ));
        }
        Err(err) => return Err(err),
    };
    let fmeta = file.metadata()?;
    if !is_regular_single_link_file(&fmeta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "restricted_path",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if windows_handle_nlink(file.as_raw_handle()) != Some(1) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "restricted_path",
            ));
        }
    }
    if fmeta.len() > max_bytes {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file_too_large"));
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(max_bytes) as usize);
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file_too_large"));
    }
    Ok(Some(bytes))
}

/// Ensures `dir` exists beneath an already-verified `profile`, verifying every intermediate
/// component is a real directory (not a symlink/reparse point) and setting `0o700` on Unix.
pub(crate) fn ensure_private_dir(profile: &Path, dir: &Path) -> Result<(), &'static str> {
    check_profile_dir(profile)?;
    let rel = dir
        .strip_prefix(profile)
        .map_err(|_| OPERATION_RESTRICTED)?;
    let mut cur = profile.to_path_buf();
    for component in rel.components() {
        cur.push(component.as_os_str());
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(|_| REQUEST_FAILED)?;
            }
            Err(_) => return Err(REQUEST_FAILED),
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&cur, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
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

    map_store_check_err(check_regular_file_or_missing(target))?;
    let mut legacy_tmp_os = target.as_os_str().to_os_string();
    legacy_tmp_os.push(".tmp");
    map_store_check_err(check_regular_file_or_missing(Path::new(&legacy_tmp_os)))?;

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
        ".kettu-account-{}-{start:x}-{id:x}.tmp",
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

pub(super) fn parse_stored_account(raw: &Value) -> Option<StoredAccount> {
    let obj = raw.as_object()?;
    if json_i64_opt(obj.get("version")) != Some(ACCOUNT_VERSION) {
        return None;
    }
    let encrypted = obj.get("encrypted")?.as_bool()?;
    let plain_text = obj.get("plainText")?.as_bool()?;
    let token = parse_non_empty_text(obj.get("token")?, MAX_STORED_TOKEN_CHARS)?;
    let subscription = parse_non_empty_text(obj.get("subscription")?, 64)?;
    let profile_obj = obj.get("profile")?.as_object()?;
    let id = parse_non_empty_text(profile_obj.get("id")?, 1024)?;
    let email = parse_non_empty_text(profile_obj.get("email")?, 1024)?;
    let name = parse_nullable_text(profile_obj.get("name")?, 1024)?;
    let avatar_url = parse_nullable_text(profile_obj.get("avatarUrl")?, 2048)?;
    Some(StoredAccount {
        profile: StoredProfile {
            id,
            email,
            name,
            avatar_url,
        },
        subscription,
        token,
        encrypted,
        plain_text,
    })
}

fn parse_non_empty_text(val: &Value, max_utf16: usize) -> Option<String> {
    let s = val.as_str()?;
    let len = utf16_len(s);
    if len == 0 || len > max_utf16 {
        return None;
    }
    Some(s.to_owned())
}

fn parse_nullable_text(val: &Value, max_utf16: usize) -> Option<Option<String>> {
    if val.is_null() {
        return Some(None);
    }
    parse_non_empty_text(val, max_utf16).map(Some)
}

/// Inspects `<profile>/remote/account.json` read-only without decrypting tokens,
/// creating directories, or quarantining malformed/newer-version files.
///
/// Mirrors `AccountService::load()` + `ensureLoadedAccount()` in `live-account.ts`:
/// - Missing `remote/` directory or missing `account.json` -> `SignedOut`.
/// - Valid v1 `account.json` -> `SignedIn(StoredAccount)`.
/// - Symlink/reparse point/hardlink, corrupt JSON, invalid schema, or newer version ->
///   `Unavailable` (without modifying disk).
pub(crate) fn read_account_state(profile: &Path) -> AccountLoadState {
    if check_profile_dir(profile).is_err() {
        return AccountLoadState::Unavailable;
    }
    let file = account_file(profile);
    let Some(remote_dir) = file.parent() else {
        return AccountLoadState::Unavailable;
    };
    match check_dir_or_missing(remote_dir) {
        Ok(false) => return AccountLoadState::SignedOut,
        Ok(true) => {}
        Err(_) => return AccountLoadState::Unavailable,
    }
    let bytes = match read_checked_file(&file, MAX_ACCOUNT_FILE_BYTES) {
        Ok(None) => return AccountLoadState::SignedOut,
        Ok(Some(bytes)) => bytes,
        Err(_) => return AccountLoadState::Unavailable,
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return AccountLoadState::Unavailable;
    };
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Ok(raw) = serde_json::from_str::<Value>(trimmed) else {
        return AccountLoadState::Unavailable;
    };
    match parse_stored_account(&raw) {
        Some(stored) => AccountLoadState::SignedIn(stored),
        None => AccountLoadState::Unavailable,
    }
}

/// Removes `<profile>/remote/account.json` for local-only sign-out (when Kettu Cloud is off).
/// Refuses symlinks, reparse points, and hardlinks before attempting removal.
pub(crate) fn remove_account_file(profile: &Path) -> Result<(), &'static str> {
    check_profile_dir(profile)?;
    let file = account_file(profile);
    check_store_file(&file)?;
    match fs::remove_file(&file) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}

/// Reads `<profile>/remote/device-id.json` read-only if present and valid v1.
/// Never creates or quarantines the file.
pub fn read_device_id(profile: &Path) -> Result<Option<String>, &'static str> {
    check_profile_dir(profile)?;
    let file = device_id_file(profile);
    let Some(remote_dir) = file.parent() else {
        return Err(OPERATION_RESTRICTED);
    };
    if !map_store_check_err(check_dir_or_missing(remote_dir))? {
        return Ok(None);
    }
    let Some(bytes) = map_store_check_err(read_checked_file(&file, MAX_DEVICE_ID_FILE_BYTES))?
    else {
        return Ok(None);
    };
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let raw: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    let Some(obj) = raw.as_object() else {
        return Ok(None);
    };
    if json_i64_opt(obj.get("version")) != Some(DEVICE_ID_VERSION) {
        return Ok(None);
    }
    Ok(obj.get("deviceId").and_then(normalize_device_id))
}

/// Reads or creates `<profile>/remote/device-id.json` without clobbering a concurrent writer.
pub(crate) fn load_or_create_device_id(profile: &Path) -> Result<String, &'static str> {
    if let Some(id) = read_device_id(profile)? {
        return Ok(id);
    }
    let file = device_id_file(profile);
    check_store_file(&file)?;
    ensure_private_dir(profile, &profile.join("remote"))?;
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).map_err(|_| REQUEST_FAILED)?;
    let id = URL_SAFE_NO_PAD.encode(random);
    let bytes = serde_json::to_vec(&json!({
        "version": DEVICE_ID_VERSION,
        "deviceId": id,
    }))
    .map_err(|_| REQUEST_FAILED)?;
    let mut tmp = tempfile::NamedTempFile::new_in(file.parent().ok_or(REQUEST_FAILED)?)
        .map_err(|_| REQUEST_FAILED)?;
    tmp.write_all(&bytes).map_err(|_| REQUEST_FAILED)?;
    tmp.as_file().sync_all().map_err(|_| REQUEST_FAILED)?;
    match tmp.persist_noclobber(&file) {
        Ok(_) => Ok(id),
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {
            read_device_id(profile)?.ok_or(REQUEST_FAILED)
        }
        Err(_) => Err(REQUEST_FAILED),
    }
}

/// Validates a stable installation device ID (`^[A-Za-z0-9_-]{16,64}$`).
pub(crate) fn normalize_device_id(val: &Value) -> Option<String> {
    let trimmed = val.as_str()?.trim();
    if !(16..=64).contains(&trimmed.len()) {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Extracts an object field's optional boolean with a default; rejects non-boolean values.
pub(crate) fn opt_bool_field(
    obj: &Map<String, Value>,
    key: &str,
    default: bool,
) -> Result<bool, &'static str> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(REQUEST_FAILED),
    }
}
