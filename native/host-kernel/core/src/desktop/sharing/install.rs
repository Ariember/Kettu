//! Disk verification, HTTPS dual-route manifest/binary download, SHA-256 + Ed25519
//! verification, and atomic installation into `<profile>/native-plugins`.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::blocking::Client;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::fs_safe::{
    JsonRead, PathKind, SafePathStatus, check_safe_path, hash_file_sha256, hex_lower, is_inside,
    now_unix_ms, prune_old_versions, random_hex, read_bounded_file, read_json_file,
    replace_dir_atomic, validate_profile_root, write_file_atomic,
};
use super::manifest::{
    MAX_MANIFEST_BYTES, MAX_NATIVE_BINARY_BYTES, ManifestEntry, ManifestVerifyError,
    OFFICIAL_REMOTE_DESKTOP_PERMISSIONS, PLACEHOLDER_SHA256, REMOTE_DESKTOP_PLUGIN_ID,
    is_entry_compatible, is_safe_native_binary_name, is_safe_version_segment, is_sha256_hex_lower,
    match_cached_signed_manifest, resolve_binary_urls, resolve_channel_manifest_urls,
    resolve_release_manifest_urls, select_compatible_channel_release, sha256_equals,
    updater_user_agent, verify_channel_manifest, verify_entry_binary_signature,
    verify_release_manifest,
};
use super::parse::{
    ComponentFailureReason, DownloadRoute, OPERATION_RESTRICTED, REQUEST_FAILED, SharingReason,
    expected_remote_desktop_binary_name,
};

pub(super) const NATIVE_PLUGINS_DIR: &str = "native-plugins";
pub(super) const REGISTRY_FILE: &str = "registry.json";
pub(super) const SIGNED_MANIFEST_CACHE_FILE: &str = ".signed-manifest.json";

const CONNECT_TIMEOUT_SECS: u64 = 15;
const STREAM_READ_TIMEOUT_SECS: u64 = 20;

/// Cryptographically verified on-disk Remote Desktop component.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VerifiedInstalledComponent {
    pub(super) version: String,
    pub(super) binary_name: String,
    pub(super) binary_path: PathBuf,
    pub(super) sha256: String,
    pub(super) size_bytes: u64,
    pub(super) permissions: Vec<String>,
}

/// Read-only disk inspection result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DiskInspection {
    Ok(VerifiedInstalledComponent),
    Missing,
    Corrupt(ComponentFailureReason),
}

/// HTTP response abstraction for HTTPS fetching and deterministic unit tests.
pub(super) struct FetchResponse {
    pub(super) status: u16,
    pub(super) body: Box<dyn Read + Send>,
}

impl FetchResponse {
    pub(super) fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Error returned by an HTTP fetch attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FetchError {
    Aborted,
    Network,
}

/// Pluggable HTTPS fetcher (defaulting to `ReqwestFetcher` with strict `https_only(true)`).
pub(super) trait Fetcher: Send + Sync {
    fn get(
        &self,
        url: &str,
        user_agent: &str,
        accept: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<FetchResponse, FetchError>;
}

/// Production HTTPS-only blocking fetcher built on `reqwest` + `rustls`.
pub(super) struct ReqwestFetcher;

impl Fetcher for ReqwestFetcher {
    fn get(
        &self,
        url: &str,
        user_agent: &str,
        accept: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<FetchResponse, FetchError> {
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Aborted);
        }
        let client = Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .timeout(Duration::from_secs(STREAM_READ_TIMEOUT_SECS))
            .build()
            .map_err(|_| FetchError::Network)?;
        let mut req = client.get(url).header("User-Agent", user_agent);
        if let Some(value) = accept {
            req = req.header("Accept", value);
        }
        let resp = req.send().map_err(|_| {
            if cancel.load(Ordering::Acquire) {
                FetchError::Aborted
            } else {
                FetchError::Network
            }
        })?;
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Aborted);
        }
        let status = resp.status().as_u16();
        Ok(FetchResponse {
            status,
            body: Box::new(resp),
        })
    }
}

