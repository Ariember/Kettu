//! Kettu Sharing API (`<base>/api/v1/shares`) client, proxy-aware OAuth token
//! acquisition, and unanswered publish reconciliation.
//!
//! Mirrors `src/host-services/sharing/kettu.ts`, `src/host-services/sharing/unanswered.ts`,
//! and `src/shared/kettu-hosts.ts` (`guardKettuFetch`).

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::Url;
use reqwest::blocking::{Client, ClientBuilder};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::redirect::Policy;
use serde_json::{Map, Value, json};

use crate::desktop::account::oauth::{self, Access};
use crate::desktop::account::store::{
    ACCOUNT_VERSION, AccountLoadState, MAX_STORED_TOKEN_CHARS, StoredAccount, account_file,
    check_dir_or_missing, check_profile_dir, check_store_file, is_regular_single_link_file,
    is_symlink_or_reparse, json_i64_opt, json_safe_u64, read_account_state, read_checked_file,
    sha256_hex, utf16_len, write_file_atomic,
};
use crate::desktop::account::vault::{
    CredentialCipher, SecretBytes, SystemCredentialCipher, open_account_token, seal_account_token,
    zero_bytes, zero_string,
};

use super::effective_cloud_enabled;
use super::store::{
    ShareAccess, SharingError, SharingFailure, UnansweredPublish, is_access_code, is_kettu_page,
    page_url,
};

pub const DEFAULT_KETTU_BASE: &str = "https://www.kettu.sh";
pub const TIMEOUT_MS: u64 = 120_000;
pub const METADATA_TIMEOUT_MS: u64 = 30_000;
pub const SETTLE_TIMEOUT_MS: u64 = 15_000;
pub const SETTLED_AFTER_MS: u64 = 15_000;

const DESKTOP_CLIENT_ID: &str = "kettu-desktop";
const OAUTH_TOKEN_PATH: &str = "/api/oauth/token";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const OAUTH_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_ACCESS_TOKEN_CHARS: usize = 8192;
const MAX_SEALED_PROXY_CHARS: usize = 16_384;
const EXPIRY_MARGIN_MS: i64 = 60_000;
const MAX_EXPIRES_IN_SECS: f64 = 365.0 * 24.0 * 3600.0;
const MAX_LOCK_FILE_BYTES: u64 = 4 * 1024;
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(40);
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(50);
const LOCK_STALE_MS: i64 = 180_000;
const LOCK_CORRUPT_GRACE_MS: i64 = 2_000;
const EARLIER_MS: i64 = 2 * 60_000;
const LATER_MS: i64 = 4 * 60_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KettuPage {
    pub id: String,
    pub url: String,
    pub bytes: u64,
    pub created_at: Option<u64>,
    pub publish_id: Option<Option<String>>,
    pub access: ShareAccess,
    pub code: Option<String>,
    pub code_locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KettuPages {
    pub pages: Vec<KettuPage>,
    pub used: u64,
    pub limit: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KettuAccessResult {
    pub access: ShareAccess,
    pub code: Option<String>,
    pub code_locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedResult {
    pub url: String,
    pub ref_id: String,
    pub access: ShareAccess,
    pub code: Option<String>,
}

pub struct KettuHttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

pub struct KettuRequestSpec<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub token: &'a str,
    pub extra_headers: &'a [(&'a str, &'a str)],
    pub body: Option<(&'a str, Vec<u8>)>,
    pub timeout_ms: u64,
}

pub trait KettuTransport: Sync {
    fn send(
        &self,
        spec: KettuRequestSpec<'_>,
        cancelled: &AtomicBool,
    ) -> Result<KettuHttpResponse, SharingError>;
}

/// Resolved outbound HTTP proxy route. Proxy URLs are held in scrubbing memory and never logged.
pub(crate) enum ProxyRoute {
    Direct,
    HttpProxy(SecretBytes),
}

impl std::fmt::Debug for ProxyRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Direct => f.write_str("ProxyRoute::Direct"),
            Self::HttpProxy(_) => f.write_str("ProxyRoute::HttpProxy(<redacted>)"),
        }
    }
}

/// Resolves the outbound HTTP proxy policy for `target_url` from raw desktop settings
/// (`networkProxy`, legacy `proxy`, and environment variables) without leaking credentials.
pub(crate) fn resolve_proxy_for_url(
    raw_settings: &Value,
    target_url: &Url,
    cipher: &dyn CredentialCipher,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<ProxyRoute, SharingError> {
    if let Some(cfg) = raw_settings.get("networkProxy").filter(|v| !v.is_null()) {
        let obj = cfg
            .as_object()
            .ok_or_else(|| SharingError::new(SharingFailure::Unavailable))?;
        return resolve_settings_proxy_obj(obj, target_url, cipher, env_lookup, false);
    }
    if let Some(cfg) = raw_settings.get("proxy").filter(|v| !v.is_null()) {
        let obj = cfg
            .as_object()
            .ok_or_else(|| SharingError::new(SharingFailure::Unavailable))?;
        return resolve_settings_proxy_obj(obj, target_url, cipher, env_lookup, true);
    }
    resolve_env_proxy(target_url, env_lookup)
}

fn resolve_settings_proxy_obj(
    obj: &Map<String, Value>,
    target_url: &Url,
    cipher: &dyn CredentialCipher,
    env_lookup: &dyn Fn(&str) -> Option<String>,
    allow_empty_manual_url: bool,
) -> Result<ProxyRoute, SharingError> {
    if let Some(mode_val) = obj.get("mode").filter(|v| !v.is_null()) {
        let mode = mode_val
            .as_str()
            .ok_or_else(|| SharingError::new(SharingFailure::Unavailable))?;
        match mode {
            "off" | "direct" => return Ok(ProxyRoute::Direct),
            "environment" => return resolve_env_proxy(target_url, env_lookup),
            "manual" | "custom" => {}
            _ => return Err(SharingError::new(SharingFailure::Unavailable)),
        }
    }
    if let Some(no_proxy) = obj.get("noProxy").and_then(Value::as_str)
        && matches_no_proxy(target_url, no_proxy)
    {
        return Ok(ProxyRoute::Direct);
    }
    if let Some(sealed_val) = obj.get("sealedUrl").filter(|v| !v.is_null()) {
        let sealed = sealed_val
            .as_str()
            .filter(|s| !s.is_empty() && utf16_len(s) <= MAX_SEALED_PROXY_CHARS)
            .ok_or_else(|| SharingError::new(SharingFailure::Unavailable))?;
        if !cipher.available() || cipher.plain_text() {
            return Err(SharingError::new(SharingFailure::Unavailable));
        }
        let ciphertext = STANDARD
            .decode(sealed.as_bytes())
            .map_err(|_| SharingError::new(SharingFailure::Unavailable))?;
        let decrypted = SecretBytes::new(
            cipher
                .decrypt(&ciphertext)
                .map_err(|_| SharingError::new(SharingFailure::Unavailable))?,
        );
        let url_str = decrypted
            .as_str()
            .map_err(|_| SharingError::new(SharingFailure::Unavailable))?;
        return parse_proxy_url(url_str);
    }
    if obj.get("sealed").is_some_and(|v| !v.is_null()) {
        return Err(SharingError::new(SharingFailure::Unavailable));
    }
    if let Some(url_val) = obj.get("url").filter(|v| !v.is_null()) {
        let raw_url = url_val
            .as_str()
            .ok_or_else(|| SharingError::new(SharingFailure::Unavailable))?;
        if raw_url.trim().is_empty() {
            return if allow_empty_manual_url {
                Ok(ProxyRoute::Direct)
            } else {
                Err(SharingError::new(SharingFailure::Unavailable))
            };
        }
        return parse_proxy_url(raw_url);
    }
    if allow_empty_manual_url {
        Ok(ProxyRoute::Direct)
    } else {
        Err(SharingError::new(SharingFailure::Unavailable))
    }
}

fn resolve_env_proxy(
    target_url: &Url,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<ProxyRoute, SharingError> {
    let no_proxy = env_lookup("NO_PROXY")
        .filter(|v| !v.trim().is_empty())
        .or_else(|| env_lookup("no_proxy"))
        .unwrap_or_default();
    if matches_no_proxy(target_url, &no_proxy) {
        return Ok(ProxyRoute::Direct);
    }
    let vars: &[&str] = if target_url.scheme() == "https" {
        &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
    } else {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    for var in vars {
        if let Some(raw) = env_lookup(var) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return parse_proxy_url(trimmed);
            }
        }
    }
    Ok(ProxyRoute::Direct)
}

fn parse_proxy_url(raw: &str) -> Result<ProxyRoute, SharingError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(SharingError::new(SharingFailure::Unavailable));
    }
    let mut candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = match Url::parse(&candidate) {
        Ok(url) => url,
        Err(_) => {
            zero_string(&mut candidate);
            return Err(SharingError::new(SharingFailure::Unavailable));
        }
    };
    zero_string(&mut candidate);
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(SharingError::new(SharingFailure::Unavailable));
    }
    Ok(ProxyRoute::HttpProxy(SecretBytes::new(
        String::from(parsed).into_bytes(),
    )))
}

