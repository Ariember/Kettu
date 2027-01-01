//! Isolated agent folder validation, host-issued folder selection tokens,
//! Antigravity shared `~/.gemini/config` link management, and read-only
//! Antigravity token metadata probing.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jiff::Timestamp;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::desktop::account::vault::{zero_bytes, zero_string};
use crate::desktop::agents::catalog::{AGENT_COLORS, AGENT_NAME_CHARS, MULTI_AGENT_HARNESSES};
use crate::desktop::agents::contains_secret_pattern;
use crate::worktree_fs::create_directory_junction;

use super::super::persist::REQUEST_FAILED;
use super::super::{
    has_ascii_control, has_control_char, has_parent_segment, is_absolute_stored_path,
    is_regular_single_link_file, is_symlink_or_reparse, utf16_len,
};

const MAX_FOLDER_PATH_CHARS: usize = 4_096;
const MAX_TOKEN_FILE_BYTES: u64 = 1024 * 1024;
const MAX_SELECTION_ENTRIES: usize = 64;

const DEFAULT_HARNESS_FOLDERS: &[(&str, &str)] = &[
    ("claude-code", ".claude"),
    ("codex", ".codex"),
    ("codebuddy", ".codebuddy"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DirIdentity {
    dev: u64,
    ino: u64,
}

#[derive(Clone, Debug)]
pub(super) struct SelectedFolder {
    pub(super) key: String,
    pub(super) harness: &'static str,
    pub(super) path: PathBuf,
    pub(super) identity: DirIdentity,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct AgyProbeSummary {
    pub(super) usable: bool,
    pub(super) email: Option<String>,
}

fn selection_store() -> &'static Mutex<HashMap<PathBuf, SelectedFolder>> {
    static STORE: OnceLock<Mutex<HashMap<PathBuf, SelectedFolder>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn profile_store_key(profile: &Path) -> PathBuf {
    fs::canonicalize(profile)
        .map(|p| strip_windows_verbatim(&p))
        .unwrap_or_else(|_| profile.to_path_buf())
}

pub(super) fn clear_selected_folder(profile: &Path) {
    let key = profile_store_key(profile);
    if let Ok(mut map) = selection_store().lock() {
        map.remove(&key);
    }
}

pub(super) fn store_selected_folder(profile: &Path, selected: SelectedFolder) {
    let key = profile_store_key(profile);
    if let Ok(mut map) = selection_store().lock() {
        if map.len() >= MAX_SELECTION_ENTRIES && !map.contains_key(&key) {
            map.clear();
        }
        map.insert(key, selected);
    }
}

pub(super) fn peek_selected_folder(profile: &Path) -> Option<SelectedFolder> {
    let key = profile_store_key(profile);
    selection_store()
        .lock()
        .ok()
        .and_then(|map| map.get(&key).cloned())
}

pub(super) fn consume_selected_folder(profile: &Path, expected_key: &str) {
    let key = profile_store_key(profile);
    if let Ok(mut map) = selection_store().lock()
        && map.get(&key).is_some_and(|s| s.key == expected_key)
    {
        map.remove(&key);
    }
}

pub(super) fn is_multi_agent_harness(harness: &str) -> bool {
    harness != "fake-agent" && MULTI_AGENT_HARNESSES.contains(&harness)
}

pub(super) fn current_home_dir() -> Result<PathBuf, &'static str> {
    #[cfg(windows)]
    let raw = std::env::var("USERPROFILE")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let drive = std::env::var("HOMEDRIVE").ok()?;
            let path = std::env::var("HOMEPATH").ok()?;
            let combined = format!("{drive}{path}");
            (!combined.is_empty()).then_some(combined)
        })
        .or_else(|| std::env::var("HOME").ok().filter(|s| !s.is_empty()));

    #[cfg(not(windows))]
    let raw = std::env::var("HOME").ok().filter(|s| !s.is_empty());

    raw.map(PathBuf::from).ok_or(REQUEST_FAILED)
}

pub(super) fn managed_agents_root(home_dir: &Path) -> PathBuf {
    home_dir.join(".kettu").join("agents")
}

pub(super) fn agent_agy_config_dir(agent_folder: &Path) -> PathBuf {
    agent_folder.join(".gemini").join("config")
}

pub(super) fn default_agy_config_dir(home_dir: &Path) -> PathBuf {
    home_dir.join(".gemini").join("config")
}

