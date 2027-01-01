//! Official signed protocol-bridge verification, download, and atomic install
//! core for the native Rust desktop broker (`service = "providerBridge"`).

pub mod fs_ops;
pub mod manifest;
#[cfg(test)]
mod tests;

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, HeaderMap, HeaderValue, USER_AGENT};
use reqwest::redirect::Policy;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use fs_ops::{
    JsonRead, SafePathKind, SafePathState, check_safe_path, commit_version_dir_atomically,
    create_staging_dir, hex_lower, is_bridge_recalled, now_unix_ms,
    persist_bridge_registry_disabled, prune_old_versions, read_checked_file, read_json_file,
    validate_profile_root, verify_installed_binary_file, write_file_atomic,
};
use manifest::{
    ManifestEntry, ManifestFailureKind, is_entry_compatible, is_safe_https_url,
    is_safe_native_binary_name, is_safe_version_segment, is_sha256_hex,
    match_cached_signed_manifest, resolve_binary_urls, resolve_manifest_urls, sha256_eq_ct,
    updater_user_agent, validate_bridge_entry_compatibility, verify_entry_binary_signature,
    verify_release_manifest,
};

pub const PROTOCOL_BRIDGE_PLUGIN_ID: &str = "sh.kettu.protocol-bridge";
pub const PROTOCOL_BRIDGE_NAME: &str = "kettu-protocol-bridge";
pub const PROTOCOL_BRIDGE_PROTOCOL_VERSION: u64 = 1;
pub const NATIVE_PLUGINS_DIR: &str = "native-plugins";
pub const REGISTRY_FILE: &str = "registry.json";
pub const SIGNED_MANIFEST_CACHE_FILE: &str = ".signed-manifest.json";
pub const NATIVE_PLUGINS_MANIFEST_FILE: &str = "native-plugins-manifest.json";
pub const PLACEHOLDER_SHA256: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";
pub const DOWNLOADS_URL: &str = "https://download.kettu.sh";
pub const GITHUB_RELEASES_URL: &str = "https://github.com/Ariember/Oinas/releases";
pub const MAX_MANIFEST_BYTES: usize = 512 * 1024;
pub const MAX_NATIVE_BINARY_BYTES: u64 = 256 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(15);
const BINARY_STALL_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REDIRECTS: usize = 5;