pub(crate) fn matches_no_proxy(url: &Url, no_proxy: &str) -> bool {
    let Some(raw_host) = url.host_str() else {
        return false;
    };
    let host_norm = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let port = url.port_or_known_default();
    for raw in no_proxy.split([',', ';', ' ', '\t', '\n', '\r']) {
        let entry = raw.trim().to_ascii_lowercase();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" {
            return true;
        }
        let (pattern_host, pattern_port) = split_no_proxy_host_port(&entry);
        if let Some(p) = pattern_port
            && Some(p) != port
        {
            continue;
        }
        let bare = pattern_host
            .trim_start_matches("*.")
            .trim_start_matches('.')
            .trim_end_matches('.');
        if bare.is_empty() {
            continue;
        }
        if host_norm == bare
            || host_norm
                .strip_suffix(bare)
                .is_some_and(|prefix| prefix.ends_with('.'))
        {
            return true;
        }
    }
    false
}

fn split_no_proxy_host_port(entry: &str) -> (&str, Option<u16>) {
    if let Some(rest) = entry.strip_prefix('[')
        && let Some((addr, after)) = rest.split_once(']')
    {
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (addr, port);
    }
    if let Some((host, port_str)) = entry.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (host, Some(port));
    }
    (entry, None)
}

pub(crate) fn apply_proxy(
    builder: ClientBuilder,
    route: &ProxyRoute,
) -> Result<ClientBuilder, SharingError> {
    match route {
        ProxyRoute::Direct => Ok(builder.no_proxy()),
        ProxyRoute::HttpProxy(secret) => {
            let url_str = secret
                .as_str()
                .map_err(|_| SharingError::new(SharingFailure::Unavailable))?;
            let proxy = reqwest::Proxy::all(url_str)
                .map_err(|_| SharingError::new(SharingFailure::Network))?;
            Ok(builder.proxy(proxy))
        }
    }
}

pub struct ReqwestKettuTransport {
    raw_settings: Value,
}

impl ReqwestKettuTransport {
    pub fn new(raw_settings: Value) -> Self {
        Self { raw_settings }
    }

    fn build_client(&self, target_url: &Url, timeout_ms: u64) -> Result<Client, SharingError> {
        let route = resolve_proxy_for_url(
            &self.raw_settings,
            target_url,
            &SystemCredentialCipher,
            &|key| std::env::var(key).ok(),
        )?;
        let builder = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(Duration::from_millis(timeout_ms));
        apply_proxy(builder, &route)?
            .build()
            .map_err(|_| SharingError::new(SharingFailure::Network))
    }
}

impl KettuTransport for ReqwestKettuTransport {
    fn send(
        &self,
        spec: KettuRequestSpec<'_>,
        cancelled: &AtomicBool,
    ) -> Result<KettuHttpResponse, SharingError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(SharingError::new(SharingFailure::Network));
        }
        let target_url =
            Url::parse(spec.url).map_err(|_| SharingError::new(SharingFailure::Failed))?;
        let client = self.build_client(&target_url, spec.timeout_ms)?;
        let method = match spec.method {
            "GET" => reqwest::Method::GET,
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            "PATCH" => reqwest::Method::PATCH,
            "DELETE" => reqwest::Method::DELETE,
            _ => return Err(SharingError::new(SharingFailure::Failed)),
        };
        let mut req = client
            .request(method, target_url)
            .header(ACCEPT, "application/json")
            .header(AUTHORIZATION, format!("Bearer {}", spec.token));
        for &(k, v) in spec.extra_headers {
            req = req.header(k, v);
        }
        if let Some((content_type, bytes)) = spec.body {
            req = req.header(CONTENT_TYPE, content_type).body(bytes);
        }
        let mut resp = match req.send() {
            Ok(resp) => resp,
            Err(err) => {
                let uncertain = !err.is_connect();
                return Err(if uncertain {
                    SharingError::uncertain(SharingFailure::Network)
                } else {
                    SharingError::new(SharingFailure::Network)
                });
            }
        };
        let status = resp.status();
        if status.is_redirection() {
            return Err(SharingError::new(SharingFailure::Network));
        }
        let mut body = Vec::new();
        if (&mut resp)
            .take((MAX_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut body)
            .is_err()
        {
            return Err(if status.is_success() {
                SharingError::uncertain(SharingFailure::Network)
            } else {
                SharingError::new(SharingFailure::Network)
            });
        }
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(SharingError::uncertain(SharingFailure::Failed));
        }
        Ok(KettuHttpResponse {
            status: status.as_u16(),
            body,
        })
    }
}

/// Resolves the validated Kettu base origin (`https://www.kettu.sh` unless overridden
/// by a valid `KETTU_ACCOUNT_URL`).
pub fn resolve_kettu_base(env_override: Option<&str>) -> String {
    if let Some(raw) = env_override.map(str::trim).filter(|s| !s.is_empty())
        && let Ok(parsed) = Url::parse(raw)
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.query().is_none()
        && parsed.fragment().is_none()
        && parsed.path().trim_end_matches('/').is_empty()
    {
        let ok = parsed.scheme() == "https"
            || (parsed.scheme() == "http"
                && parsed
                    .host_str()
                    .is_some_and(|h| h == "localhost" || h.ends_with(".localhost")));
        if ok {
            return parsed.origin().ascii_serialization();
        }
    }
    DEFAULT_KETTU_BASE.to_owned()
}