pub(super) fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if cfg!(windows) {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn normalized_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path)
        .map(|p| strip_windows_verbatim(&p))
        .unwrap_or_else(|_| strip_windows_verbatim(path));
    let mut text = resolved.to_string_lossy().into_owned();
    if cfg!(windows) {
        text = text.replace('/', "\\");
        while text.len() > 3 && text.ends_with('\\') {
            text.pop();
        }
        text.to_ascii_lowercase()
    } else {
        while text.len() > 1 && text.ends_with('/') {
            text.pop();
        }
        text
    }
}

fn has_forbidden_path_char(raw: &str) -> bool {
    raw.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
    })
}

fn is_windows_device_path(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.starts_with(r"\\.\")
        || lower.starts_with(r"\??\")
        || lower.starts_with(r"\\?\pipe\")
        || lower.starts_with("//./")
}

/// Validates and canonicalizes a user-selected directory path and captures its
/// OS directory identity so a later swap or replacement fails closed.
pub(super) fn selected_path(raw: &str) -> Result<(PathBuf, DirIdentity), &'static str> {
    if raw.is_empty()
        || utf16_len(raw) > MAX_FOLDER_PATH_CHARS
        || !is_absolute_stored_path(raw)
        || has_parent_segment(raw)
        || has_forbidden_path_char(raw)
        || (cfg!(windows) && is_windows_device_path(raw))
    {
        return Err("invalid_request");
    }
    let canon = fs::canonicalize(raw)
        .map(|p| strip_windows_verbatim(&p))
        .map_err(|_| "invalid_request")?;
    let meta = fs::metadata(&canon).map_err(|_| "invalid_request")?;
    if !meta.is_dir() {
        return Err("invalid_request");
    }
    let identity = dir_identity(&canon, &meta)?;
    Ok((canon, identity))
}

#[cfg(unix)]
fn dir_identity(_path: &Path, meta: &fs::Metadata) -> Result<DirIdentity, &'static str> {
    use std::os::unix::fs::MetadataExt;
    Ok(DirIdentity {
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

#[cfg(windows)]
fn dir_identity(path: &Path, _meta: &fs::Metadata) -> Result<DirIdentity, &'static str> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
        OPEN_EXISTING,
    };

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let mut handle = INVALID_HANDLE_VALUE;
    for access in [FILE_READ_ATTRIBUTES, 0u32] {
        // SAFETY: `wide` is NUL-terminated UTF-16; returned handle is validated before use.
        handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                share,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            break;
        }
    }
    if handle == INVALID_HANDLE_VALUE {
        return Err("invalid_request");
    }

    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `handle` is an open directory handle and `info` is valid writable storage.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) } != 0;
    unsafe {
        CloseHandle(handle);
    }
    if !ok {
        return Err("invalid_request");
    }
    let dev = info.dwVolumeSerialNumber as u64;
    let ino = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
    Ok(DirIdentity { dev, ino })
}

#[cfg(not(any(unix, windows)))]
fn dir_identity(_path: &Path, _meta: &fs::Metadata) -> Result<DirIdentity, &'static str> {
    Err("operation_restricted")
}

/// Ensures nested harness directories are real directories and never symlinks
/// or reparse points pointing to another account.
pub(super) fn check_isolation(
    path: &Path,
    harness: &str,
    home_dir: &Path,
) -> Result<(), &'static str> {
    let children: &[&str] = match harness {
        "antigravity" => &[".gemini", ".gemini/antigravity-cli"],
        "zcode" => &[".zcode", ".zcode/v2"],
        _ => &[],
    };
    for part in std::iter::once("").chain(children.iter().copied()) {
        let candidate = if part.is_empty() {
            path.to_path_buf()
        } else {
            let mut p = path.to_path_buf();
            for seg in part.split('/') {
                p.push(seg);
            }
            p
        };
        match fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err("operation_restricted");
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err("operation_restricted"),
        }
    }
    if harness == "antigravity" {
        let cfg = agent_agy_config_dir(path);
        match fs::symlink_metadata(&cfg) {
            Ok(meta) if is_symlink_or_reparse(&meta) => {
                if !is_shared_agy_config_linked(path, home_dir) {
                    return Err("operation_restricted");
                }
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err("operation_restricted"),
        }
    }
    Ok(())
}