/// Configuration for inspecting or installing the Remote Desktop native component.
pub(super) struct InstallContext<'a> {
    pub(super) profile: &'a Path,
    pub(super) platform: &'a str,
    pub(super) arch: &'a str,
    pub(super) app_version: &'a str,
    pub(super) host_protocol_version: Option<u32>,
    pub(super) keys: &'a [String],
    pub(super) route: &'a DownloadRoute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InstallFailure {
    Aborted,
    OperationRestricted,
    Reason(SharingReason),
}

struct StagingCleanup(PathBuf);

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn native_plugins_dir(profile: &Path) -> Result<PathBuf, &'static str> {
    validate_profile_root(profile)?;
    Ok(profile.join(NATIVE_PLUGINS_DIR))
}

/// Read-only cryptographic verification of the installed `sh.kettu.remote-desktop` binary.
/// Never trusts `registry.json` alone: requires `.signed-manifest.json`, verifies its Ed25519
/// signature, checks platform/arch/protocol/minKettuVersion/filename/size/SHA-256, and
/// verifies optional entry-level Ed25519 binary signatures against the actual bytes on disk.
pub(super) fn inspect_installed_remote_desktop(
    profile: &Path,
    platform: &str,
    arch: &str,
    app_version: &str,
    host_protocol_version: Option<u32>,
    keys: &[String],
) -> DiskInspection {
    let Ok(base_dir) = native_plugins_dir(profile) else {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    };

    match check_safe_path(&base_dir, PathKind::Dir) {
        SafePathStatus::Missing => return DiskInspection::Missing,
        SafePathStatus::Unsafe => {
            return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
        }
        SafePathStatus::Ok => {}
    }

    let registry_path = base_dir.join(REGISTRY_FILE);
    match check_safe_path(&registry_path, PathKind::File) {
        SafePathStatus::Missing => return DiskInspection::Missing,
        SafePathStatus::Unsafe => {
            return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
        }
        SafePathStatus::Ok => {}
    }

    let reg_value = match read_json_file(&registry_path) {
        JsonRead::Missing => return DiskInspection::Missing,
        JsonRead::Invalid => {
            return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
        }
        JsonRead::Ok(val) => val,
    };

    let Some(reg_obj) = reg_value.as_object() else {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    };
    if reg_obj.get("version").and_then(Value::as_u64) != Some(1) {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    }
    let Some(plugins_obj) = reg_obj.get("plugins").and_then(Value::as_object) else {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    };

    let Some(entry_obj) = plugins_obj
        .get(REMOTE_DESKTOP_PLUGIN_ID)
        .and_then(Value::as_object)
    else {
        return DiskInspection::Missing;
    };
    if entry_obj.get("installed").and_then(Value::as_bool) != Some(true) {
        return DiskInspection::Missing;
    }

    let Some(version) = entry_obj.get("version").and_then(Value::as_str) else {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    };
    let Some(binary_name) = entry_obj.get("binaryName").and_then(Value::as_str) else {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    };
    let Some(sha256) = entry_obj.get("sha256").and_then(Value::as_str) else {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    };
    let Some(size_bytes) = entry_obj.get("sizeBytes").and_then(Value::as_u64) else {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    };

    let sha256_lower = sha256.to_ascii_lowercase();
    if !is_safe_version_segment(version)
        || !is_safe_native_binary_name(binary_name)
        || !is_sha256_hex_lower(&sha256_lower)
        || sha256_lower == PLACEHOLDER_SHA256
        || size_bytes == 0
        || size_bytes > MAX_NATIVE_BINARY_BYTES
    {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    }

    let expected_binary = expected_remote_desktop_binary_name(platform);
    if binary_name != expected_binary {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    }

    let plugin_dir = base_dir.join(REMOTE_DESKTOP_PLUGIN_ID);
    let version_dir = plugin_dir.join(version);
    let binary_path = version_dir.join(binary_name);
    if !is_inside(&binary_path, &plugin_dir) {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    }

    match check_safe_path(&plugin_dir, PathKind::Dir) {
        SafePathStatus::Missing => return DiskInspection::Missing,
        SafePathStatus::Unsafe => {
            return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
        }
        SafePathStatus::Ok => {}
    }
    match check_safe_path(&version_dir, PathKind::Dir) {
        SafePathStatus::Missing => return DiskInspection::Missing,
        SafePathStatus::Unsafe => {
            return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
        }
        SafePathStatus::Ok => {}
    }
    match check_safe_path(&binary_path, PathKind::File) {
        SafePathStatus::Missing => return DiskInspection::Missing,
        SafePathStatus::Unsafe => {
            return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
        }
        SafePathStatus::Ok => {}
    }

    let manifest_path = plugin_dir.join(SIGNED_MANIFEST_CACHE_FILE);
    if check_safe_path(&manifest_path, PathKind::File) != SafePathStatus::Ok {
        return DiskInspection::Corrupt(ComponentFailureReason::SignatureInvalid);
    }
    let manifest_value = match read_json_file(&manifest_path) {
        JsonRead::Ok(val) => val,
        JsonRead::Missing | JsonRead::Invalid => {
            return DiskInspection::Corrupt(ComponentFailureReason::SignatureInvalid);
        }
    };

    let signed_entry = match match_cached_signed_manifest(
        &manifest_value,
        version,
        keys,
        app_version,
        platform,
        arch,
        expected_binary,
        host_protocol_version,
    ) {
        Ok(entry) => entry,
        Err(reason) => return DiskInspection::Corrupt(reason),
    };

    if !sha256_equals(&signed_entry.sha256, &sha256_lower) || signed_entry.size_bytes != size_bytes
    {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    }

    let Ok((actual_sha256, actual_size)) = hash_file_sha256(&binary_path, MAX_NATIVE_BINARY_BYTES)
    else {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    };
    if actual_size != signed_entry.size_bytes
        || !sha256_equals(&actual_sha256, &signed_entry.sha256)
    {
        return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
    }

    if let Some(entry_sig) = &signed_entry.signature {
        let Ok(bytes) = read_bounded_file(&binary_path, MAX_NATIVE_BINARY_BYTES) else {
            return DiskInspection::Corrupt(ComponentFailureReason::VerificationFailed);
        };
        if !verify_entry_binary_signature(&signed_entry.binary_name, &bytes, entry_sig, keys) {
            return DiskInspection::Corrupt(ComponentFailureReason::SignatureInvalid);
        }
    }

    let granted_permissions = signed_entry
        .permissions
        .iter()
        .filter(|perm| OFFICIAL_REMOTE_DESKTOP_PERMISSIONS.contains(&perm.as_str()))
        .cloned()
        .collect();

    DiskInspection::Ok(VerifiedInstalledComponent {
        version: signed_entry.version,
        binary_name: signed_entry.binary_name,
        binary_path,
        sha256: actual_sha256,
        size_bytes: actual_size,
        permissions: granted_permissions,
    })
}

