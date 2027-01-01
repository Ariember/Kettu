//! Safe filesystem operations, symlink/hardlink defenses, atomic persistence,
//! version directory swapping, and recall checks for the protocol bridge.

use std::collections::HashSet;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::manifest::{is_safe_version_segment, sha256_eq_ct};
use super::{MAX_NATIVE_BINARY_BYTES, PROTOCOL_BRIDGE_PLUGIN_ID, REGISTRY_FILE};

const MAX_JSON_BYTES: u64 = 4 * 1024 * 1024;
const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafePathState {
    Ok,
    Missing,
    Unsafe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafePathKind {
    Dir,
    File,
}

pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn is_symlink_or_reparse(meta: &Metadata) -> bool {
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
    // SAFETY: `handle` is an open handle and `info` is stack-allocated output memory.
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
        // SAFETY: `wide` is NUL-terminated UTF-16; returned handle is validated before wrapping.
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
            // SAFETY: `raw` is a valid exclusive handle owned by `owned`.
            let owned = unsafe { OwnedHandle::from_raw_handle(raw) };
            return windows_handle_nlink(owned.as_raw_handle());
        }
    }
    None
}

pub fn is_regular_single_link_meta(meta: &Metadata) -> bool {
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

pub fn has_single_link(path: &Path, meta: &Metadata) -> bool {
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

pub fn validate_profile_root(profile: &Path) -> Result<(), ()> {
    let text = profile.to_str().ok_or(())?;
    if text.is_empty()
        || !profile.is_absolute()
        || text.contains('\0')
        || text.chars().any(char::is_control)
    {
        return Err(());
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_dir() => Ok(()),
        Ok(_) => Err(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(()),
    }
}

pub fn check_safe_path(path: &Path, kind: SafePathKind) -> SafePathState {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return SafePathState::Unsafe;
            }
            match kind {
                SafePathKind::Dir => {
                    if meta.is_dir() {
                        SafePathState::Ok
                    } else {
                        SafePathState::Unsafe
                    }
                }
                SafePathKind::File => {
                    if has_single_link(path, &meta) {
                        SafePathState::Ok
                    } else {
                        SafePathState::Unsafe
                    }
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => SafePathState::Missing,
        Err(_) => SafePathState::Unsafe,
    }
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

pub fn read_checked_file(path: &Path, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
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

pub enum JsonRead {
    Missing,
    Ok(Value),
    Invalid,
}

pub fn read_json_file(path: &Path) -> JsonRead {
    let bytes = match read_checked_file(path, MAX_JSON_BYTES) {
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

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn verify_installed_binary_file(
    path: &Path,
    expected_sha256: &str,
    expected_size_bytes: u64,
) -> Result<(String, u64), ()> {
    if expected_size_bytes == 0 || expected_size_bytes > MAX_NATIVE_BINARY_BYTES {
        return Err(());
    }
    let file = open_regular_readonly(path).map_err(|_| ())?;
    let meta = file.metadata().map_err(|_| ())?;
    if !is_regular_single_link_meta(&meta) {
        return Err(());
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        if windows_handle_nlink(file.as_raw_handle()) != Some(1) {
            return Err(());
        }
    }
    if meta.len() != expected_size_bytes {
        return Err(());
    }
    let mut reader = io::BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = reader.read(&mut buf).map_err(|_| ())?;
        if n == 0 {
            break;
        }
        total = total.checked_add(n as u64).ok_or(())?;
        if total > expected_size_bytes {
            return Err(());
        }
        hasher.update(&buf[..n]);
    }
    if total != expected_size_bytes {
        return Err(());
    }
    let actual_hex = hex_lower(&hasher.finalize());
    if !sha256_eq_ct(&actual_hex, &expected_sha256.to_ascii_lowercase()) {
        return Err(());
    }
    Ok((actual_hex, total))
}

fn tmp_sibling(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

fn unique_suffix() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut rand_bytes = [0u8; 6];
    if getrandom::fill(&mut rand_bytes).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        return format!("{}-{nanos:x}-{seq:x}", std::process::id());
    }
    format!("{}-{}-{seq:x}", std::process::id(), hex_lower(&rand_bytes))
}

pub fn create_staging_dir(tmp_root: &Path, version: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(tmp_root)?;
    let dir = tmp_root.join(format!(
        "{PROTOCOL_BRIDGE_PLUGIN_ID}-{version}-{}",
        unique_suffix()
    ));
    fs::create_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

fn rename_with_retries(from: &Path, to: &Path) -> io::Result<()> {
    let mut last_err = None;
    for attempt in 0..RENAME_RETRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                #[cfg(windows)]
                {
                    if matches!(
                        err.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::AlreadyExists
                    ) {
                        let _ = fs::remove_file(to);
                    }
                }
                last_err = Some(err);
                if attempt + 1 < RENAME_RETRIES {
                    thread::sleep(RENAME_RETRY_BASE * (attempt + 1));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("rename failed")))
}

pub fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), ()> {
    let parent = target.parent().ok_or(())?;
    if parent.as_os_str().is_empty() {
        return Err(());
    }
    match check_safe_path(parent, SafePathKind::Dir) {
        SafePathState::Ok => {}
        SafePathState::Missing => fs::create_dir_all(parent).map_err(|_| ())?,
        SafePathState::Unsafe => return Err(()),
    }
    if check_safe_path(target, SafePathKind::File) == SafePathState::Unsafe {
        return Err(());
    }
    let legacy_tmp = tmp_sibling(target);
    if check_safe_path(&legacy_tmp, SafePathKind::File) == SafePathState::Unsafe {
        return Err(());
    }
    let _ = fs::remove_file(&legacy_tmp);

    let tmp_path = target.with_file_name(format!(".kettu-bridge-{}.tmp", unique_suffix()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp_path).map_err(|_| ())?;
    let write_res = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(());
    }
    if rename_with_retries(&tmp_path, target).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(());
    }
    Ok(())
}

/// Atomically swaps `staging_dir` into `target_dir`, keeping a temporary backup
/// of any existing target directory so failures restore the prior state cleanly.
pub fn commit_version_dir_atomically(staging_dir: &Path, target_dir: &Path) -> io::Result<()> {
    if let Some(parent) = target_dir.parent() {
        fs::create_dir_all(parent)?;
    }
    let had_target = match fs::symlink_metadata(target_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsafe target directory",
                ));
            }
            true
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(err) => return Err(err),
    };

    if !had_target {
        return rename_dir_with_retries(staging_dir, target_dir);
    }

    let name = target_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid target dir name"))?;
    let backup = target_dir.with_file_name(format!(".{name}.replaced-{}", unique_suffix()));
    rename_dir_with_retries(target_dir, &backup)?;
    match rename_dir_with_retries(staging_dir, target_dir) {
        Ok(()) => {
            let _ = fs::remove_dir_all(&backup);
            Ok(())
        }
        Err(err) => {
            let _ = rename_dir_with_retries(&backup, target_dir);
            Err(err)
        }
    }
}