/// Refuses folders already owned by an added agent, a default harness folder,
/// the managed agents root for Claude Code, or the user home for Antigravity.
pub(super) fn assert_free(
    raw: &Value,
    harness: &str,
    folder: &Path,
    root: &Path,
    home_dir: &Path,
) -> Result<(), &'static str> {
    let wanted = normalized_path_key(folder);
    if let Some(added) = raw.get("addedAgents").and_then(Value::as_array) {
        for item in added {
            if let Some(dir) = item.get("configDir").and_then(Value::as_str)
                && normalized_path_key(Path::new(dir)) == wanted
            {
                return Err("conflict");
            }
        }
    }
    for &(id, default_rel) in DEFAULT_HARNESS_FOLDERS {
        let moved = raw
            .get("agents")
            .and_then(|m| m.get(id))
            .and_then(|e| e.get("configDir"))
            .and_then(Value::as_str)
            .or_else(|| {
                raw.get("agentOverrides")
                    .and_then(|m| m.get(id))
                    .and_then(|e| e.get("configDir"))
                    .and_then(Value::as_str)
            });
        let own = match moved {
            Some(custom) if !custom.trim().is_empty() => PathBuf::from(custom),
            _ => home_dir.join(default_rel),
        };
        if normalized_path_key(&own) == wanted {
            return Err("conflict");
        }
    }
    if harness == "claude-code" && normalized_path_key(root) == wanted {
        return Err("conflict");
    }
    if harness == "antigravity" && normalized_path_key(home_dir) == wanted {
        return Err("conflict");
    }
    Ok(())
}

pub(super) fn is_shared_agy_config_linked(agent_folder: &Path, home_dir: &Path) -> bool {
    let source = default_agy_config_dir(home_dir);
    let target = agent_agy_config_dir(agent_folder);
    let Ok(meta) = fs::symlink_metadata(&target) else {
        return false;
    };
    if !is_symlink_or_reparse(&meta) {
        return false;
    }
    normalized_path_key(&source) == normalized_path_key(&target)
}

pub(super) fn ensure_shared_agy_config(
    agent_folder: &Path,
    home_dir: &Path,
) -> Result<Option<PathBuf>, &'static str> {
    if normalized_path_key(agent_folder) == normalized_path_key(home_dir) {
        return Ok(None);
    }
    let source = default_agy_config_dir(home_dir);
    let target = agent_agy_config_dir(agent_folder);
    create_dir_all_restricted(&source)?;
    if let Some(parent) = target.parent() {
        create_dir_all_restricted(parent)?;
    }

    let resolved_source = fs::canonicalize(&source)
        .map(|p| strip_windows_verbatim(&p))
        .map_err(|_| REQUEST_FAILED)?;
    let resolved_source_key = normalized_path_key(&resolved_source);
    let src_str = resolved_source.to_str().ok_or(REQUEST_FAILED)?;
    let dst_str = target.to_str().ok_or(REQUEST_FAILED)?;

    let mut backup_path: Option<PathBuf> = None;
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                if normalized_path_key(&target) == resolved_source_key {
                    return Ok(None);
                }
                return Err("operation_restricted");
            } else if !meta.is_dir() {
                return Err("operation_restricted");
            } else if config_dir_is_empty(&target)? {
                // An entry can appear after enumeration. remove_dir fails
                // in that case and never removes files written concurrently.
                fs::remove_dir(&target).map_err(|_| REQUEST_FAILED)?;
            } else {
                let backup = next_backup_path(target.parent().ok_or(REQUEST_FAILED)?)?;
                fs::rename(&target, &backup).map_err(|_| REQUEST_FAILED)?;
                backup_path = Some(backup);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }

    if create_directory_junction(src_str, dst_str).is_err() {
        if let Some(backup) = &backup_path {
            let _ = fs::rename(backup, &target);
        }
        return Err(REQUEST_FAILED);
    }
    Ok(backup_path)
}

pub(super) fn detach_shared_agy_config(
    agent_folder: &Path,
    home_dir: &Path,
    recreate_empty_dir: bool,
) -> Result<bool, &'static str> {
    let target = agent_agy_config_dir(agent_folder);
    let mut detached = false;
    match fs::symlink_metadata(&target) {
        Ok(meta) if is_symlink_or_reparse(&meta) => {
            if !is_shared_agy_config_linked(agent_folder, home_dir) {
                return Err("operation_restricted");
            }
            unlink_reparse_or_symlink(&target, &meta)?;
            detached = true;
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(REQUEST_FAILED),
    }
    if recreate_empty_dir {
        create_dir_all_restricted(&target)?;
    }
    Ok(detached)
}

fn unlink_reparse_or_symlink(target: &Path, meta: &fs::Metadata) -> Result<(), &'static str> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
        // symlink_metadata describes the link itself, even for directory junctions.
        if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
            fs::remove_dir(target).map_err(|_| REQUEST_FAILED)
        } else {
            fs::remove_file(target).map_err(|_| REQUEST_FAILED)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        fs::remove_file(target).map_err(|_| REQUEST_FAILED)
    }
}