/// Verifies on disk that `registry.json` explicitly persists `enabled: false` for Remote Desktop.
pub(super) fn verify_registry_disabled_on_disk(profile: &Path) -> bool {
    let Ok(base_dir) = native_plugins_dir(profile) else {
        return false;
    };
    let registry_path = base_dir.join(REGISTRY_FILE);
    let JsonRead::Ok(val) = read_json_file(&registry_path) else {
        return false;
    };
    val.pointer("/plugins/sh.kettu.remote-desktop/enabled")
        .and_then(Value::as_bool)
        == Some(false)
}

fn read_bounded_response(
    mut reader: Box<dyn Read + Send>,
    max_bytes: u64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, InstallFailure> {
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(InstallFailure::Aborted);
        }
        let n = reader.read(&mut buf).map_err(|_| {
            if cancel.load(Ordering::Acquire) {
                InstallFailure::Aborted
            } else {
                InstallFailure::Reason(SharingReason::Offline)
            }
        })?;
        if n == 0 {
            break;
        }
        if (out.len() as u64).saturating_add(n as u64) > max_bytes {
            return Err(InstallFailure::Reason(SharingReason::VerificationFailed));
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

enum ManifestFetchOutcome {
    Ok(ManifestEntry, Value),
    Untrusted,
    InvalidOrVersionMismatch,
    Network,
    Aborted,
}

fn fetch_signed_channel_entry(
    ctx: &InstallContext<'_>,
    fetcher: &dyn Fetcher,
    cancel: &AtomicBool,
) -> ManifestFetchOutcome {
    let candidates = resolve_channel_manifest_urls(REMOTE_DESKTOP_PLUGIN_ID, ctx.route);
    let ua = updater_user_agent(ctx.app_version, ctx.platform, ctx.arch);
    let mut untrusted = false;
    let mut invalid = false;

    for candidate in candidates {
        if cancel.load(Ordering::Acquire) {
            return ManifestFetchOutcome::Aborted;
        }
        let resp = match fetcher.get(&candidate.url, &ua, Some("application/json"), cancel) {
            Ok(resp) => resp,
            Err(FetchError::Aborted) => return ManifestFetchOutcome::Aborted,
            Err(FetchError::Network) => continue,
        };
        if !resp.is_ok() {
            continue;
        }
        let bytes = match read_bounded_response(resp.body, MAX_MANIFEST_BYTES, cancel) {
            Ok(bytes) => bytes,
            Err(InstallFailure::Aborted) => return ManifestFetchOutcome::Aborted,
            Err(_) => {
                invalid = true;
                continue;
            }
        };
        let Ok(raw_json) = serde_json::from_slice::<Value>(&bytes) else {
            invalid = true;
            continue;
        };
        match verify_channel_manifest(&raw_json, ctx.keys, Some(REMOTE_DESKTOP_PLUGIN_ID)) {
            Ok(manifest) => {
                let Some(compatible) = select_compatible_channel_release(
                    &manifest,
                    ctx.platform,
                    ctx.arch,
                    ctx.host_protocol_version,
                    ctx.app_version,
                ) else {
                    return ManifestFetchOutcome::InvalidOrVersionMismatch;
                };
                if !compatible.official
                    || compatible.sha256.eq_ignore_ascii_case(PLACEHOLDER_SHA256)
                {
                    return ManifestFetchOutcome::Untrusted;
                }
                if compatible.binary_name != expected_remote_desktop_binary_name(ctx.platform) {
                    return ManifestFetchOutcome::InvalidOrVersionMismatch;
                }
                return ManifestFetchOutcome::Ok(compatible, raw_json);
            }
            Err(ManifestVerifyError::Untrusted) => untrusted = true,
            Err(ManifestVerifyError::Invalid | ManifestVerifyError::VersionMismatch) => {
                invalid = true;
            }
        }
    }

    if untrusted {
        ManifestFetchOutcome::Untrusted
    } else if invalid {
        ManifestFetchOutcome::InvalidOrVersionMismatch
    } else {
        ManifestFetchOutcome::Network
    }
}

fn fetch_signed_release_entry(
    ctx: &InstallContext<'_>,
    fetcher: &dyn Fetcher,
    cancel: &AtomicBool,
) -> ManifestFetchOutcome {
    let candidates = resolve_release_manifest_urls(ctx.app_version, ctx.route);
    let ua = updater_user_agent(ctx.app_version, ctx.platform, ctx.arch);
    let mut untrusted = false;
    let mut invalid = false;

    for candidate in candidates {
        if cancel.load(Ordering::Acquire) {
            return ManifestFetchOutcome::Aborted;
        }
        let resp = match fetcher.get(&candidate.url, &ua, Some("application/json"), cancel) {
            Ok(resp) => resp,
            Err(FetchError::Aborted) => return ManifestFetchOutcome::Aborted,
            Err(FetchError::Network) => continue,
        };
        if !resp.is_ok() {
            continue;
        }
        let bytes = match read_bounded_response(resp.body, MAX_MANIFEST_BYTES, cancel) {
            Ok(bytes) => bytes,
            Err(InstallFailure::Aborted) => return ManifestFetchOutcome::Aborted,
            Err(_) => {
                invalid = true;
                continue;
            }
        };
        let Ok(raw_json) = serde_json::from_slice::<Value>(&bytes) else {
            invalid = true;
            continue;
        };
        match verify_release_manifest(&raw_json, ctx.keys, Some(ctx.app_version)) {
            Ok(manifest) => {
                let Some(matching) = manifest.plugins.into_iter().find(|entry| {
                    entry.id == REMOTE_DESKTOP_PLUGIN_ID
                        && is_entry_compatible(entry, ctx.platform, ctx.arch, false)
                }) else {
                    return ManifestFetchOutcome::InvalidOrVersionMismatch;
                };
                if !matching.official || matching.sha256.eq_ignore_ascii_case(PLACEHOLDER_SHA256) {
                    return ManifestFetchOutcome::Untrusted;
                }
                if let Some(proto) = ctx.host_protocol_version
                    && (proto < matching.min_protocol_version
                        || proto > matching.max_protocol_version)
                {
                    return ManifestFetchOutcome::InvalidOrVersionMismatch;
                }
                if matching.binary_name != expected_remote_desktop_binary_name(ctx.platform) {
                    return ManifestFetchOutcome::InvalidOrVersionMismatch;
                }
                return ManifestFetchOutcome::Ok(matching, raw_json);
            }
            Err(ManifestVerifyError::Untrusted) => untrusted = true,
            Err(ManifestVerifyError::Invalid | ManifestVerifyError::VersionMismatch) => {
                invalid = true;
            }
        }
    }

    if untrusted {
        ManifestFetchOutcome::Untrusted
    } else if invalid {
        ManifestFetchOutcome::InvalidOrVersionMismatch
    } else {
        ManifestFetchOutcome::Network
    }
}

fn fetch_verified_remote_desktop_entry(
    ctx: &InstallContext<'_>,
    fetcher: &dyn Fetcher,
    cancel: &AtomicBool,
) -> Result<(ManifestEntry, Value), InstallFailure> {
    let channel_network_err;
    match fetch_signed_channel_entry(ctx, fetcher, cancel) {
        ManifestFetchOutcome::Ok(entry, raw) => return Ok((entry, raw)),
        ManifestFetchOutcome::Aborted => return Err(InstallFailure::Aborted),
        ManifestFetchOutcome::Untrusted => {
            return Err(InstallFailure::Reason(SharingReason::SignatureInvalid));
        }
        ManifestFetchOutcome::InvalidOrVersionMismatch => channel_network_err = false,
        ManifestFetchOutcome::Network => channel_network_err = true,
    }

    match fetch_signed_release_entry(ctx, fetcher, cancel) {
        ManifestFetchOutcome::Ok(entry, raw) => Ok((entry, raw)),
        ManifestFetchOutcome::Aborted => Err(InstallFailure::Aborted),
        ManifestFetchOutcome::Untrusted => {
            Err(InstallFailure::Reason(SharingReason::SignatureInvalid))
        }
        ManifestFetchOutcome::InvalidOrVersionMismatch => {
            Err(InstallFailure::Reason(SharingReason::VersionMismatch))
        }
        ManifestFetchOutcome::Network => {
            if channel_network_err {
                Err(InstallFailure::Reason(SharingReason::Offline))
            } else {
                Err(InstallFailure::Reason(SharingReason::VersionMismatch))
            }
        }
    }
}

fn create_staging_file(path: &Path) -> io::Result<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

fn stream_download_to_temp(
    mut reader: Box<dyn Read + Send>,
    temp_binary: &Path,
    expected_size: u64,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u8),
) -> Result<(String, u64), InstallFailure> {
    if cancel.load(Ordering::Acquire) {
        return Err(InstallFailure::Aborted);
    }
    let mut out = create_staging_file(temp_binary)
        .map_err(|_| InstallFailure::Reason(SharingReason::InstallFailed))?;
    let max_allowed = expected_size.min(MAX_NATIVE_BINARY_BYTES);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut received: u64 = 0;
    let mut last_pct: u8 = 0;
    on_progress(0);

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(InstallFailure::Aborted);
        }
        let n = reader.read(&mut buf).map_err(|_| {
            if cancel.load(Ordering::Acquire) {
                InstallFailure::Aborted
            } else {
                InstallFailure::Reason(SharingReason::Offline)
            }
        })?;
        if n == 0 {
            break;
        }
        received = received.saturating_add(n as u64);
        if received > max_allowed {
            return Err(InstallFailure::Reason(SharingReason::VerificationFailed));
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|_| InstallFailure::Reason(SharingReason::InstallFailed))?;

        let pct = if expected_size > 0 {
            ((received.saturating_mul(100)) / expected_size).min(99) as u8
        } else {
            0
        };
        if pct != last_pct {
            last_pct = pct;
            on_progress(pct);
        }
    }

    out.sync_all()
        .map_err(|_| InstallFailure::Reason(SharingReason::InstallFailed))?;
    Ok((hex_lower(&hasher.finalize()), received))
}