/// Guards every Kettu URL against cloud-off, credential injection, and origin escape.
pub fn validate_kettu_request_url(
    url: &str,
    base: &str,
    cloud_enabled: bool,
) -> Result<(), SharingError> {
    if !cloud_enabled {
        return Err(SharingError::new(SharingFailure::Network));
    }
    let target = Url::parse(url).map_err(|_| SharingError::new(SharingFailure::Failed))?;
    let base_url = Url::parse(base).map_err(|_| SharingError::new(SharingFailure::Failed))?;
    if !target.username().is_empty()
        || target.password().is_some()
        || target.origin() != base_url.origin()
    {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    Ok(())
}

/// Optional external OAuth token provider hook for tests or custom token acquisition.
pub trait KettuTokenProvider: Send + Sync {
    fn access_token(
        &self,
        profile: &Path,
        raw_settings: &Value,
        expected_account_id: &str,
        force_refresh: bool,
    ) -> Result<SecretBytes, SharingError>;
}

/// Transport for Kettu OAuth refresh-token exchange (`POST {base}/api/oauth/token`).
pub(crate) trait OAuthRefreshTransport: Sync {
    fn post_refresh(
        &self,
        endpoint: &Url,
        proxy: &ProxyRoute,
        form_body: &SecretBytes,
    ) -> Result<KettuHttpResponse, SharingError>;
}

struct ReqwestOAuthRefreshTransport;

impl OAuthRefreshTransport for ReqwestOAuthRefreshTransport {
    fn post_refresh(
        &self,
        endpoint: &Url,
        proxy: &ProxyRoute,
        form_body: &SecretBytes,
    ) -> Result<KettuHttpResponse, SharingError> {
        let builder = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(OAUTH_REQUEST_TIMEOUT);
        let client = apply_proxy(builder, proxy)?
            .build()
            .map_err(|_| SharingError::new(SharingFailure::Network))?;

        let mut resp = client
            .post(endpoint.clone())
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form_body.as_bytes().to_vec())
            .send()
            .map_err(|_| SharingError::new(SharingFailure::Network))?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(SharingError::new(SharingFailure::Network));
        }
        let mut raw = Vec::new();
        let read_res = (&mut resp)
            .take((MAX_TOKEN_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut raw);
        if read_res.is_err() || raw.len() > MAX_TOKEN_RESPONSE_BYTES {
            zero_bytes(&mut raw);
            return Err(SharingError::new(SharingFailure::Network));
        }
        Ok(KettuHttpResponse {
            status: status.as_u16(),
            body: raw,
        })
    }
}

struct CachedKettuToken {
    token: SecretBytes,
    expires_at: i64,
    account_id: String,
    grant: String,
}

type TokenCacheSlot = Arc<Mutex<Option<Arc<CachedKettuToken>>>>;

fn token_cache_key(profile: &Path, base: &str) -> (PathBuf, String) {
    let canonical = fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf());
    #[cfg(windows)]
    let norm = PathBuf::from(canonical.to_string_lossy().to_ascii_lowercase());
    #[cfg(not(windows))]
    let norm = canonical;
    (norm, base.to_ascii_lowercase())
}

fn configured_token_slot(profile: &Path, base: &str) -> TokenCacheSlot {
    static CACHE: OnceLock<Mutex<HashMap<(PathBuf, String), TokenCacheSlot>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = token_cache_key(profile, base);
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(guard.entry(key).or_default())
}