fn config_dir_is_empty(dir: &Path) -> Result<bool, &'static str> {
    let mut empty = true;
    for entry in fs::read_dir(dir).map_err(|_| REQUEST_FAILED)? {
        entry.map_err(|_| REQUEST_FAILED)?;
        empty = false;
    }
    Ok(empty)
}

#[cfg(test)]
#[test]
fn config_directory_read_errors_do_not_imply_emptiness() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config");
    assert_eq!(config_dir_is_empty(&path), Err(REQUEST_FAILED));
    fs::write(&path, "existing local data").unwrap();
    assert_eq!(config_dir_is_empty(&path), Err(REQUEST_FAILED));
    assert_eq!(fs::read_to_string(&path).unwrap(), "existing local data");
}

fn next_backup_path(parent: &Path) -> Result<PathBuf, &'static str> {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for suffix in 0u32..100 {
        let name = if suffix == 0 {
            format!("config.isolated-backup-{ms}")
        } else {
            format!("config.isolated-backup-{ms}-{suffix}")
        };
        let candidate = parent.join(name);
        match fs::symlink_metadata(&candidate) {
            Ok(_) => continue,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(_) => return Err(REQUEST_FAILED),
        }
    }
    Err(REQUEST_FAILED)
}

pub(super) fn create_dir_all_restricted(path: &Path) -> Result<(), &'static str> {
    fs::create_dir_all(path).map_err(|_| REQUEST_FAILED)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Prepares managed subdirectories and ZCode's isolated credential secret file.
pub(super) fn prepare_harness_folder(
    config_dir: &Path,
    harness: &str,
    created: bool,
) -> Result<(), &'static str> {
    if created {
        create_dir_all_restricted(config_dir)?;
    }
    if harness == "antigravity" {
        create_dir_all_restricted(&config_dir.join(".gemini").join("antigravity-cli"))?;
    } else if harness == "zcode" {
        let v2_dir = config_dir.join(".zcode").join("v2");
        create_dir_all_restricted(&v2_dir)?;
        let source_file = v2_dir.join("credential-source");
        let cred_file = v2_dir.join("credentials.json");
        let secret_file = v2_dir.join("credential-secret");
        let has_source = fs::metadata(&source_file).is_ok_and(|m| m.is_file());
        let has_os_enc = read_small_regular_text(&cred_file)
            .map(|text| text.contains("enc:v2:os:"))
            .unwrap_or(false);
        if !has_source && !has_os_enc {
            let mut secret_bytes = [0u8; 32];
            getrandom::fill(&mut secret_bytes).map_err(|_| REQUEST_FAILED)?;
            let mut encoded = URL_SAFE_NO_PAD.encode(secret_bytes);
            zero_bytes(&mut secret_bytes);
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let write_res = match opts.open(&secret_file) {
                Ok(mut file) => file
                    .write_all(encoded.as_bytes())
                    .and_then(|()| file.sync_all())
                    .map_err(|_| REQUEST_FAILED),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                Err(_) => Err(REQUEST_FAILED),
            };
            zero_string(&mut encoded);
            write_res?;
        }
    }
    Ok(())
}

/// Read-only inspection of Antigravity file-backed OAuth token metadata.
/// Never reads the system keychain and never returns token secrets.
pub(super) fn probe_agy_folder(folder: &Path) -> AgyProbeSummary {
    let base = folder.join(".gemini").join("antigravity-cli");
    let unified = read_agy_token_summary(&base.join("antigravity-oauth-token-unified"));
    if unified.usable {
        return AgyProbeSummary {
            usable: true,
            email: unified.email,
        };
    }
    let legacy = read_agy_token_summary(&base.join("antigravity-oauth-token"));
    if legacy.usable {
        return AgyProbeSummary {
            usable: true,
            email: legacy.email,
        };
    }
    if unified.exists {
        return AgyProbeSummary {
            usable: false,
            email: unified.email,
        };
    }
    if legacy.exists {
        return AgyProbeSummary {
            usable: false,
            email: legacy.email,
        };
    }
    AgyProbeSummary::default()
}

struct TokenFileSummary {
    exists: bool,
    usable: bool,
    email: Option<String>,
}