fn rename_dir_with_retries(from: &Path, to: &Path) -> io::Result<()> {
    let mut last_err = None;
    for attempt in 0..RENAME_RETRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                if attempt + 1 < RENAME_RETRIES {
                    thread::sleep(RENAME_RETRY_BASE * (attempt + 1));
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("dir rename failed")))
}

pub fn prune_old_versions(plugin_dir: &Path, keep_versions: &[&str]) {
    let keep: HashSet<&str> = keep_versions.iter().copied().collect();
    let Ok(entries) = fs::read_dir(plugin_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') || keep.contains(name_str) {
            continue;
        }
        let _ = fs::remove_dir_all(entry.path());
    }
}

/// Persists the protocol-bridge entry into shared `<base_dir>/registry.json`,
/// preserving all other native plugins and always writing `enabled: false`.
pub fn persist_bridge_registry_disabled(
    base_dir: &Path,
    version: &str,
    binary_name: &str,
    sha256: &str,
    size_bytes: u64,
    now_ms: i64,
) -> Result<Option<String>, ()> {
    if !is_safe_version_segment(version) {
        return Err(());
    }
    let registry_path = base_dir.join(REGISTRY_FILE);
    let _guard = crate::desktop::PLUGIN_REGISTRY.lock().map_err(|_| ())?;
    let mut plugins_map = match read_json_file(&registry_path) {
        JsonRead::Missing => Map::new(),
        JsonRead::Ok(Value::Object(mut root))
            if root.get("version").and_then(Value::as_u64) == Some(1) =>
        {
            match root.remove("plugins") {
                Some(Value::Object(map)) => map,
                _ => return Err(()),
            }
        }
        JsonRead::Ok(_) | JsonRead::Invalid => return Err(()),
    };

    let prev = plugins_map
        .get(PROTOCOL_BRIDGE_PLUGIN_ID)
        .and_then(Value::as_object);
    let prev_installed = prev
        .and_then(|p| p.get("installed"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let prev_version = prev
        .and_then(|p| p.get("version"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let has_prev = prev_installed
        && prev_version
            .as_deref()
            .is_some_and(|v| v != version && is_safe_version_segment(v));

    let keep_previous = if has_prev {
        prev_version.clone()
    } else {
        prev.and_then(|p| p.get("previousVersion"))
            .and_then(Value::as_str)
            .filter(|v| is_safe_version_segment(v))
            .map(str::to_owned)
    };

    let pick_prev = |cur_key: &str, prev_key: &str| -> Value {
        if has_prev {
            prev.and_then(|p| p.get(cur_key))
                .cloned()
                .unwrap_or(Value::Null)
        } else {
            prev.and_then(|p| p.get(prev_key))
                .cloned()
                .unwrap_or(Value::Null)
        }
    };

    let installed_at = prev
        .and_then(|p| p.get("installedAt"))
        .and_then(Value::as_i64)
        .unwrap_or(now_ms);

    let mut entry = Map::new();
    entry.insert("installed".into(), Value::Bool(true));
    // Protocol bridge is invoked on demand only; never persist enabled=true.
    entry.insert("enabled".into(), Value::Bool(false));
    entry.insert("version".into(), Value::String(version.to_owned()));
    entry.insert("binaryName".into(), Value::String(binary_name.to_owned()));
    entry.insert("sha256".into(), Value::String(sha256.to_owned()));
    entry.insert("sizeBytes".into(), Value::from(size_bytes));
    entry.insert(
        "previousVersion".into(),
        pick_prev("version", "previousVersion"),
    );
    entry.insert(
        "previousBinaryName".into(),
        pick_prev("binaryName", "previousBinaryName"),
    );
    entry.insert(
        "previousSha256".into(),
        pick_prev("sha256", "previousSha256"),
    );
    entry.insert(
        "previousSizeBytes".into(),
        pick_prev("sizeBytes", "previousSizeBytes"),
    );
    entry.insert("installedAt".into(), Value::from(installed_at));
    entry.insert("updatedAt".into(), Value::from(now_ms));
    if let Some(migrated) = prev.and_then(|p| p.get("migratedLegacy")) {
        entry.insert("migratedLegacy".into(), migrated.clone());
    }
    entry.insert("uninstalledByUser".into(), Value::Bool(false));
    entry.insert("rolledBack".into(), Value::Bool(false));

    plugins_map.insert(PROTOCOL_BRIDGE_PLUGIN_ID.to_owned(), Value::Object(entry));

    let payload = json!({
        "version": 1,
        "plugins": Value::Object(plugins_map),
    });
    let mut text = serde_json::to_string_pretty(&payload).map_err(|_| ())?;
    text.push('\n');
    write_file_atomic(&registry_path, text.as_bytes())?;

    // Re-read from disk to confirm `enabled == false` was durably persisted.
    let verified = match read_json_file(&registry_path) {
        JsonRead::Ok(val) => {
            val.get("plugins")
                .and_then(|p| p.get(PROTOCOL_BRIDGE_PLUGIN_ID))
                .and_then(|e| e.get("enabled"))
                == Some(&Value::Bool(false))
        }
        _ => false,
    };
    if !verified {
        return Err(());
    }
    Ok(keep_previous)
}

/// Checks whether the protocol bridge is currently blocked by an active recall
/// either in `registry.json` (`recallStopped` / `recalled`) or in
/// `<profile>/state/plugin-recalls.json`.
pub fn is_bridge_recalled(
    profile: &Path,
    base_dir: &Path,
    version: Option<&str>,
    sha256: Option<&str>,
) -> bool {
    let mut accepted: HashSet<String> = HashSet::new();
    let registry_path = base_dir.join(REGISTRY_FILE);
    if let JsonRead::Ok(reg) = read_json_file(&registry_path)
        && let Some(entry) = reg
            .get("plugins")
            .and_then(|p| p.get(PROTOCOL_BRIDGE_PLUGIN_ID))
            .and_then(Value::as_object)
    {
        if entry.get("recall").is_some_and(Value::is_object) {
            return true;
        }
        if let Some(arr) = entry.get("recallsAccepted").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_str) {
                accepted.insert(item.to_owned());
            }
        }
    }

    let recalls_path = profile.join("state").join("plugin-recalls.json");
    let JsonRead::Ok(doc) = read_json_file(&recalls_path) else {
        return false;
    };
    let Some(list) = doc.get("list").and_then(Value::as_object) else {
        return false;
    };
    if list.get("version").and_then(Value::as_u64) != Some(1) {
        return false;
    }
    let Some(recalls) = list.get("recalls").and_then(Value::as_array) else {
        return false;
    };
    let fingerprint = sha256.map(|h| format!("sha256:{}", h.to_ascii_lowercase()));
    for item in recalls {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        if accepted.contains(id) {
            continue;
        }
        if let Some(fp) = fingerprint.as_deref()
            && obj
                .get("fingerprints")
                .and_then(Value::as_array)
                .is_some_and(|fps| fps.iter().any(|v| v.as_str() == Some(fp)))
        {
            return true;
        }
        if obj.get("listingId").and_then(Value::as_str) != Some(PROTOCOL_BRIDGE_PLUGIN_ID) {
            continue;
        }
        match obj.get("versions").and_then(Value::as_str) {
            None => return true,
            Some(range) => {
                // Fail closed if version is unknown or matches the recalled range.
                let Some(ver) = version else {
                    return true;
                };
                if recall_version_matches(ver, range) {
                    return true;
                }
            }
        }
    }
    false
}

/// Conservative semver range check for recall enforcement: matches exact, `*`,
/// `<=`, `<`, `>=`, `>`, `=`, and space/OR-separated clauses; fails closed on
/// unrecognized range syntax so a recall is never silently bypassed.
fn recall_version_matches(version: &str, range: &str) -> bool {
    let Some(ver) = parse_semver_triple(version) else {
        return true;
    };
    for or_clause in range.split("||") {
        let parts: Vec<&str> = or_clause.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        let mut clause_ok = true;
        for token in parts {
            if token == "*" {
                continue;
            }
            let matched = if let Some(rest) = token.strip_prefix("<=") {
                parse_semver_triple(rest).is_none_or(|rhs| ver <= rhs)
            } else if let Some(rest) = token.strip_prefix(">=") {
                parse_semver_triple(rest).is_none_or(|rhs| ver >= rhs)
            } else if let Some(rest) = token.strip_prefix('<') {
                parse_semver_triple(rest).is_none_or(|rhs| ver < rhs)
            } else if let Some(rest) = token.strip_prefix('>') {
                parse_semver_triple(rest).is_none_or(|rhs| ver > rhs)
            } else if let Some(rest) = token.strip_prefix('=') {
                parse_semver_triple(rest).is_none_or(|rhs| ver == rhs)
            } else if let Some(rest) = token.strip_prefix('^') {
                parse_semver_triple(rest).is_none_or(|rhs| {
                    ver >= rhs
                        && if rhs.0 > 0 {
                            ver.0 == rhs.0
                        } else if rhs.1 > 0 {
                            ver.0 == 0 && ver.1 == rhs.1
                        } else {
                            ver == rhs
                        }
                })
            } else if let Some(rest) = token.strip_prefix('~') {
                parse_semver_triple(rest)
                    .is_none_or(|rhs| ver >= rhs && ver.0 == rhs.0 && ver.1 == rhs.1)
            } else {
                parse_semver_triple(token).is_none_or(|rhs| ver == rhs)
            };
            if !matched {
                clause_ok = false;
                break;
            }
        }
        if clause_ok {
            return true;
        }
    }
    false
}

fn parse_semver_triple(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}