fn can_use_direct_official_oauth(
    base: &str,
    raw_settings: &Value,
    proxy: &ProxyRoute,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> bool {
    if base != DEFAULT_KETTU_BASE || !matches!(proxy, ProxyRoute::Direct) {
        return false;
    }
    if raw_settings
        .get("networkProxy")
        .is_some_and(|v| !v.is_null())
    {
        return false;
    }
    if let Some(proxy_cfg) = raw_settings.get("proxy").filter(|v| !v.is_null()) {
        let Some(mode) = proxy_cfg.get("mode").and_then(Value::as_str) else {
            return false;
        };
        if !matches!(mode, "off" | "environment") {
            return false;
        }
    }
    if let Some(raw_env) = env_lookup("KETTU_ACCOUNT_URL") {
        let trimmed = raw_env.trim().trim_end_matches('/');
        if !trimmed.is_empty() && trimmed != DEFAULT_KETTU_BASE {
            return false;
        }
    }
    true
}

/// Runs a Kettu sharing API call with OAuth access token acquisition and one automatic
/// retry on 401 unauthorized, verifying account identity and cloud state before and after.
pub fn with_kettu_token<T>(
    profile: &Path,
    raw_settings: &Value,
    expected_account_id: &str,
    cloud_enabled: bool,
    call: impl FnMut(&str) -> Result<T, SharingError>,
) -> Result<T, SharingError> {
    with_kettu_token_using(
        profile,
        raw_settings,
        expected_account_id,
        cloud_enabled,
        None,
        call,
    )
}

/// Runs a Kettu sharing API call using an optional custom [`KettuTokenProvider`] hook,
/// defaulting to official `account::oauth::access` on direct official configurations and
/// native proxy/base-aware OAuth refresh when custom proxies or `KETTU_ACCOUNT_URL` apply.
pub fn with_kettu_token_using<T>(
    profile: &Path,
    raw_settings: &Value,
    expected_account_id: &str,
    cloud_enabled: bool,
    provider: Option<&dyn KettuTokenProvider>,
    call: impl FnMut(&str) -> Result<T, SharingError>,
) -> Result<T, SharingError> {
    let base = resolve_kettu_base(std::env::var("KETTU_ACCOUNT_URL").ok().as_deref());
    with_kettu_token_at(
        profile,
        raw_settings,
        &base,
        expected_account_id,
        cloud_enabled,
        provider,
        &SystemCredentialCipher,
        None,
        &|key| std::env::var(key).ok(),
        &now_unix_ms,
        call,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn with_kettu_token_at<T>(
    profile: &Path,
    raw_settings: &Value,
    base: &str,
    expected_account_id: &str,
    cloud_enabled: bool,
    provider: Option<&dyn KettuTokenProvider>,
    cipher: &dyn CredentialCipher,
    refresh_transport: Option<&dyn OAuthRefreshTransport>,
    env_lookup: &dyn Fn(&str) -> Option<String>,
    now_ms: &dyn Fn() -> i64,
    mut call: impl FnMut(&str) -> Result<T, SharingError>,
) -> Result<T, SharingError> {
    if !cloud_enabled {
        return Err(SharingError::new(SharingFailure::SignedOut));
    }
    match effective_cloud_enabled(raw_settings) {
        Ok(true) => {}
        Ok(false) => return Err(SharingError::new(SharingFailure::SignedOut)),
        Err(_) => return Err(SharingError::new(SharingFailure::Unavailable)),
    }
    check_profile_dir(profile).map_err(|_| SharingError::new(SharingFailure::Unavailable))?;
    let acc_file = account_file(profile);
    check_store_file(&acc_file).map_err(|_| SharingError::new(SharingFailure::Unavailable))?;

    let check_owner = || -> Result<(), SharingError> {
        match read_account_state(profile) {
            AccountLoadState::SignedIn(acc) if acc.profile.id == expected_account_id => Ok(()),
            AccountLoadState::SignedIn(_) => Err(SharingError::new(SharingFailure::OtherAccount)),
            AccountLoadState::SignedOut => Err(SharingError::new(SharingFailure::SignedOut)),
            AccountLoadState::Unavailable => Err(SharingError::new(SharingFailure::Unavailable)),
        }
    };
    check_owner()?;

    if let Some(custom) = provider {
        for attempt in 0..2 {
            check_owner()?;
            let secret =
                custom.access_token(profile, raw_settings, expected_account_id, attempt > 0)?;
            let token_str = secret
                .as_str()
                .map_err(|_| SharingError::new(SharingFailure::SignedOut))?;
            match call(token_str) {
                Ok(value) => {
                    check_owner()?;
                    return Ok(value);
                }
                Err(err) if err.unauthorized && attempt == 0 => continue,
                Err(err) => return Err(err),
            }
        }
        return Err(SharingError::new(SharingFailure::SignedOut));
    }

    let endpoint_str = format!("{base}{OAUTH_TOKEN_PATH}");
    validate_kettu_request_url(&endpoint_str, base, cloud_enabled)?;
    let endpoint =
        Url::parse(&endpoint_str).map_err(|_| SharingError::new(SharingFailure::Failed))?;
    let proxy = resolve_proxy_for_url(raw_settings, &endpoint, cipher, env_lookup)?;

    if refresh_transport.is_none()
        && can_use_direct_official_oauth(base, raw_settings, &proxy, env_lookup)
    {
        let mut refused: Option<Arc<Access>> = None;
        let mut conflict_retried = false;
        for attempt in 0..2 {
            check_owner()?;
            let access = loop {
                match oauth::access(profile, raw_settings, refused.as_deref()) {
                    Ok(acc) => break acc,
                    Err("conflict") if !conflict_retried => {
                        conflict_retried = true;
                        refused = None;
                        check_owner()?;
                        continue;
                    }
                    Err("operation_restricted") => {
                        return Err(SharingError::new(SharingFailure::SignedOut));
                    }
                    Err("unsupported_op") => {
                        return Err(SharingError::new(SharingFailure::Unavailable));
                    }
                    Err(_) => {
                        return Err(SharingError::new(SharingFailure::Network));
                    }
                }
            };
            if !access.matches_account(expected_account_id) {
                return Err(SharingError::new(SharingFailure::OtherAccount));
            }
            let token_str = access
                .token
                .as_str()
                .map_err(|_| SharingError::new(SharingFailure::SignedOut))?;
            match call(token_str) {
                Ok(value) => {
                    check_owner()?;
                    return Ok(value);
                }
                Err(err) if err.unauthorized && attempt == 0 => {
                    refused = Some(access);
                }
                Err(err) => return Err(err),
            }
        }
        return Err(SharingError::new(SharingFailure::SignedOut));
    }

    let transport: &dyn OAuthRefreshTransport =
        refresh_transport.unwrap_or(&ReqwestOAuthRefreshTransport);
    let mut refused: Option<Arc<CachedKettuToken>> = None;
    let mut conflict_retried = false;
    for attempt in 0..2 {
        check_owner()?;
        let access = loop {
            match acquire_configured_kettu_token(
                profile,
                base,
                &endpoint,
                &proxy,
                expected_account_id,
                refused.as_deref(),
                cipher,
                transport,
                now_ms,
            ) {
                Ok(tok) => break tok,
                Err(OAuthAcquireError::Conflict) if !conflict_retried => {
                    conflict_retried = true;
                    refused = None;
                    check_owner()?;
                    continue;
                }
                Err(OAuthAcquireError::Conflict) => {
                    return Err(SharingError::new(SharingFailure::Network));
                }
                Err(OAuthAcquireError::Sharing(err)) => return Err(err),
            }
        };
        if access.account_id != expected_account_id {
            return Err(SharingError::new(SharingFailure::OtherAccount));
        }
        let token_str = access
            .token
            .as_str()
            .map_err(|_| SharingError::new(SharingFailure::SignedOut))?;
        match call(token_str) {
            Ok(value) => {
                check_owner()?;
                return Ok(value);
            }
            Err(err) if err.unauthorized && attempt == 0 => {
                refused = Some(access);
            }
            Err(err) => return Err(err),
        }
    }
    Err(SharingError::new(SharingFailure::SignedOut))
}

enum OAuthAcquireError {
    Conflict,
    Sharing(SharingError),
}

#[allow(clippy::too_many_arguments)]
fn acquire_configured_kettu_token(
    profile: &Path,
    base: &str,
    endpoint: &Url,
    proxy: &ProxyRoute,
    expected_account_id: &str,
    refused: Option<&CachedKettuToken>,
    cipher: &dyn CredentialCipher,
    transport: &dyn OAuthRefreshTransport,
    now_ms: &dyn Fn() -> i64,
) -> Result<Arc<CachedKettuToken>, OAuthAcquireError> {
    let slot = configured_token_slot(profile, base);
    let mut cache = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = cache.as_ref()
        && now_ms() < existing.expires_at
        && !refused.is_some_and(|old| std::ptr::eq(old, existing.as_ref()))
        && let AccountLoadState::SignedIn(acc) = read_account_state(profile)
        && existing.account_id == expected_account_id
        && acc.profile.id == expected_account_id
        && existing.grant == sha256_hex(acc.token.as_bytes())
    {
        return Ok(Arc::clone(existing));
    }
    *cache = None;

    let _lock = acquire_refresh_lock(profile, now_ms)?;
    let file = account_file(profile);
    check_profile_dir(profile)
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Unavailable)))?;
    check_store_file(&file)
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Unavailable)))?;

    let original = match read_account_state(profile) {
        AccountLoadState::SignedIn(acc) if acc.profile.id == expected_account_id => acc,
        AccountLoadState::SignedIn(_) => {
            return Err(OAuthAcquireError::Sharing(SharingError::new(
                SharingFailure::OtherAccount,
            )));
        }
        AccountLoadState::SignedOut => {
            return Err(OAuthAcquireError::Sharing(SharingError::new(
                SharingFailure::SignedOut,
            )));
        }
        AccountLoadState::Unavailable => {
            return Err(OAuthAcquireError::Sharing(SharingError::new(
                SharingFailure::Unavailable,
            )));
        }
    };

    let refresh_token = open_and_validate_refresh_token(&original, cipher)?;
    let refresh_str = refresh_token
        .as_str()
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::SignedOut)))?;
    let form_body = SecretBytes::new(
        form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "refresh_token")
            .append_pair("client_id", DESKTOP_CLIENT_ID)
            .append_pair("refresh_token", refresh_str)
            .finish()
            .into_bytes(),
    );
    drop(refresh_token);

    let mut response = transport
        .post_refresh(endpoint, proxy, &form_body)
        .map_err(OAuthAcquireError::Sharing)?;
    drop(form_body);

    let parsed = parse_oauth_token_response(&response, &original.profile.id, now_ms());
    zero_bytes(&mut response.body);
    let parsed = parsed.map_err(OAuthAcquireError::Sharing)?;

    let grant = persist_rotated_grant(profile, &file, &original, parsed.refresh_token, cipher)?;
    let next = Arc::new(CachedKettuToken {
        token: parsed.access_token,
        expires_at: parsed.expires_at,
        account_id: original.profile.id,
        grant,
    });
    *cache = Some(Arc::clone(&next));
    Ok(next)
}