const BRIDGE_VERSION_JSON: &str = include_str!("../../../../bridge/version.json");
const UPDATE_KEYS_JSON: &str = include_str!("../../../../../src/host-services/update-keys.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BridgePhase {
    Idle,
    Installing,
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeReason {
    Unsupported,
    NotInstalled,
    Offline,
    VersionMismatch,
    SignatureInvalid,
    VerificationFailed,
    InstallFailed,
    DownloadFailed,
}

impl BridgeReason {
    pub fn is_disk_failure(self) -> bool {
        matches!(
            self,
            Self::NotInstalled
                | Self::SignatureInvalid
                | Self::VerificationFailed
                | Self::VersionMismatch
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeSnapshotBody {
    pub supported: bool,
    pub installed: bool,
    pub version: String,
    pub state: BridgePhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<BridgeReason>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeSnapshot {
    pub revision: u64,
    #[serde(flatten)]
    pub body: BridgeSnapshotBody,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadRoute {
    pub download_source: String,
    pub cloud_enabled: bool,
    pub proxy_url: Option<String>,
    pub no_proxy: Option<String>,
}

impl DownloadRoute {
    pub fn from_settings(raw: &Value, settings: &Value) -> Self {
        let download_source = settings
            .pointer("/updates/source")
            .and_then(Value::as_str)
            .or_else(|| raw.pointer("/updates/source").and_then(Value::as_str))
            .filter(|s| matches!(*s, "auto" | "github"))
            .unwrap_or("auto")
            .to_owned();
        let cloud_enabled = settings
            .pointer("/cloud/enabled")
            .and_then(Value::as_bool)
            .or_else(|| raw.pointer("/cloud/enabled").and_then(Value::as_bool))
            .unwrap_or(false);
        let (proxy_url, no_proxy) = match raw.get("networkProxy").and_then(Value::as_object) {
            Some(obj) if !obj.contains_key("sealedUrl") => {
                let url = obj
                    .get("url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let no_proxy = obj
                    .get("noProxy")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                (url, no_proxy)
            }
            _ => (None, None),
        };
        Self {
            download_source,
            cloud_enabled,
            proxy_url,
            no_proxy,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedBridgeComponent {
    pub version: String,
    pub binary_name: String,
    pub binary_path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskInspection {
    Ok(VerifiedBridgeComponent),
    Missing,
    Corrupt(BridgeReason),
}

#[derive(Clone, Debug)]
pub struct InstallConfig {
    pub profile: PathBuf,
    pub app_version: String,
    pub pinned_bridge_version: String,
    pub platform: String,
    pub arch: String,
    pub route: DownloadRoute,
    pub keys: Vec<String>,
}

impl InstallConfig {
    pub fn for_local(profile: &Path, app_version: &str, raw: &Value, settings: &Value) -> Self {
        Self {
            profile: profile.to_path_buf(),
            app_version: app_version.to_owned(),
            pinned_bridge_version: pinned_bridge_version().to_owned(),
            platform: current_platform().to_owned(),
            arch: current_arch().to_owned(),
            route: DownloadRoute::from_settings(raw, settings),
            keys: default_release_keys().to_vec(),
        }
    }

    pub fn supported(&self) -> bool {
        is_bridge_platform_supported(&self.platform, &self.arch)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallError {
    Cancelled,
    Failed(BridgeReason),
}

#[derive(Debug)]
pub enum FetchError {
    Cancelled,
    HttpStatus(u16),
    TooLarge,
    Network,
    Io,
}

pub trait BridgeFetcher: Send + Sync {
    fn fetch_manifest_text(
        &self,
        url: &str,
        user_agent: &str,
        max_bytes: usize,
        route: &DownloadRoute,
        cancel: &AtomicBool,
    ) -> Result<String, FetchError>;

    fn download_to_file(
        &self,
        url: &str,
        user_agent: &str,
        dest: &Path,
        expected_size_bytes: u64,
        route: &DownloadRoute,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<(String, u64), FetchError>;
}

#[derive(Default)]
pub struct ReqwestBridgeFetcher;

impl ReqwestBridgeFetcher {
    fn build_client(route: &DownloadRoute, manifest: bool) -> Result<Client, FetchError> {
        let redirect_policy = Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                return attempt.error("too many redirects");
            }
            if !is_safe_https_url(attempt.url().as_str()) {
                return attempt.error("unsafe redirect url");
            }
            attempt.follow()
        });
        let mut builder = Client::builder()
            .https_only(true)
            .redirect(redirect_policy)
            .connect_timeout(CONNECT_TIMEOUT);
        builder = if manifest {
            builder.timeout(MANIFEST_TIMEOUT)
        } else {
            builder.timeout(BINARY_STALL_TIMEOUT)
        };
        if let Some(proxy_url) = route.proxy_url.as_deref() {
            let mut proxy = reqwest::Proxy::https(proxy_url).map_err(|_| FetchError::Network)?;
            if let Some(no_proxy) = route.no_proxy.as_deref() {
                proxy = proxy.no_proxy(reqwest::NoProxy::from_string(no_proxy));
            }
            builder = builder.proxy(proxy);
        }
        builder.build().map_err(|_| FetchError::Network)
    }
}

impl BridgeFetcher for ReqwestBridgeFetcher {
    fn fetch_manifest_text(
        &self,
        url: &str,
        user_agent: &str,
        max_bytes: usize,
        route: &DownloadRoute,
        cancel: &AtomicBool,
    ) -> Result<String, FetchError> {
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Cancelled);
        }
        if !is_safe_https_url(url) {
            return Err(FetchError::Network);
        }
        let client = Self::build_client(route, true)?;
        let mut headers = HeaderMap::new();
        if let Ok(ua) = HeaderValue::from_str(user_agent) {
            headers.insert(USER_AGENT, ua);
        }
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));

        let mut response = client
            .get(url)
            .headers(headers)
            .send()
            .map_err(|_| FetchError::Network)?;
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Cancelled);
        }
        if !response.status().is_success() {
            return Err(FetchError::HttpStatus(response.status().as_u16()));
        }

        let mut bytes = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(FetchError::Cancelled);
            }
            let n = response.read(&mut chunk).map_err(|_| FetchError::Network)?;
            if n == 0 {
                break;
            }
            if bytes.len().saturating_add(n) > max_bytes {
                return Err(FetchError::TooLarge);
            }
            bytes.extend_from_slice(&chunk[..n]);
        }
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Cancelled);
        }
        String::from_utf8(bytes).map_err(|_| FetchError::TooLarge)
    }

    fn download_to_file(
        &self,
        url: &str,
        user_agent: &str,
        dest: &Path,
        expected_size_bytes: u64,
        route: &DownloadRoute,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<(String, u64), FetchError> {
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Cancelled);
        }
        if !is_safe_https_url(url) {
            return Err(FetchError::Network);
        }
        let client = Self::build_client(route, false)?;
        let mut headers = HeaderMap::new();
        if let Ok(ua) = HeaderValue::from_str(user_agent) {
            headers.insert(USER_AGENT, ua);
        }
        let mut response = client
            .get(url)
            .headers(headers)
            .send()
            .map_err(|_| FetchError::Network)?;
        if cancel.load(Ordering::Acquire) {
            return Err(FetchError::Cancelled);
        }
        if !response.status().is_success() {
            return Err(FetchError::HttpStatus(response.status().as_u16()));
        }

        stream_reader_to_file(
            &mut response,
            dest,
            expected_size_bytes,
            cancel,
            on_progress,
        )
    }
}

