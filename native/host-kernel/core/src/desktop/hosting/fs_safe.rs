//! Safe profile path validation, read-only inspection, atomic persistence,
//! and local hostname detection for the desktop hosting service.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

pub(super) const NEEDS_HOST: &str = "needs_host";
pub(super) const INVALID_REQUEST: &str = "invalid_request";
pub(super) const UNEXPECTED_FIELD: &str = "unexpected_field";
pub(super) const OPERATION_RESTRICTED: &str = "operation_restricted";
pub(super) const HOST_START_FAILED: &str = "host_start_failed";
pub(super) const REQUEST_FAILED: &str = "request_failed";
pub(super) const CONFLICT: &str = "conflict";
pub(super) const NOT_FOUND: &str = "not_found";
pub(super) const SESSION_NOT_STARTED: &str = "session_not_started";
pub(super) const AUTH_REQUIRED: &str = "auth_required";

pub(super) const MAX_SMALL_JSON_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const MAX_SETTINGS_BYTES: u64 = 8 * 1024 * 1024;

const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

pub(super) enum JsonRead {
    Missing,
    Ok(Value),
    Invalid,
}

pub(super) fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub(super) fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

#[cfg(windows)]
fn windows_handle_nlink(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is a valid open handle and `info` is writable stack memory.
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
            // SAFETY: `raw` is a valid handle owned exclusively by `owned`.
            let owned = unsafe { OwnedHandle::from_raw_handle(raw) };
            return windows_handle_nlink(owned.as_raw_handle());
        }
    }
    None
}

pub(super) fn is_regular_single_link_meta(meta: &Metadata) -> bool {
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

pub(super) fn has_single_link(path: &Path, meta: &Metadata) -> bool {
    if !is_regular_single_link_meta(meta) {
        return false;
    }
    #[cfg(windows)]
    if windows_path_nlink(path) != Some(1) {
        return false;
    }
    let _ = path;
    true
}

pub(super) fn validate_profile_root(profile: &Path) -> Result<(), &'static str> {
    let Some(text) = profile.to_str() else {
        return Err(OPERATION_RESTRICTED);
    };
    if text.is_empty()
        || !profile.is_absolute()
        || text.contains('\0')
        || text.chars().any(char::is_control)
    {
        return Err(OPERATION_RESTRICTED);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(HOST_START_FAILED),
    }
}

pub(super) fn check_profile_path(path: &Path, folder: bool) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            if folder {
                if !meta.is_dir() {
                    return Err(OPERATION_RESTRICTED);
                }
            } else if !has_single_link(path, &meta) {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(HOST_START_FAILED),
    }
}

pub(super) fn tmp_sibling(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

pub(super) fn check_hosting_paths(profile: &Path) -> Result<(), &'static str> {
    validate_profile_root(profile)?;
    let remote = profile.join("remote");
    check_profile_path(&remote, true)?;
    for name in ["identity.json", "devices.json", "activity.json"] {
        let file = remote.join(name);
        check_profile_path(&file, false)?;
        check_profile_path(&tmp_sibling(&file), false)?;
    }
    check_profile_path(&remote.join("uploads"), true)?;
    Ok(())
}

pub(super) fn check_relay_files(profile: &Path) -> Result<(), &'static str> {
    validate_profile_root(profile)?;
    let remote = profile.join("remote");
    check_profile_path(&remote, true)?;
    for name in [
        "relay-key.json",
        "relay-access-key.json",
        "relay-regions.json",
        "relay-preferences.json",
        "relay-stats.json",
    ] {
        let file = remote.join(name);
        check_profile_path(&file, false)?;
        check_profile_path(&tmp_sibling(&file), false)?;
    }
    Ok(())
}