fn open_and_validate_refresh_token(
    stored: &StoredAccount,
    cipher: &dyn CredentialCipher,
) -> Result<SecretBytes, OAuthAcquireError> {
    let opened = open_account_token(stored, cipher).map_err(|code| {
        let failure = if code == "operation_restricted" {
            SharingFailure::SignedOut
        } else {
            SharingFailure::Unavailable
        };
        OAuthAcquireError::Sharing(SharingError::new(failure))
    })?;
    let valid = opened
        .as_str()
        .is_ok_and(|s| is_valid_oauth_token_text(s, MAX_STORED_TOKEN_CHARS));
    if !valid {
        return Err(OAuthAcquireError::Sharing(SharingError::new(
            SharingFailure::SignedOut,
        )));
    }
    Ok(opened)
}

fn is_valid_oauth_token_text(text: &str, max_utf16: usize) -> bool {
    let len = utf16_len(text);
    len > 0 && len <= max_utf16 && !text.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

struct ParsedOAuthToken {
    access_token: SecretBytes,
    refresh_token: SecretBytes,
    expires_at: i64,
}

fn parse_oauth_token_response(
    response: &KettuHttpResponse,
    expected_account_id: &str,
    now_ms: i64,
) -> Result<ParsedOAuthToken, SharingError> {
    if (300..400).contains(&response.status) || response.body.len() > MAX_TOKEN_RESPONSE_BYTES {
        return Err(SharingError::new(SharingFailure::Network));
    }
    if !(200..300).contains(&response.status) {
        if (400..500).contains(&response.status)
            && let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&response.body)
            && matches!(
                obj.get("error").and_then(Value::as_str),
                Some("invalid_grant" | "account_disabled")
            )
        {
            return Err(SharingError::new(SharingFailure::SignedOut));
        }
        return Err(SharingError::new(SharingFailure::Network));
    }
    let Ok(Value::Object(mut obj)) = serde_json::from_slice::<Value>(&response.body) else {
        return Err(SharingError::new(SharingFailure::Network));
    };
    let access_token = take_valid_secret(&mut obj, "access_token", MAX_ACCESS_TOKEN_CHARS)?;
    let refresh_token = take_valid_secret(&mut obj, "refresh_token", MAX_STORED_TOKEN_CHARS)?;

    if let Some(token_type) = obj.get("token_type")
        && !token_type.is_null()
        && !token_type
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case("bearer"))
    {
        return Err(SharingError::new(SharingFailure::Network));
    }
    if let Some(account_val) = obj.get("account")
        && !account_val.is_null()
    {
        let id = account_val
            .as_object()
            .and_then(|acc| acc.get("id"))
            .and_then(Value::as_str);
        if id != Some(expected_account_id) {
            return Err(SharingError::new(SharingFailure::OtherAccount));
        }
    }
    for key in ["account_id", "accountId", "sub"] {
        if let Some(val) = obj.get(key)
            && !val.is_null()
            && val.as_str() != Some(expected_account_id)
        {
            return Err(SharingError::new(SharingFailure::OtherAccount));
        }
    }
    let expires_in = obj
        .get("expires_in")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0 && *v <= MAX_EXPIRES_IN_SECS)
        .ok_or_else(|| SharingError::new(SharingFailure::Network))?;
    let raw_ms = (expires_in * 1000.0).floor() as i64;
    let ttl_ms = raw_ms.saturating_sub(EXPIRY_MARGIN_MS).max(0);
    Ok(ParsedOAuthToken {
        access_token,
        refresh_token,
        expires_at: now_ms.saturating_add(ttl_ms),
    })
}

fn take_valid_secret(
    obj: &mut Map<String, Value>,
    key: &str,
    max_utf16: usize,
) -> Result<SecretBytes, SharingError> {
    let secret = match obj.remove(key) {
        Some(Value::String(text)) => SecretBytes::new(text.into_bytes()),
        _ => return Err(SharingError::new(SharingFailure::Network)),
    };
    let valid = secret
        .as_str()
        .is_ok_and(|s| is_valid_oauth_token_text(s, max_utf16));
    if !valid {
        return Err(SharingError::new(SharingFailure::Network));
    }
    Ok(secret)
}

fn persist_rotated_grant(
    profile: &Path,
    file: &Path,
    original: &StoredAccount,
    new_refresh: SecretBytes,
    cipher: &dyn CredentialCipher,
) -> Result<String, OAuthAcquireError> {
    check_profile_dir(profile)
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Unavailable)))?;
    check_store_file(file)
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Unavailable)))?;
    let current = match read_account_state(profile) {
        AccountLoadState::SignedIn(stored) => stored,
        AccountLoadState::SignedOut => {
            return Err(OAuthAcquireError::Sharing(SharingError::new(
                SharingFailure::SignedOut,
            )));
        }
        AccountLoadState::Unavailable => {
            return Err(OAuthAcquireError::Sharing(SharingError::new(
                SharingFailure::Unavailable,
            )));
        }
    };
    if current.profile.id != original.profile.id {
        return Err(OAuthAcquireError::Sharing(SharingError::new(
            SharingFailure::OtherAccount,
        )));
    }
    if current.token != original.token
        || current.encrypted != original.encrypted
        || current.plain_text != original.plain_text
    {
        return Err(OAuthAcquireError::Conflict);
    }

    let refresh_str = new_refresh
        .as_str()
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Failed)))?;
    let sealed = seal_account_token(refresh_str, cipher)
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Encryption)))?;
    drop(new_refresh);

    // Never silently downgrade a previously encrypted grant to plaintext.
    if original.encrypted && (!sealed.encrypted || sealed.plain_text) {
        return Err(OAuthAcquireError::Sharing(SharingError::new(
            SharingFailure::Encryption,
        )));
    }

    let doc = json!({
        "version": ACCOUNT_VERSION,
        "profile": {
            "id": current.profile.id,
            "email": current.profile.email,
            "name": current.profile.name,
            "avatarUrl": current.profile.avatar_url,
        },
        "subscription": current.subscription,
        "token": sealed.token,
        "encrypted": sealed.encrypted,
        "plainText": sealed.plain_text,
    });
    let mut serialized = serde_json::to_string_pretty(&doc)
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Failed)))?;
    serialized.push('\n');
    let write_res = write_file_atomic(file, serialized.as_bytes());
    if !sealed.encrypted {
        zero_string(&mut serialized);
    }
    write_res
        .map(|()| sha256_hex(sealed.token.as_bytes()))
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Unavailable)))
}

struct RefreshLockGuard {
    path: PathBuf,
    owner: String,
}

impl Drop for RefreshLockGuard {
    fn drop(&mut self) {
        release_refresh_lock_file(&self.path, &self.owner);
    }
}