/// Streams a binary payload into `dest`, computing SHA-256 on the fly and
/// enforcing cancellation and maximum byte bounds.
pub fn stream_reader_to_file<R: Read>(
    reader: &mut R,
    dest: &Path,
    expected_size_bytes: u64,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u8),
) -> Result<(String, u64), FetchError> {
    if cancel.load(Ordering::Acquire) {
        return Err(FetchError::Cancelled);
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|_| FetchError::Io)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut out = options.open(dest).map_err(|_| FetchError::Io)?;
    let max_allowed = expected_size_bytes.min(MAX_NATIVE_BINARY_BYTES);
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;
    let mut last_pct: u8 = 0;
    let mut buf = [0u8; 32 * 1024];

    on_progress(0);

    loop {
        if cancel.load(Ordering::Acquire) {
            drop(out);
            let _ = fs::remove_file(dest);
            return Err(FetchError::Cancelled);
        }
        let n = reader.read(&mut buf).map_err(|_| FetchError::Network)?;
        if n == 0 {
            break;
        }
        if cancel.load(Ordering::Acquire) {
            drop(out);
            let _ = fs::remove_file(dest);
            return Err(FetchError::Cancelled);
        }
        received = received.saturating_add(n as u64);
        if received > max_allowed {
            drop(out);
            let _ = fs::remove_file(dest);
            return Err(FetchError::TooLarge);
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|_| FetchError::Io)?;
        if expected_size_bytes > 0 {
            let pct = ((received.saturating_mul(100)) / expected_size_bytes).min(99) as u8;
            if pct != last_pct {
                last_pct = pct;
                on_progress(pct);
            }
        }
    }

    if cancel.load(Ordering::Acquire) {
        drop(out);
        let _ = fs::remove_file(dest);
        return Err(FetchError::Cancelled);
    }
    out.sync_all().map_err(|_| FetchError::Io)?;
    Ok((hex_lower(&hasher.finalize()), received))
}

pub fn pinned_bridge_version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            serde_json::from_str::<Value>(BRIDGE_VERSION_JSON)
                .ok()
                .and_then(|v| v.get("version")?.as_str().map(str::to_owned))
                .filter(|v| is_safe_version_segment(v))
                .unwrap_or_else(|| "0.2.0".to_owned())
        })
        .as_str()
}

pub fn default_release_keys() -> &'static [String] {
    static KEYS: OnceLock<Vec<String>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let Ok(doc) = serde_json::from_str::<Value>(UPDATE_KEYS_JSON) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for field in ["current", "next"] {
            if let Some(key) = doc
                .pointer(&format!("/release/{field}"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                out.push(key.to_owned());
            }
        }
        out
    })
}