fn load_existing_registry_plugins(
    registry_path: &Path,
) -> Result<Map<String, Value>, &'static str> {
    match read_json_file(registry_path) {
        JsonRead::Ok(Value::Object(mut root))
            if root.get("version").and_then(Value::as_u64) == Some(1) =>
        {
            match root.remove("plugins") {
                Some(Value::Object(plugins)) => Ok(plugins),
                _ => Err(OPERATION_RESTRICTED),
            }
        }
        JsonRead::Missing => Ok(Map::new()),
        _ => Err(OPERATION_RESTRICTED),
    }
}

fn persist_registry_disabled(
    base_dir: &Path,
    entry: &ManifestEntry,
    actual_sha256: &str,
    actual_size: u64,
    now_ms: i64,
) -> Result<Option<String>, &'static str> {
    let _guard = crate::desktop::PLUGIN_REGISTRY
        .lock()
        .map_err(|_| REQUEST_FAILED)?;
    let registry_path = base_dir.join(REGISTRY_FILE);
    let mut plugins = load_existing_registry_plugins(&registry_path)?;

    let prior = plugins
        .get(REMOTE_DESKTOP_PLUGIN_ID)
        .and_then(Value::as_object)
        .cloned();
    let prior_version = prior
        .as_ref()
        .and_then(|p| p.get("version"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let keep_previous = prior_version
        .as_deref()
        .filter(|v| *v != entry.version && is_safe_version_segment(v))
        .map(str::to_owned);

    let (prev_ver, prev_bin, prev_sha, prev_size) = if keep_previous.is_some() {
        (
            keep_previous
                .clone()
                .map(Value::String)
                .unwrap_or(Value::Null),
            prior
                .as_ref()
                .and_then(|p| p.get("binaryName").cloned())
                .unwrap_or(Value::Null),
            prior
                .as_ref()
                .and_then(|p| p.get("sha256").cloned())
                .unwrap_or(Value::Null),
            prior
                .as_ref()
                .and_then(|p| p.get("sizeBytes").cloned())
                .unwrap_or(Value::Null),
        )
    } else {
        (
            prior
                .as_ref()
                .and_then(|p| p.get("previousVersion").cloned())
                .unwrap_or(Value::Null),
            prior
                .as_ref()
                .and_then(|p| p.get("previousBinaryName").cloned())
                .unwrap_or(Value::Null),
            prior
                .as_ref()
                .and_then(|p| p.get("previousSha256").cloned())
                .unwrap_or(Value::Null),
            prior
                .as_ref()
                .and_then(|p| p.get("previousSizeBytes").cloned())
                .unwrap_or(Value::Null),
        )
    };

    let installed_at = prior
        .as_ref()
        .and_then(|p| p.get("installedAt"))
        .and_then(Value::as_i64)
        .unwrap_or(now_ms);

    let record = json!({
        "installed": true,
        "enabled": false,
        "version": entry.version,
        "binaryName": entry.binary_name,
        "sha256": actual_sha256,
        "sizeBytes": actual_size,
        "previousVersion": prev_ver,
        "previousBinaryName": prev_bin,
        "previousSha256": prev_sha,
        "previousSizeBytes": prev_size,
        "installedAt": installed_at,
        "updatedAt": now_ms,
    });
    plugins.insert(REMOTE_DESKTOP_PLUGIN_ID.to_owned(), record);

    let file = json!({
        "version": 1,
        "plugins": Value::Object(plugins),
    });
    let mut serialized = serde_json::to_vec_pretty(&file).map_err(|_| REQUEST_FAILED)?;
    serialized.push(b'\n');
    write_file_atomic(&registry_path, &serialized)?;
    Ok(keep_previous)
}

fn write_cached_signed_manifest(base_dir: &Path, raw_manifest: &Value) -> Result<(), &'static str> {
    let plugin_dir = base_dir.join(REMOTE_DESKTOP_PLUGIN_ID);
    if check_safe_path(&plugin_dir, PathKind::Dir) == SafePathStatus::Unsafe {
        return Err(OPERATION_RESTRICTED);
    }
    let manifest_path = plugin_dir.join(SIGNED_MANIFEST_CACHE_FILE);
    let mut serialized = serde_json::to_vec_pretty(raw_manifest).map_err(|_| REQUEST_FAILED)?;
    serialized.push(b'\n');
    write_file_atomic(&manifest_path, &serialized)
}