struct LockRecord {
    pid: u32,
    owner: String,
    updated_at: i64,
}

fn parse_lock_record(bytes: &[u8]) -> Option<LockRecord> {
    let val: Value = serde_json::from_slice(bytes).ok()?;
    let obj = val.as_object()?;
    let pid = u32::try_from(json_i64_opt(obj.get("pid"))?)
        .ok()
        .filter(|&p| p > 0)?;
    let owner = obj
        .get("owner")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 128)?
        .to_owned();
    let created_at = json_i64_opt(obj.get("createdAt"))?;
    let updated_at = json_i64_opt(obj.get("updatedAt")).unwrap_or(created_at);
    Some(LockRecord {
        pid,
        owner,
        updated_at,
    })
}

fn refresh_lock_file(profile: &Path) -> PathBuf {
    let mut os = account_file(profile).into_os_string();
    os.push(".refresh.lock");
    PathBuf::from(os)
}

fn next_lock_owner(now_ms: i64) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("rust-pub-{}-{now_ms:x}-{seq:x}", std::process::id())
}

fn acquire_refresh_lock(
    profile: &Path,
    now_ms: &dyn Fn() -> i64,
) -> Result<RefreshLockGuard, OAuthAcquireError> {
    check_profile_dir(profile)
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Unavailable)))?;
    let lock_path = refresh_lock_file(profile);
    let Some(parent) = lock_path.parent() else {
        return Err(OAuthAcquireError::Sharing(SharingError::new(
            SharingFailure::Unavailable,
        )));
    };
    if !matches!(check_dir_or_missing(parent), Ok(true)) {
        return Err(OAuthAcquireError::Sharing(SharingError::new(
            SharingFailure::Unavailable,
        )));
    }

    let owner = next_lock_owner(now_ms());
    let deadline = Instant::now() + LOCK_WAIT_TIMEOUT;
    let mut corrupt_first_seen: Option<i64> = None;

    loop {
        let current = now_ms();
        let payload = serde_json::to_vec(&json!({
            "pid": std::process::id(),
            "owner": owner,
            "createdAt": current,
            "updatedAt": current,
        }))
        .map_err(|_| OAuthAcquireError::Sharing(SharingError::new(SharingFailure::Failed)))?;

        let mut open_opts = OpenOptions::new();
        open_opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open_opts.mode(0o600);
        }

        match open_opts.open(&lock_path) {
            Ok(mut file) => {
                let write_res = file.write_all(&payload).and_then(|()| file.sync_all());
                drop(file);
                if write_res.is_err() {
                    let _ = fs::remove_file(&lock_path);
                    return Err(OAuthAcquireError::Sharing(SharingError::new(
                        SharingFailure::Unavailable,
                    )));
                }
                return Ok(RefreshLockGuard {
                    path: lock_path,
                    owner,
                });
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => {
                return Err(OAuthAcquireError::Sharing(SharingError::new(
                    SharingFailure::Unavailable,
                )));
            }
        }

        let meta = match fs::symlink_metadata(&lock_path) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if Instant::now() < deadline {
                    continue;
                }
                return Err(OAuthAcquireError::Conflict);
            }
            Err(_) => {
                return Err(OAuthAcquireError::Sharing(SharingError::new(
                    SharingFailure::Unavailable,
                )));
            }
        };
        if !is_regular_single_link_file(&meta) {
            return Err(OAuthAcquireError::Sharing(SharingError::new(
                SharingFailure::Unavailable,
            )));
        }

        let raw = match read_checked_file(&lock_path, MAX_LOCK_FILE_BYTES) {
            Ok(Some(bytes)) => Some(bytes),
            Ok(None) => {
                if Instant::now() < deadline {
                    continue;
                }
                return Err(OAuthAcquireError::Conflict);
            }
            Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
                return Err(OAuthAcquireError::Sharing(SharingError::new(
                    SharingFailure::Unavailable,
                )));
            }
            Err(_) => None,
        };

        let check_now = now_ms();
        let record = raw.as_deref().and_then(parse_lock_record);
        let stale = if let Some(ref rec) = record {
            corrupt_first_seen = None;
            !is_process_alive(rec.pid) || check_now.saturating_sub(rec.updated_at) >= LOCK_STALE_MS
        } else {
            let first = *corrupt_first_seen.get_or_insert(check_now);
            let mtime_age = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_millis()).ok())
                .map_or(0, |mtime_ms| check_now.saturating_sub(mtime_ms));
            check_now.saturating_sub(first) >= LOCK_CORRUPT_GRACE_MS
                || mtime_age >= LOCK_CORRUPT_GRACE_MS
        };

        if stale
            && reclaim_stale_lock(
                &lock_path,
                record.as_ref().map(|r| r.owner.as_str()),
                now_ms,
            )
        {
            if Instant::now() < deadline {
                continue;
            }
            return Err(OAuthAcquireError::Conflict);
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(OAuthAcquireError::Conflict);
        }
        thread::sleep(LOCK_RETRY_DELAY.min(remaining));
    }
}

fn reclaim_stale_lock(
    lock_path: &Path,
    expected_owner: Option<&str>,
    now_ms: &dyn Fn() -> i64,
) -> bool {
    let mut reclaim_os = lock_path.as_os_str().to_os_string();
    reclaim_os.push(".reclaim");
    let reclaim_path = PathBuf::from(reclaim_os);

    let mut open_opts = OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }
    match open_opts.open(&reclaim_path) {
        Ok(file) => drop(file),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            if let Ok(meta) = fs::symlink_metadata(&reclaim_path)
                && is_regular_single_link_file(&meta)
            {
                let age = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .and_then(|d| i64::try_from(d.as_millis()).ok())
                    .map_or(0, |mtime_ms| now_ms().saturating_sub(mtime_ms));
                if age >= LOCK_STALE_MS.min(LOCK_CORRUPT_GRACE_MS) {
                    let _ = fs::remove_file(&reclaim_path);
                }
            }
            return false;
        }
        Err(_) => return false,
    }

    let reclaimed = match read_checked_file(lock_path, MAX_LOCK_FILE_BYTES) {
        Ok(None) => true,
        Ok(Some(bytes)) => {
            let current_owner = parse_lock_record(&bytes).map(|r| r.owner);
            if current_owner.as_deref() == expected_owner {
                fs::remove_file(lock_path).is_ok()
            } else {
                false
            }
        }
        Err(_) => false,
    };
    let _ = fs::remove_file(&reclaim_path);
    reclaimed
}

fn release_refresh_lock_file(lock_path: &Path, expected_owner: &str) {
    let Ok(meta) = fs::symlink_metadata(lock_path) else {
        return;
    };
    if is_symlink_or_reparse(&meta) || !is_regular_single_link_file(&meta) {
        return;
    }
    if let Ok(Some(bytes)) = read_checked_file(lock_path, MAX_LOCK_FILE_BYTES)
        && parse_lock_record(&bytes).is_some_and(|rec| rec.owner == expected_owner)
    {
        let _ = fs::remove_file(lock_path);
    }
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        // SAFETY: Synchronize-only process probe closed immediately.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return io::Error::last_os_error().raw_os_error() == Some(5);
        }
        let status = unsafe { WaitForSingleObject(handle, 0) };
        unsafe {
            let _ = CloseHandle(handle);
        }
        status != WAIT_OBJECT_0
    }
    #[cfg(unix)]
    {
        let Ok(raw_pid) = i32::try_from(pid) else {
            return false;
        };
        if raw_pid <= 0 {
            return false;
        }
        // SAFETY: Signal 0 checks process existence without delivering a signal.
        if unsafe { libc::kill(raw_pid, 0) } == 0 {
            true
        } else {
            io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        false
    }
}