pub fn current_platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

pub fn current_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    }
}

pub fn protocol_bridge_binary_name(platform: &str) -> &'static str {
    if platform == "win32" {
        "kettu-protocol-bridge.exe"
    } else {
        PROTOCOL_BRIDGE_NAME
    }
}

pub fn is_bridge_platform_supported(platform: &str, arch: &str) -> bool {
    matches!(platform, "darwin" | "linux" | "win32") && matches!(arch, "arm64" | "x64")
}

/// Read-only cryptographic verification of the installed protocol bridge on disk.
/// Never trusts `registry.json` alone; re-verifies the cached Ed25519-signed
/// manifest, pinned version, binary filename, size, SHA-256, optional binary
/// Ed25519 signature, symlink/hardlink hygiene, and active recall blocks.
pub fn inspect_installed_bridge(config: &InstallConfig) -> DiskInspection {
    if !config.supported() {
        return DiskInspection::Missing;
    }
    if validate_profile_root(&config.profile).is_err() {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    }

    let base_dir = config.profile.join(NATIVE_PLUGINS_DIR);
    match check_safe_path(&base_dir, SafePathKind::Dir) {
        SafePathState::Missing => return DiskInspection::Missing,
        SafePathState::Unsafe => return DiskInspection::Corrupt(BridgeReason::VerificationFailed),
        SafePathState::Ok => {}
    }

    let registry_path = base_dir.join(REGISTRY_FILE);
    match check_safe_path(&registry_path, SafePathKind::File) {
        SafePathState::Missing => return DiskInspection::Missing,
        SafePathState::Unsafe => return DiskInspection::Corrupt(BridgeReason::VerificationFailed),
        SafePathState::Ok => {}
    }

    let reg = match read_json_file(&registry_path) {
        JsonRead::Missing => return DiskInspection::Missing,
        JsonRead::Invalid => return DiskInspection::Corrupt(BridgeReason::VerificationFailed),
        JsonRead::Ok(val) => val,
    };
    if reg.get("version").and_then(Value::as_u64) != Some(1) {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    }
    let Some(plugins) = reg.get("plugins").and_then(Value::as_object) else {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    };
    let Some(entry) = plugins
        .get(PROTOCOL_BRIDGE_PLUGIN_ID)
        .and_then(Value::as_object)
    else {
        return DiskInspection::Missing;
    };
    if entry.get("installed") != Some(&Value::Bool(true)) {
        return DiskInspection::Missing;
    }

    let Some(version) = entry.get("version").and_then(Value::as_str) else {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    };
    let Some(binary_name) = entry.get("binaryName").and_then(Value::as_str) else {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    };
    let Some(sha256_raw) = entry.get("sha256").and_then(Value::as_str) else {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    };
    let sha256_lower = sha256_raw.to_ascii_lowercase();
    let Some(size_bytes) = entry.get("sizeBytes").and_then(Value::as_u64) else {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    };

    if !is_safe_version_segment(version)
        || !is_safe_native_binary_name(binary_name)
        || !is_sha256_hex(&sha256_lower)
        || sha256_lower == PLACEHOLDER_SHA256
        || size_bytes == 0
        || size_bytes > MAX_NATIVE_BINARY_BYTES
    {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    }

    let expected_binary = protocol_bridge_binary_name(&config.platform);
    if binary_name != expected_binary {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    }

    let plugin_dir = base_dir.join(PROTOCOL_BRIDGE_PLUGIN_ID);
    let version_dir = plugin_dir.join(version);
    let binary_path = version_dir.join(binary_name);

    match check_safe_path(&plugin_dir, SafePathKind::Dir) {
        SafePathState::Missing => return DiskInspection::Missing,
        SafePathState::Unsafe => return DiskInspection::Corrupt(BridgeReason::VerificationFailed),
        SafePathState::Ok => {}
    }
    match check_safe_path(&version_dir, SafePathKind::Dir) {
        SafePathState::Missing => return DiskInspection::Missing,
        SafePathState::Unsafe => return DiskInspection::Corrupt(BridgeReason::VerificationFailed),
        SafePathState::Ok => {}
    }
    match check_safe_path(&binary_path, SafePathKind::File) {
        SafePathState::Missing => return DiskInspection::Missing,
        SafePathState::Unsafe => return DiskInspection::Corrupt(BridgeReason::VerificationFailed),
        SafePathState::Ok => {}
    }

    let manifest_path = plugin_dir.join(SIGNED_MANIFEST_CACHE_FILE);
    if check_safe_path(&manifest_path, SafePathKind::File) != SafePathState::Ok {
        return DiskInspection::Corrupt(BridgeReason::SignatureInvalid);
    }
    let manifest_val = match read_json_file(&manifest_path) {
        JsonRead::Ok(val) => val,
        JsonRead::Missing | JsonRead::Invalid => {
            return DiskInspection::Corrupt(BridgeReason::SignatureInvalid);
        }
    };

    let signed_entry = match match_cached_signed_manifest(
        &manifest_val,
        version,
        &config.keys,
        &config.platform,
        &config.arch,
        expected_binary,
        &config.pinned_bridge_version,
    ) {
        Ok(e) => e,
        Err(reason) => return DiskInspection::Corrupt(reason),
    };

    if !sha256_eq_ct(&signed_entry.sha256.to_ascii_lowercase(), &sha256_lower)
        || signed_entry.size_bytes != size_bytes
    {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    }

    let Ok((verified_sha, verified_size)) =
        verify_installed_binary_file(&binary_path, &signed_entry.sha256, signed_entry.size_bytes)
    else {
        return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
    };

    if let Some(entry_sig) = signed_entry.signature.as_deref() {
        let Ok(Some(bytes)) = read_checked_file(&binary_path, MAX_NATIVE_BINARY_BYTES) else {
            return DiskInspection::Corrupt(BridgeReason::VerificationFailed);
        };
        if !verify_entry_binary_signature(
            &signed_entry.binary_name,
            &bytes,
            entry_sig,
            &config.keys,
        ) {
            return DiskInspection::Corrupt(BridgeReason::SignatureInvalid);
        }
    }

    if is_bridge_recalled(
        &config.profile,
        &base_dir,
        Some(&signed_entry.version),
        Some(&verified_sha),
    ) {
        return DiskInspection::Corrupt(BridgeReason::SignatureInvalid);
    }

    DiskInspection::Ok(VerifiedBridgeComponent {
        version: signed_entry.version,
        binary_name: signed_entry.binary_name,
        binary_path,
        sha256: verified_sha,
        size_bytes: verified_size,
    })
}