pub(super) fn prepare_hosting_folder(profile: &Path) -> Result<(), &'static str> {
    check_hosting_paths(profile)?;
    if matches!(fs::symlink_metadata(profile), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        fs::create_dir_all(profile).map_err(|_| REQUEST_FAILED)?;
    }
    let remote = profile.join("remote");
    match fs::symlink_metadata(&remote) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&remote).map_err(|_| REQUEST_FAILED)?;
        }
        Err(_) => return Err(REQUEST_FAILED),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&remote, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn open_regular_readonly(path: &Path) -> io::Result<File> {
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

/// Reads a regular single-link file without following symlinks or reparse points.
pub(super) fn read_checked_file(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>, io::Error> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !is_regular_single_link_meta(&lmeta) {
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
    if !is_regular_single_link_meta(&fmeta) {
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

pub(super) fn read_json_file(path: &Path, max_bytes: u64) -> JsonRead {
    let bytes = match read_checked_file(path, max_bytes) {
        Ok(None) => return JsonRead::Missing,
        Ok(Some(bytes)) => bytes,
        Err(_) => return JsonRead::Invalid,
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return JsonRead::Invalid;
    };
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match serde_json::from_str::<Value>(trimmed) {
        Ok(val) => JsonRead::Ok(val),
        Err(_) => JsonRead::Invalid,
    }
}

/// Atomically writes `bytes` using a unique sibling temp file (`0600` on Unix),
/// `sync_all`, and Windows-safe retry rename. Never returns `Err("needs_host")`.
pub(super) fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let Some(parent) = target.parent() else {
        return Err(REQUEST_FAILED);
    };
    if parent.as_os_str().is_empty() {
        return Err(REQUEST_FAILED);
    }
    match fs::symlink_metadata(parent) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(parent).map_err(|_| REQUEST_FAILED)?;
        }
        Err(_) => return Err(REQUEST_FAILED),
    }

    check_profile_path(target, false)?;
    let legacy_tmp = tmp_sibling(target);
    check_profile_path(&legacy_tmp, false)?;
    if let Err(err) = fs::remove_file(&legacy_tmp)
        && err.kind() != io::ErrorKind::NotFound
    {
        return Err(REQUEST_FAILED);
    }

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
        ".kettu-hosting-{}-{start:x}-{id:x}.tmp",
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

/// Validates and resolves an owner-chosen `inboxDir` matching `live-hosting-settings.ts`:
/// must exist, be a real directory, not be a symlink/reparse point, and have no symlinked
/// ancestor (canonical path equals lexical resolved path).
pub(super) fn verify_inbox_dir(raw: &str) -> Result<String, &'static str> {
    let resolved = lexical_resolve(Path::new(raw));
    let meta = fs::symlink_metadata(&resolved).map_err(|_| INVALID_REQUEST)?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(INVALID_REQUEST);
    }
    let canonical = fs::canonicalize(&resolved).map_err(|_| INVALID_REQUEST)?;
    let canon_str = strip_windows_verbatim(&canonical.to_string_lossy());
    let resolved_str = resolved.to_string_lossy();
    let matches = if cfg!(windows) {
        canon_str.eq_ignore_ascii_case(&resolved_str)
    } else {
        canon_str == resolved_str
    };
    if !matches {
        return Err(INVALID_REQUEST);
    }
    Ok(resolved_str.into_owned())
}

fn lexical_resolve(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn strip_windows_verbatim(path: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = path.strip_prefix(r"\\?\") {
            return rest.to_owned();
        }
    }
    path.to_owned()
}

/// Reads the local computer hostname without network activity.
pub(super) fn detect_hostname() -> String {
    #[cfg(windows)]
    {
        if let Some(name) = windows_computer_name() {
            return name;
        }
        if let Ok(name) = std::env::var("COMPUTERNAME")
            && !name.trim().is_empty()
        {
            return name;
        }
        "Oinas".to_owned()
    }
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: `buf` is a writable stack buffer of length `buf.len()`.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(name) = std::str::from_utf8(&buf[..end])
                && !name.trim().is_empty()
            {
                return name.to_owned();
            }
        }
        if let Ok(name) = std::env::var("HOSTNAME")
            && !name.trim().is_empty()
        {
            return name;
        }
        "Oinas".to_owned()
    }
    #[cfg(not(any(windows, unix)))]
    {
        "Oinas".to_owned()
    }
}

#[cfg(windows)]
fn windows_computer_name() -> Option<String> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    type GetComputerNameExWFn = unsafe extern "system" fn(i32, *mut u16, *mut u32) -> i32;
    const COMPUTER_NAME_DNS_HOSTNAME: i32 = 1;
    const COMPUTER_NAME_NETBIOS: i32 = 0;

    let module_name: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    // SAFETY: `kernel32.dll` is permanently loaded in every Win32 process.
    let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
    if module.is_null() {
        return None;
    }
    // SAFETY: `GetComputerNameExW` is a documented kernel32 export.
    let proc = unsafe { GetProcAddress(module, c"GetComputerNameExW".as_ptr().cast()) }?;
    let get_name: GetComputerNameExWFn = unsafe { core::mem::transmute(proc) };

    for kind in [COMPUTER_NAME_DNS_HOSTNAME, COMPUTER_NAME_NETBIOS] {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` has capacity `len` UTF-16 code units.
        let ok = unsafe { get_name(kind, buf.as_mut_ptr(), &mut len) };
        if ok != 0 && len > 0 {
            let text = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}