fn parse_access_of(
    obj: &serde_json::Map<String, Value>,
) -> Result<(ShareAccess, Option<String>, bool), SharingError> {
    let access = match obj.get("access") {
        None => ShareAccess::Public,
        Some(v) => v
            .as_str()
            .and_then(ShareAccess::parse)
            .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?,
    };
    let code = if access == ShareAccess::Code {
        match obj.get("code") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let s = v
                    .as_str()
                    .filter(|s| is_access_code(s))
                    .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
                Some(s.to_owned())
            }
        }
    } else {
        None
    };
    let code_locked = obj.get("codeLocked") == Some(&Value::Bool(true));
    Ok((access, code, code_locked))
}

fn parse_iso_time(val: Option<&Value>) -> Option<u64> {
    let s = val?.as_str()?;
    let ts: jiff::Timestamp = s.parse().ok()?;
    let ms = ts.as_millisecond();
    u64::try_from(ms).ok()
}

#[allow(clippy::too_many_arguments)]
fn send_json(
    transport: &dyn KettuTransport,
    base: &str,
    cloud_enabled: bool,
    token: &str,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<(&str, Vec<u8>)>,
    timeout_ms: u64,
    cancelled: &AtomicBool,
) -> Result<Option<Value>, SharingError> {
    let url = format!("{base}/api/v1/shares{path}");
    validate_kettu_request_url(&url, base, cloud_enabled)?;
    let resp = transport.send(
        KettuRequestSpec {
            method,
            url: &url,
            token,
            extra_headers,
            body,
            timeout_ms,
        },
        cancelled,
    )?;
    let parsed: Option<Value> = if resp.body.is_empty() {
        None
    } else {
        serde_json::from_slice::<Value>(&resp.body)
            .ok()
            .filter(Value::is_object)
    };
    if (200..300).contains(&resp.status) {
        if !resp.body.is_empty() && parsed.is_none() {
            return Err(SharingError::uncertain(SharingFailure::Failed));
        }
        return Ok(parsed);
    }
    let code = parsed
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(Value::as_str);
    if resp.status == 401 || code == Some("unauthorized") {
        return Err(SharingError::unauthorized());
    }
    let failure = code
        .and_then(SharingFailure::from_kettu_code)
        .unwrap_or_else(|| {
            if resp.status == 404 {
                SharingFailure::NotFound
            } else {
                SharingFailure::Failed
            }
        });
    Err(SharingError {
        failure,
        uncertain: resp.status >= 500,
        unauthorized: false,
    })
}

/// Lists all pages and cloud storage usage for the signed-in Kettu account.
pub fn list_pages(
    transport: &dyn KettuTransport,
    base: &str,
    cloud_enabled: bool,
    token: &str,
    timeout_ms: u64,
    cancelled: &AtomicBool,
) -> Result<KettuPages, SharingError> {
    let body = send_json(
        transport,
        base,
        cloud_enabled,
        token,
        "GET",
        "",
        &[],
        None,
        timeout_ms,
        cancelled,
    )?
    .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let obj = body
        .as_object()
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let raw_pages = obj
        .get("pages")
        .and_then(Value::as_array)
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let usage = obj
        .get("usage")
        .and_then(Value::as_object)
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let used = usage
        .get("bytes")
        .and_then(json_safe_u64)
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let limit = usage
        .get("limit")
        .and_then(json_safe_u64)
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;

    let mut pages = Vec::with_capacity(raw_pages.len());
    for raw in raw_pages {
        let entry = raw
            .as_object()
            .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
        let id = entry
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| is_kettu_page(s))
            .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
        let url = entry
            .get("url")
            .and_then(Value::as_str)
            .and_then(page_url)
            .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
        let bytes = entry.get("bytes").and_then(json_safe_u64).unwrap_or(0);
        let created_at = parse_iso_time(entry.get("createdAt"));
        let publish_id = match entry.get("publishId") {
            Some(Value::String(s)) => Some(Some(s.clone())),
            Some(Value::Null) => Some(None),
            _ => None,
        };
        let (access, code, code_locked) = parse_access_of(entry)?;
        pages.push(KettuPage {
            id: id.to_owned(),
            url,
            bytes,
            created_at,
            publish_id,
            access,
            code,
            code_locked,
        });
    }
    Ok(KettuPages { pages, used, limit })
}