fn fetch_verified_manifest_entry(
    config: &InstallConfig,
    fetcher: &dyn BridgeFetcher,
    cancel: &AtomicBool,
) -> Result<(ManifestEntry, Value), InstallError> {
    let candidates = resolve_manifest_urls(&config.app_version, &config.route);
    let ua = updater_user_agent(&config.app_version, &config.platform, &config.arch);
    let expected_binary = protocol_bridge_binary_name(&config.platform);

    let mut untrusted = false;
    let mut version_mismatch = false;
    let mut invalid = false;

    for candidate in candidates {
        if cancel.load(Ordering::Acquire) {
            return Err(InstallError::Cancelled);
        }
        let text = match fetcher.fetch_manifest_text(
            &candidate.url,
            &ua,
            MAX_MANIFEST_BYTES,
            &config.route,
            cancel,
        ) {
            Ok(text) => text,
            Err(FetchError::Cancelled) => return Err(InstallError::Cancelled),
            Err(FetchError::TooLarge) => {
                invalid = true;
                continue;
            }
            Err(FetchError::HttpStatus(_) | FetchError::Network | FetchError::Io) => continue,
        };
        if cancel.load(Ordering::Acquire) {
            return Err(InstallError::Cancelled);
        }
        let Ok(raw_manifest) = serde_json::from_str::<Value>(&text) else {
            invalid = true;
            continue;
        };
        let verified =
            match verify_release_manifest(&raw_manifest, &config.keys, Some(&config.app_version)) {
                Ok(m) => m,
                Err(ManifestFailureKind::Untrusted) => {
                    untrusted = true;
                    continue;
                }
                Err(ManifestFailureKind::VersionMismatch) => {
                    version_mismatch = true;
                    continue;
                }
                Err(ManifestFailureKind::Invalid) => {
                    invalid = true;
                    continue;
                }
            };

        let Some(entry) = verified.plugins.into_iter().find(|entry| {
            entry.id == PROTOCOL_BRIDGE_PLUGIN_ID
                && is_entry_compatible(entry, &config.platform, &config.arch)
        }) else {
            return Err(InstallError::Failed(BridgeReason::VersionMismatch));
        };

        validate_bridge_entry_compatibility(
            &entry,
            &config.pinned_bridge_version,
            expected_binary,
            &config.pinned_bridge_version,
        )
        .map_err(InstallError::Failed)?;

        return Ok((entry, raw_manifest));
    }

    if cancel.load(Ordering::Acquire) {
        return Err(InstallError::Cancelled);
    }
    if untrusted {
        Err(InstallError::Failed(BridgeReason::SignatureInvalid))
    } else if version_mismatch || invalid {
        Err(InstallError::Failed(BridgeReason::VersionMismatch))
    } else {
        Err(InstallError::Failed(BridgeReason::Offline))
    }
}