fn read_agy_token_summary(file: &Path) -> TokenFileSummary {
    let Some(raw) = read_small_regular_text(file) else {
        return TokenFileSummary {
            exists: false,
            usable: false,
            email: None,
        };
    };
    let Some(parsed) = serde_json::from_str::<Value>(raw.trim()).ok() else {
        return TokenFileSummary {
            exists: true,
            usable: false,
            email: None,
        };
    };
    let Some(obj) = parsed.as_object() else {
        return TokenFileSummary {
            exists: true,
            usable: false,
            email: None,
        };
    };
    let Some(token) = obj.get("token").and_then(Value::as_object) else {
        return TokenFileSummary {
            exists: true,
            usable: false,
            email: None,
        };
    };
    let has_refresh = token
        .get("refresh_token")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let has_access = token
        .get("access_token")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !has_refresh && !has_access {
        return TokenFileSummary {
            exists: true,
            usable: false,
            email: None,
        };
    }

    let now_ms = Timestamp::now().as_millisecond();
    let expired = token
        .get("expiry")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<Timestamp>().ok())
        .map(Timestamp::as_millisecond)
        .filter(|&ms| ms > 0)
        .is_some_and(|expiry_ms| now_ms >= expiry_ms);

    let email = obj
        .get("id_token_email")
        .and_then(clean_email)
        .or_else(|| obj.get("email").and_then(clean_email))
        .or_else(|| obj.get("id_token").and_then(email_from_jwt))
        .or_else(|| token.get("id_token").and_then(email_from_jwt));

    TokenFileSummary {
        exists: true,
        usable: has_refresh || (has_access && !expired),
        email,
    }
}

fn read_small_regular_text(path: &Path) -> Option<String> {
    let lmeta = fs::symlink_metadata(path).ok()?;
    if !is_regular_single_link_file(&lmeta)
        || lmeta.len() == 0
        || lmeta.len() > MAX_TOKEN_FILE_BYTES
    {
        return None;
    }
    let file = File::open(path).ok()?;
    let fmeta = file.metadata().ok()?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() > MAX_TOKEN_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(65_536) as usize);
    file.take(MAX_TOKEN_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_TOKEN_FILE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn clean_email(value: &Value) -> Option<String> {
    let s = value.as_str()?.trim();
    if s.is_empty()
        || s.len() > 254
        || s.chars().any(|c| c.is_whitespace() || c.is_control())
        || contains_secret_pattern(s)
    {
        return None;
    }
    let (user, domain) = s.split_once('@')?;
    if user.is_empty() || domain.is_empty() || domain.contains('@') {
        return None;
    }
    Some(s.to_owned())
}

fn email_from_jwt(value: &Value) -> Option<String> {
    let raw = value.as_str()?;
    let mut parts = raw.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() || payload_b64.is_empty() {
        return None;
    }
    let decoded = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let json_val: Value = serde_json::from_slice(&decoded).ok()?;
    json_val.get("email").and_then(clean_email)
}

pub(super) fn generate_selection_key() -> Result<String, &'static str> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| REQUEST_FAILED)?;
    let mut out = String::with_capacity(48);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

pub(super) fn validate_agent_name(raw: Option<&Value>) -> Result<String, &'static str> {
    let s = raw.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > AGENT_NAME_CHARS
        || has_ascii_control(trimmed)
        || has_control_char(trimmed)
    {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

pub(super) fn added_agent_id(harness: &str, name: &str, taken: &[String]) -> String {
    let normalized: String = name.nfkd().collect();
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in normalized.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            slug.push(lower);
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    let base_raw: String = trimmed.chars().take(32).collect();
    let base = if base_raw.is_empty() {
        "agent".to_owned()
    } else {
        base_raw
    };
    let taken_set: HashSet<&str> = taken.iter().map(String::as_str).collect();
    for n in 1usize.. {
        let candidate_slug = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let id = format!("{harness}~{candidate_slug}");
        if !taken_set.contains(id.as_str()) {
            return id;
        }
    }
    unreachable!()
}

pub(super) fn next_agent_color(existing_added: &[Value]) -> &'static str {
    let mut taken: HashSet<&str> = HashSet::new();
    for (idx, item) in existing_added.iter().enumerate() {
        let color = item
            .get("color")
            .and_then(Value::as_str)
            .filter(|c| AGENT_COLORS.contains(c))
            .unwrap_or(AGENT_COLORS[idx % AGENT_COLORS.len()]);
        taken.insert(color);
    }
    AGENT_COLORS
        .iter()
        .copied()
        .find(|c| !taken.contains(*c))
        .unwrap_or(AGENT_COLORS[0])
}

pub(super) fn probe_to_wire(probe: Option<AgyProbeSummary>) -> Value {
    match probe {
        Some(p) => json!({
            "usable": p.usable,
            "email": p.email,
        }),
        None => Value::Null,
    }
}