/// Executes the full verified official install pipeline for `sh.kettu.remote-desktop`:
/// 1. Validates profile and `native-plugins` path safety (no symlinks/reparse/hardlinks).
/// 2. Fetches & Ed25519-verifies channel v2 manifest (or release v1 fallback).
/// 3. Streams binary download to `.tmp` staging with progress callbacks and hard size ceiling.
/// 4. Verifies exact size, constant-time SHA-256, and optional entry Ed25519 signature.
/// 5. Sets executable permissions on Unix and atomically swaps `<version>` directory.
/// 6. Persists `registry.json` with `enabled: false`, re-reads disk to verify disabled state,
///    and caches the raw signed manifest to `.signed-manifest.json`.
pub(super) fn install_remote_desktop(
    ctx: &InstallContext<'_>,
    fetcher: &dyn Fetcher,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u8),
) -> Result<(), InstallFailure> {
    let base_dir =
        native_plugins_dir(ctx.profile).map_err(|_| InstallFailure::OperationRestricted)?;
    if check_safe_path(&base_dir, PathKind::Dir) == SafePathStatus::Unsafe
        || check_safe_path(&base_dir.join(REGISTRY_FILE), PathKind::File) == SafePathStatus::Unsafe
    {
        return Err(InstallFailure::OperationRestricted);
    }

    let (entry, raw_manifest) = fetch_verified_remote_desktop_entry(ctx, fetcher, cancel)?;
    if cancel.load(Ordering::Acquire) {
        return Err(InstallFailure::Aborted);
    }

    let candidates = resolve_binary_urls(&entry.urls, ctx.route);
    if candidates.is_empty() {
        return Err(InstallFailure::Reason(SharingReason::InstallFailed));
    }

    let ua = updater_user_agent(ctx.app_version, ctx.platform, ctx.arch);
    let tmp_root = base_dir.join(".tmp");
    let plugin_dir = base_dir.join(REMOTE_DESKTOP_PLUGIN_ID);
    let target_dir = plugin_dir.join(&entry.version);
    if !is_inside(&target_dir, &plugin_dir) {
        return Err(InstallFailure::Reason(SharingReason::VerificationFailed));
    }

    let mut trust_or_integrity_err: Option<SharingReason> = None;
    let mut downloaded: Option<(String, u64)> = None;

    for candidate in candidates {
        if cancel.load(Ordering::Acquire) {
            return Err(InstallFailure::Aborted);
        }
        let rand =
            random_hex(6).map_err(|_| InstallFailure::Reason(SharingReason::InstallFailed))?;
        let staging_dir = tmp_root.join(format!(
            "{}-{}-{}",
            REMOTE_DESKTOP_PLUGIN_ID, entry.version, rand
        ));
        let _cleanup = StagingCleanup(staging_dir.clone());
        let temp_binary = staging_dir.join(&entry.binary_name);

        let resp = match fetcher.get(&candidate.url, &ua, None, cancel) {
            Ok(resp) => resp,
            Err(FetchError::Aborted) => return Err(InstallFailure::Aborted),
            Err(FetchError::Network) => continue,
        };
        if !resp.is_ok() {
            continue;
        }

        let (actual_sha256, actual_size) = match stream_download_to_temp(
            resp.body,
            &temp_binary,
            entry.size_bytes,
            cancel,
            on_progress,
        ) {
            Ok(pair) => pair,
            Err(InstallFailure::Aborted) => return Err(InstallFailure::Aborted),
            Err(InstallFailure::Reason(SharingReason::VerificationFailed)) => {
                trust_or_integrity_err = Some(SharingReason::VerificationFailed);
                continue;
            }
            Err(_) => continue,
        };

        if cancel.load(Ordering::Acquire) {
            return Err(InstallFailure::Aborted);
        }
        on_progress(100);

        if actual_size != entry.size_bytes || !sha256_equals(&actual_sha256, &entry.sha256) {
            trust_or_integrity_err = Some(SharingReason::VerificationFailed);
            continue;
        }

        if let Some(entry_sig) = &entry.signature {
            let bytes = read_bounded_file(&temp_binary, MAX_NATIVE_BINARY_BYTES)
                .map_err(|_| InstallFailure::Reason(SharingReason::VerificationFailed))?;
            if cancel.load(Ordering::Acquire) {
                return Err(InstallFailure::Aborted);
            }
            if !verify_entry_binary_signature(&entry.binary_name, &bytes, entry_sig, ctx.keys) {
                trust_or_integrity_err = Some(SharingReason::SignatureInvalid);
                continue;
            }
        }

        #[cfg(unix)]
        if ctx.platform != "win32" {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp_binary, fs::Permissions::from_mode(0o755))
                .map_err(|_| InstallFailure::Reason(SharingReason::InstallFailed))?;
        }

        if cancel.load(Ordering::Acquire) {
            return Err(InstallFailure::Aborted);
        }

        replace_dir_atomic(&staging_dir, &target_dir)
            .map_err(|_| InstallFailure::Reason(SharingReason::InstallFailed))?;
        downloaded = Some((actual_sha256, actual_size));
        break;
    }

    let Some((actual_sha256, actual_size)) = downloaded else {
        return Err(InstallFailure::Reason(
            trust_or_integrity_err.unwrap_or(SharingReason::Offline),
        ));
    };

    if cancel.load(Ordering::Acquire) {
        return Err(InstallFailure::Aborted);
    }

    let keep_previous = persist_registry_disabled(
        &base_dir,
        &entry,
        &actual_sha256,
        actual_size,
        now_unix_ms(),
    )
    .map_err(|_| InstallFailure::Reason(SharingReason::InstallFailed))?;

    if !verify_registry_disabled_on_disk(ctx.profile) {
        return Err(InstallFailure::Reason(SharingReason::InstallFailed));
    }

    write_cached_signed_manifest(&base_dir, &raw_manifest)
        .map_err(|_| InstallFailure::Reason(SharingReason::InstallFailed))?;

    let mut keep_versions: Vec<&str> = vec![entry.version.as_str()];
    if let Some(prev) = keep_previous.as_deref() {
        keep_versions.push(prev);
    }
    prune_old_versions(&plugin_dir, &keep_versions);
    Ok(())
}