/// Downloads, cryptographically verifies, atomically installs, and post-verifies
/// the official pinned protocol bridge component.
pub fn install_protocol_bridge(
    config: &InstallConfig,
    fetcher: &dyn BridgeFetcher,
    cancel: &AtomicBool,
    commit_lock: &Mutex<()>,
    on_progress: &mut dyn FnMut(u8),
) -> Result<VerifiedBridgeComponent, InstallError> {
    if cancel.load(Ordering::Acquire) {
        return Err(InstallError::Cancelled);
    }
    if !config.supported() {
        return Err(InstallError::Failed(BridgeReason::Unsupported));
    }
    if validate_profile_root(&config.profile).is_err() {
        return Err(InstallError::Failed(BridgeReason::InstallFailed));
    }

    let base_dir = config.profile.join(NATIVE_PLUGINS_DIR);
    if check_safe_path(&base_dir, SafePathKind::Dir) == SafePathState::Unsafe {
        return Err(InstallError::Failed(BridgeReason::InstallFailed));
    }
    if check_safe_path(&base_dir.join(REGISTRY_FILE), SafePathKind::File) == SafePathState::Unsafe {
        return Err(InstallError::Failed(BridgeReason::InstallFailed));
    }

    if is_bridge_recalled(
        &config.profile,
        &base_dir,
        Some(&config.pinned_bridge_version),
        None,
    ) {
        return Err(InstallError::Failed(BridgeReason::SignatureInvalid));
    }

    on_progress(0);
    let (entry, raw_manifest) = fetch_verified_manifest_entry(config, fetcher, cancel)?;
    if cancel.load(Ordering::Acquire) {
        return Err(InstallError::Cancelled);
    }

    if is_bridge_recalled(
        &config.profile,
        &base_dir,
        Some(&entry.version),
        Some(&entry.sha256),
    ) {
        return Err(InstallError::Failed(BridgeReason::SignatureInvalid));
    }

    let candidates = resolve_binary_urls(&entry, &config.route);
    if candidates.is_empty() {
        return Err(InstallError::Failed(BridgeReason::DownloadFailed));
    }
    let ua = updater_user_agent(&config.app_version, &config.platform, &config.arch);
    let tmp_root = base_dir.join(".tmp");
    let plugin_dir = base_dir.join(PROTOCOL_BRIDGE_PLUGIN_ID);
    let target_dir = plugin_dir.join(&entry.version);

    let mut integrity_or_trust_err: Option<BridgeReason> = None;

    for candidate in candidates {
        if cancel.load(Ordering::Acquire) {
            return Err(InstallError::Cancelled);
        }
        let staging_dir = create_staging_dir(&tmp_root, &entry.version)
            .map_err(|_| InstallError::Failed(BridgeReason::InstallFailed))?;
        let temp_binary = staging_dir.join(&entry.binary_name);

        let download_res = fetcher.download_to_file(
            &candidate.url,
            &ua,
            &temp_binary,
            entry.size_bytes,
            &config.route,
            cancel,
            on_progress,
        );
        let (actual_sha, actual_size) = match download_res {
            Ok(pair) => pair,
            Err(FetchError::Cancelled) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(InstallError::Cancelled);
            }
            Err(FetchError::TooLarge) => {
                let _ = fs::remove_dir_all(&staging_dir);
                integrity_or_trust_err = Some(BridgeReason::VerificationFailed);
                continue;
            }
            Err(FetchError::HttpStatus(_) | FetchError::Network | FetchError::Io) => {
                let _ = fs::remove_dir_all(&staging_dir);
                continue;
            }
        };

        if cancel.load(Ordering::Acquire) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(InstallError::Cancelled);
        }

        if actual_size != entry.size_bytes
            || !sha256_eq_ct(&actual_sha, &entry.sha256.to_ascii_lowercase())
        {
            let _ = fs::remove_dir_all(&staging_dir);
            integrity_or_trust_err = Some(BridgeReason::VerificationFailed);
            continue;
        }

        if let Some(entry_sig) = entry.signature.as_deref() {
            let sig_ok = read_checked_file(&temp_binary, MAX_NATIVE_BINARY_BYTES)
                .ok()
                .flatten()
                .is_some_and(|bytes| {
                    verify_entry_binary_signature(
                        &entry.binary_name,
                        &bytes,
                        entry_sig,
                        &config.keys,
                    )
                });
            if !sig_ok {
                let _ = fs::remove_dir_all(&staging_dir);
                integrity_or_trust_err = Some(BridgeReason::SignatureInvalid);
                continue;
            }
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if fs::set_permissions(&temp_binary, fs::Permissions::from_mode(0o755)).is_err() {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(InstallError::Failed(BridgeReason::InstallFailed));
            }
        }

        // Serialize disk commits and re-check cancellation inside the critical section.
        let commit_res: Result<(), InstallError> = (|| {
            let _guard = commit_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if cancel.load(Ordering::Acquire) {
                return Err(InstallError::Cancelled);
            }
            if check_safe_path(&plugin_dir, SafePathKind::Dir) == SafePathState::Unsafe {
                return Err(InstallError::Failed(BridgeReason::InstallFailed));
            }
            commit_version_dir_atomically(&staging_dir, &target_dir)
                .map_err(|_| InstallError::Failed(BridgeReason::InstallFailed))?;

            let keep_prev = persist_bridge_registry_disabled(
                &base_dir,
                &entry.version,
                &entry.binary_name,
                &actual_sha,
                actual_size,
                now_unix_ms(),
            )
            .map_err(|_| InstallError::Failed(BridgeReason::InstallFailed))?;

            let mut manifest_text = serde_json::to_string_pretty(&raw_manifest)
                .map_err(|_| InstallError::Failed(BridgeReason::InstallFailed))?;
            manifest_text.push('\n');
            let manifest_cache_path = plugin_dir.join(SIGNED_MANIFEST_CACHE_FILE);
            write_file_atomic(&manifest_cache_path, manifest_text.as_bytes())
                .map_err(|_| InstallError::Failed(BridgeReason::InstallFailed))?;

            let mut keep = vec![entry.version.as_str()];
            if let Some(prev) = keep_prev.as_deref() {
                keep.push(prev);
            }
            prune_old_versions(&plugin_dir, &keep);
            Ok(())
        })();

        let _ = fs::remove_dir_all(&staging_dir);
        commit_res?;

        if cancel.load(Ordering::Acquire) {
            return Err(InstallError::Cancelled);
        }

        // Mandatory post-install disk verification over the full trust chain.
        return match inspect_installed_bridge(config) {
            DiskInspection::Ok(verified) => {
                on_progress(100);
                Ok(verified)
            }
            DiskInspection::Corrupt(reason) => Err(InstallError::Failed(reason)),
            DiskInspection::Missing => Err(InstallError::Failed(BridgeReason::VerificationFailed)),
        };
    }

    if cancel.load(Ordering::Acquire) {
        return Err(InstallError::Cancelled);
    }
    if let Some(reason) = integrity_or_trust_err {
        Err(InstallError::Failed(reason))
    } else {
        Err(InstallError::Failed(BridgeReason::Offline))
    }
}