/// Deletes a Kettu page; 404/not_found counts as already unpublished.
pub fn unpublish_page(
    transport: &dyn KettuTransport,
    base: &str,
    cloud_enabled: bool,
    token: &str,
    page_ref: &str,
    cancelled: &AtomicBool,
) -> Result<(), SharingError> {
    if !is_kettu_page(page_ref) {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    match send_json(
        transport,
        base,
        cloud_enabled,
        token,
        "DELETE",
        &format!("/{page_ref}"),
        &[],
        None,
        METADATA_TIMEOUT_MS,
        cancelled,
    ) {
        Ok(_) => Ok(()),
        Err(err) if err.failure == SharingFailure::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Publishes a new Kettu page via multipart/form-data.
#[allow(clippy::too_many_arguments)]
pub fn publish_page(
    transport: &dyn KettuTransport,
    base: &str,
    cloud_enabled: bool,
    token: &str,
    files: &[PageFile],
    access: ShareAccess,
    code: Option<&str>,
    publish_id: Option<&str>,
    cancelled: &AtomicBool,
) -> Result<PublishedResult, SharingError> {
    if let Some(code) = code
        && (access != ShareAccess::Code || !is_access_code(code))
    {
        return Err(SharingError::new(SharingFailure::InvalidCode));
    }
    let (ct, body) = encode_multipart(files)?;
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(code) = code {
        headers.push(("x-share-code", code));
    }
    if let Some(pid) = publish_id {
        headers.push(("idempotency-key", pid));
    }
    let resp = send_json(
        transport,
        base,
        cloud_enabled,
        token,
        "POST",
        &format!("?access={}", access.as_str()),
        &headers,
        Some((&ct, body)),
        TIMEOUT_MS,
        cancelled,
    )?
    .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let obj = resp
        .as_object()
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_kettu_page(s))
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let url = obj
        .get("url")
        .and_then(Value::as_str)
        .and_then(page_url)
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let (given_access, given_code, _) = parse_access_of(obj)?;
    Ok(PublishedResult {
        url,
        ref_id: id.to_owned(),
        access: given_access,
        code: given_code,
    })
}

/// Replaces the files of an existing Kettu page via multipart/form-data.
pub fn update_page(
    transport: &dyn KettuTransport,
    base: &str,
    cloud_enabled: bool,
    token: &str,
    page_ref: &str,
    files: &[PageFile],
    cancelled: &AtomicBool,
) -> Result<(), SharingError> {
    if !is_kettu_page(page_ref) {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    let (ct, body) = encode_multipart(files)?;
    let _ = send_json(
        transport,
        base,
        cloud_enabled,
        token,
        "PUT",
        &format!("/{page_ref}"),
        &[],
        Some((&ct, body)),
        TIMEOUT_MS,
        cancelled,
    )?;
    Ok(())
}

/// Updates who can open a Kettu page, sets a custom access code, or draws a new random code.
#[allow(clippy::too_many_arguments)]
pub fn set_access(
    transport: &dyn KettuTransport,
    base: &str,
    cloud_enabled: bool,
    token: &str,
    page_ref: &str,
    access: Option<ShareAccess>,
    code: Option<&str>,
    new_code: bool,
    cancelled: &AtomicBool,
) -> Result<KettuAccessResult, SharingError> {
    if !is_kettu_page(page_ref) {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    let mut payload = Map::new();
    if let Some(level) = access {
        payload.insert("access".into(), json!(level.as_str()));
    }
    if let Some(c) = code {
        if !is_access_code(c) {
            return Err(SharingError::new(SharingFailure::InvalidCode));
        }
        payload.insert("code".into(), json!(c));
    }
    if new_code {
        payload.insert("newCode".into(), Value::Bool(true));
    }
    let body = serde_json::to_vec(&Value::Object(payload))
        .map_err(|_| SharingError::new(SharingFailure::Failed))?;
    let resp = send_json(
        transport,
        base,
        cloud_enabled,
        token,
        "PATCH",
        &format!("/{page_ref}"),
        &[],
        Some(("application/json", body)),
        METADATA_TIMEOUT_MS,
        cancelled,
    )?
    .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let obj = resp
        .as_object()
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let (given_access, given_code, code_locked) = parse_access_of(obj)?;
    Ok(KettuAccessResult {
        access: given_access,
        code: given_code,
        code_locked,
    })
}

/// Requests a one-time publisher open link for `page_ref`, enforcing same-origin with `page_address`.
pub fn open_link(
    transport: &dyn KettuTransport,
    base: &str,
    cloud_enabled: bool,
    token: &str,
    page_ref: &str,
    page_address: &str,
    cancelled: &AtomicBool,
) -> Result<String, SharingError> {
    if !is_kettu_page(page_ref) {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    let expected =
        Url::parse(page_address).map_err(|_| SharingError::new(SharingFailure::Failed))?;
    let resp = send_json(
        transport,
        base,
        cloud_enabled,
        token,
        "POST",
        &format!("/{page_ref}/open"),
        &[],
        None,
        METADATA_TIMEOUT_MS,
        cancelled,
    )?
    .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let raw_url = resp
        .get("url")
        .and_then(Value::as_str)
        .and_then(page_url)
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let parsed =
        Url::parse(&raw_url).map_err(|_| SharingError::uncertain(SharingFailure::Failed))?;
    if parsed.origin() != expected.origin() {
        return Err(SharingError::uncertain(SharingFailure::Failed));
    }
    Ok(raw_url)
}

/// Queries live visitor counts for `page_refs`.
pub fn visitors(
    transport: &dyn KettuTransport,
    base: &str,
    cloud_enabled: bool,
    token: &str,
    page_refs: &[&str],
    cancelled: &AtomicBool,
) -> Result<HashMap<String, u64>, SharingError> {
    if page_refs.is_empty() {
        return Ok(HashMap::new());
    }
    for &r in page_refs {
        if !is_kettu_page(r) {
            return Err(SharingError::new(SharingFailure::Failed));
        }
    }
    let query = format!("/visitors?ids={}", page_refs.join(","));
    let resp = send_json(
        transport,
        base,
        cloud_enabled,
        token,
        "GET",
        &query,
        &[],
        None,
        METADATA_TIMEOUT_MS,
        cancelled,
    )?
    .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let counts = resp
        .get("visitors")
        .and_then(Value::as_object)
        .ok_or_else(|| SharingError::uncertain(SharingFailure::Failed))?;
    let mut found = HashMap::new();
    for &r in page_refs {
        if let Some(count) = counts.get(r).and_then(json_safe_u64) {
            found.insert(r.to_owned(), count);
        }
    }
    Ok(found)
}

/// Encodes `files` as `multipart/form-data` with one part per file named by its path.
pub fn encode_multipart(files: &[PageFile]) -> Result<(String, Vec<u8>), SharingError> {
    let mut rand_bytes = [0u8; 16];
    getrandom::fill(&mut rand_bytes).map_err(|_| SharingError::new(SharingFailure::Failed))?;
    let mut boundary = String::from("----KettuShare");
    for b in rand_bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut boundary, "{b:02x}");
    }
    let mut body = Vec::new();
    for file in files {
        let escaped = file.path.replace('\\', "\\\\").replace('"', "\\\"");
        body.extend_from_slice(b"--");
        body.extend_from_slice(boundary.as_bytes());
        body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        body.extend_from_slice(escaped.as_bytes());
        body.extend_from_slice(b"\"; filename=\"");
        body.extend_from_slice(escaped.as_bytes());
        body.extend_from_slice(b"\"\r\nContent-Type: application/octet-stream\r\n\r\n");
        body.extend_from_slice(&file.bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnansweredFinding {
    Found(KettuPage),
    Absent,
    Unclear,
}

fn looks_like(sent: &UnansweredPublish, page: &KettuPage) -> bool {
    if sent.before.is_none() || page.publish_id.is_some() {
        return false;
    }
    let Some(created_at) = page.created_at else {
        return false;
    };
    let after = (created_at as i64).saturating_sub(sent.sent_at as i64);
    page.bytes == sent.bytes
        && page.access == sent.access
        && after >= -EARLIER_MS
        && after <= LATER_MS
}

/// Exact port of `findPublished()` in `src/host-services/sharing/unanswered.ts`.
pub fn find_published(
    sent: &UnansweredPublish,
    pages: &[KettuPage],
    linked: &HashSet<String>,
    others: &[UnansweredPublish],
) -> UnansweredFinding {
    if let Some(exact) = pages
        .iter()
        .find(|p| matches!(p.publish_id.as_ref(), Some(Some(pid)) if pid == &sent.publish_id))
    {
        return if linked.contains(&exact.id) {
            UnansweredFinding::Unclear
        } else {
            UnansweredFinding::Found(exact.clone())
        };
    }
    let before: HashSet<&str> = sent
        .before
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(String::as_str)
        .collect();
    let possible: Vec<&KettuPage> = pages
        .iter()
        .filter(|p| {
            !linked.contains(&p.id)
                && !before.contains(p.id.as_str())
                && !matches!(p.publish_id, Some(Some(_)))
        })
        .collect();
    if possible.is_empty() {
        return UnansweredFinding::Absent;
    }
    let matched: Vec<&KettuPage> = possible
        .into_iter()
        .filter(|p| looks_like(sent, p))
        .collect();
    if matched.len() != 1 || sent.unmatched == Some(true) {
        return UnansweredFinding::Unclear;
    }
    let only = matched[0];
    if others.iter().any(|other| looks_like(other, only)) {
        return UnansweredFinding::Unclear;
    }
    UnansweredFinding::Found(only.clone())
}
