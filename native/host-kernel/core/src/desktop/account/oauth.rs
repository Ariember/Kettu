//! Native official OAuth refresh-token exchange, PKCE browser sign-in, and token revocation
//! for desktop profiles.
//!
//! Used off the UI thread by desktop account, profile sync, and webhook connectors to obtain
//! short-lived official Kettu access tokens, complete browser sign-in, and revoke grants using
//! official Kettu endpoints and configured proxy settings. Mirrors
//! `src/host-services/account/index.ts`, `loopback.ts`, `store.ts`, and
//! `src/shared/account-api.ts`.
//!
//! Invariants:
//! - Only contacts fixed official `https://www.kettu.sh` endpoints over HTTPS with `reqwest`
//!   blocking rustls, no redirects, tightly bounded timeouts, and bounded response caps.
//! - Honors `networkProxy` (including DPAPI-sealed authenticated URLs), `proxy`, and standard
//!   environment proxy variables (`HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`).
//! - Preflights settings, proxy policy, and official endpoint policy strictly BEFORE any lock,
//!   disk write, or network request.
//! - Serializes concurrent rotation per profile both in-process and cross-process via
//!   `<profile>/remote/account.json.refresh.lock`.
//! - Re-validates account identity and compares the original sealed grant on disk before atomic
//!   persistence of the rotated refresh token. Never persists access tokens.

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::redirect::Policy;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::store::{
    ACCOUNT_VERSION, AccountLoadState, CONFLICT, MAX_STORED_TOKEN_CHARS, OPERATION_RESTRICTED,
    REQUEST_FAILED, StoredAccount, account_file, check_dir_or_missing, check_profile_dir,
    check_store_file, device_id_file, ensure_private_dir, is_regular_single_link_file,
    is_symlink_or_reparse, json_i64_opt, json_safe_u64, load_or_create_device_id, opt_bool_field,
    read_account_state, read_checked_file, sha256_hex, utf16_len, write_file_atomic,
};
use super::vault::{
    CredentialCipher, SecretBytes, SystemCredentialCipher, open_account_token, seal_account_token,
    zero_bytes, zero_string,
};
use super::{AccountLimits, SignInPhase, with_profile_state};

const OFFICIAL_ACCOUNT_HOST: &str = "www.kettu.sh";
const OFFICIAL_ACCOUNT_PORT: u16 = 443;
const OFFICIAL_ORIGIN: &str = "https://www.kettu.sh";
const OFFICIAL_TOKEN_PATH: &str = "/api/oauth/token";
const OFFICIAL_REVOKE_PATH: &str = "/api/oauth/revoke";
const OFFICIAL_ME_PATH: &str = "/api/v1/me";
const OFFICIAL_TOKEN_ENDPOINT: &str = "https://www.kettu.sh/api/oauth/token";
const OFFICIAL_REVOKE_ENDPOINT: &str = "https://www.kettu.sh/api/oauth/revoke";
const OFFICIAL_ME_ENDPOINT: &str = "https://www.kettu.sh/api/v1/me";
const ACCOUNT_URL_ENV: &str = "KETTU_ACCOUNT_URL";
const DESKTOP_CLIENT_ID: &str = "kettu-desktop";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const LOOPBACK_POLL_DELAY: Duration = Duration::from_millis(50);
const LOOPBACK_READ_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LOOPBACK_REQUEST_BYTES: usize = 8 * 1024;
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_ME_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_PROXY_URL_CHARS: usize = 4096;
const MAX_SEALED_PROXY_BYTES: usize = 128 * 1024;
const MAX_ACCESS_TOKEN_CHARS: usize = 8192;
const EXPIRY_MARGIN_MS: i64 = 60_000;
const MAX_EXPIRES_IN_SECS: f64 = 365.0 * 24.0 * 3600.0;

const MAX_LOCK_FILE_BYTES: u64 = 4 * 1024;
const DEFAULT_LOCK_WAIT_MS: u64 = 40_000;
const DEFAULT_LOCK_STALE_MS: i64 = 180_000;
const DEFAULT_LOCK_RETRY_MS: u64 = 50;
const DEFAULT_LOCK_CORRUPT_GRACE_MS: i64 = 2_000;

/// Short-lived OAuth access token returned by [`refresh`].
///
/// `token` is scrubbed on drop and omitted from `Debug`. `expires_at` is a Unix
/// timestamp in milliseconds with clock-drift safety margin already subtracted.
pub struct Access {
    pub token: SecretBytes,
    pub expires_at: i64,
    account_id: String,
    grant: String,
}

impl Access {
    pub fn matches_account(&self, id: &str) -> bool {
        self.account_id == id
    }

    /// Returns `true` when this access token should be considered expired at `now_ms`.
    pub fn is_expired_at(&self, now_ms: i64) -> bool {
        now_ms >= self.expires_at
    }
}

impl fmt::Debug for Access {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Access")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Debug)]
pub(crate) enum ProxyRoute {
    Direct,
    Proxy(SecretBytes),
}

impl ProxyRoute {
    pub(crate) fn fingerprint(&self) -> String {
        match self {
            Self::Direct => "direct".to_owned(),
            Self::Proxy(secret) => sha256_hex(secret.as_bytes()),
        }
    }
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

impl Drop for HttpResponse {
    fn drop(&mut self) {
        zero_bytes(&mut self.body);
    }
}

trait TokenTransport: Sync {
    fn post_refresh(
        &self,
        endpoint: &Url,
        proxy: &ProxyRoute,
        client_id: &str,
        refresh_token: &SecretBytes,
    ) -> Result<HttpResponse, &'static str>;
}

struct ReqwestTokenTransport;

fn build_client_for_proxy(proxy: &ProxyRoute) -> Result<Client, &'static str> {
    let mut builder = Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT);
    if let ProxyRoute::Proxy(secret) = proxy {
        let proxy_str = secret.as_str().map_err(|_| REQUEST_FAILED)?;
        let req_proxy = reqwest::Proxy::all(proxy_str).map_err(|_| REQUEST_FAILED)?;
        builder = builder.proxy(req_proxy);
    }
    builder.build().map_err(|_| REQUEST_FAILED)
}

pub(crate) fn proxy_fingerprint(raw: &Value) -> Result<String, &'static str> {
    let env_lookup = |key: &str| std::env::var(key).ok();
    check_account_url_env(&env_lookup)?;
    let proxy = resolve_proxy_for_host(
        raw,
        OFFICIAL_ACCOUNT_HOST,
        OFFICIAL_ACCOUNT_PORT,
        &SystemCredentialCipher,
        &env_lookup,
    )?;
    Ok(proxy.fingerprint())
}

pub(crate) fn build_https_client(raw: &Value) -> Result<(Client, String), &'static str> {
    build_https_client_with(raw, &SystemCredentialCipher, &|key| std::env::var(key).ok())
}

fn build_https_client_with(
    raw: &Value,
    cipher: &dyn CredentialCipher,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(Client, String), &'static str> {
    check_account_url_env(env_lookup)?;
    let proxy = resolve_proxy_for_host(
        raw,
        OFFICIAL_ACCOUNT_HOST,
        OFFICIAL_ACCOUNT_PORT,
        cipher,
        env_lookup,
    )?;
    let fp = proxy.fingerprint();
    let client = build_client_for_proxy(&proxy)?;
    Ok((client, fp))
}

impl TokenTransport for ReqwestTokenTransport {
    fn post_refresh(
        &self,
        endpoint: &Url,
        proxy: &ProxyRoute,
        client_id: &str,
        refresh_token: &SecretBytes,
    ) -> Result<HttpResponse, &'static str> {
        let validated = validate_official_token_endpoint(endpoint.as_str())?;
        let refresh_str = refresh_token.as_str().map_err(|_| REQUEST_FAILED)?;
        let form_body = encode_refresh_form(client_id, refresh_str);

        let client = build_client_for_proxy(proxy)?;

        let send_res = client
            .post(validated)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form_body.as_bytes().to_vec())
            .send();
        drop(form_body);

        let mut resp = send_res.map_err(|_| REQUEST_FAILED)?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(REQUEST_FAILED);
        }
        let mut raw = Vec::new();
        let read_res = (&mut resp)
            .take((MAX_TOKEN_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut raw);
        if read_res.is_err() || raw.len() > MAX_TOKEN_RESPONSE_BYTES {
            zero_bytes(&mut raw);
            return Err(REQUEST_FAILED);
        }
        Ok(HttpResponse {
            status: status.as_u16(),
            body: raw,
        })
    }
}

struct LockOptions<'a> {
    wait_timeout: Duration,
    retry_delay: Duration,
    stale_ms: i64,
    corrupt_grace_ms: i64,
    now_ms: &'a dyn Fn() -> i64,
    is_pid_running: &'a dyn Fn(u32) -> bool,
}

impl Default for LockOptions<'static> {
    fn default() -> Self {
        Self {
            wait_timeout: Duration::from_millis(DEFAULT_LOCK_WAIT_MS),
            retry_delay: Duration::from_millis(DEFAULT_LOCK_RETRY_MS),
            stale_ms: DEFAULT_LOCK_STALE_MS,
            corrupt_grace_ms: DEFAULT_LOCK_CORRUPT_GRACE_MS,
            now_ms: &now_unix_ms,
            is_pid_running: &is_process_alive,
        }
    }
}

/// Refreshes the official Kettu OAuth grant for an already signed-in desktop `profile`.
///
/// Runs blocking HTTPS against the fixed official endpoint using `reqwest` rustls with no
/// redirects and configured proxy settings, and must be invoked off the UI thread. Persists
/// rotated refresh tokens atomically to `<profile>/remote/account.json` without ever writing
/// the access token to disk.
pub fn refresh(profile: &Path, raw: &Value) -> Result<Access, &'static str> {
    let lock_opts = LockOptions::default();
    refresh_with(
        profile,
        raw,
        &SystemCredentialCipher,
        &ReqwestTokenTransport,
        &|key| std::env::var(key).ok(),
        &lock_opts,
    )
}

fn refresh_with(
    profile: &Path,
    raw: &Value,
    cipher: &dyn CredentialCipher,
    transport: &dyn TokenTransport,
    env_lookup: &dyn Fn(&str) -> Option<String>,
    lock_opts: &LockOptions<'_>,
) -> Result<Access, &'static str> {
    // Preflight strictly before acquiring locks, touching disk, or making network calls.
    let (endpoint, proxy) = preflight(profile, raw, cipher, env_lookup)?;

    // Serialize concurrent refresh rotations for this profile in-process and cross-process.
    let profile_mutex = profile_refresh_mutex(profile);
    let mut cache = profile_mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *cache = None;
    rotate(profile, cipher, transport, lock_opts, &endpoint, &proxy)
}

/// Obtain a token for the current grant. Passing a refused token only rotates
/// it if another connector has not already done so after the same 401.
pub fn access(
    profile: &Path,
    raw: &Value,
    refused: Option<&Access>,
) -> Result<Arc<Access>, &'static str> {
    access_with(
        profile,
        raw,
        refused,
        &SystemCredentialCipher,
        &ReqwestTokenTransport,
        &|key| std::env::var(key).ok(),
        &LockOptions::default(),
    )
}

fn access_with(
    profile: &Path,
    raw: &Value,
    refused: Option<&Access>,
    cipher: &dyn CredentialCipher,
    transport: &dyn TokenTransport,
    env_lookup: &dyn Fn(&str) -> Option<String>,
    lock_opts: &LockOptions<'_>,
) -> Result<Arc<Access>, &'static str> {
    let (endpoint, proxy) = preflight(profile, raw, cipher, env_lookup)?;
    let slot = profile_refresh_mutex(profile);
    let mut cache = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(token) = cache.as_ref()
        && !token.is_expired_at((lock_opts.now_ms)())
        && !refused.is_some_and(|old| std::ptr::eq(old, token.as_ref()))
        && let AccountLoadState::SignedIn(account) = read_account_state(profile)
        && token.matches_account(&account.profile.id)
        && token.grant == sha256_hex(account.token.as_bytes())
    {
        return Ok(Arc::clone(token));
    }
    *cache = None;
    let token = Arc::new(rotate(
        profile, cipher, transport, lock_opts, &endpoint, &proxy,
    )?);
    *cache = Some(Arc::clone(&token));
    Ok(token)
}

pub(super) fn clear(profile: &Path) {
    profile_refresh_mutex(profile)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
}

pub(super) fn supported(profile: &Path, raw: &Value) -> bool {
    preflight(profile, raw, &SystemCredentialCipher, &|key| {
        std::env::var(key).ok()
    })
    .is_ok()
}

pub(super) fn preflight_check(profile: &Path, raw: &Value) -> Result<(), &'static str> {
    preflight(profile, raw, &SystemCredentialCipher, &|key| {
        std::env::var(key).ok()
    })
    .map(|_| ())
}

pub(super) fn parse_me_limits(me: &Value) -> AccountLimits {
    let mut limits = AccountLimits::default();
    if let Some(plan) = me.get("plan").and_then(Value::as_object)
        && let Some(id) = plan.get("id").and_then(Value::as_str)
        && !id.is_empty()
        && let Some(name) = plan.get("name").and_then(Value::as_str)
        && !name.is_empty()
        && let Some(storage) = plan.get("storageBytes").and_then(json_safe_u64)
    {
        let max_devices = match plan.get("maxDevices") {
            Some(Value::Null) => Some(None),
            Some(v) => json_safe_u64(v).map(Some),
            None => None,
        };
        if let Some(max_dev) = max_devices {
            limits.plan_name = Some(name.to_owned());
            limits.max_devices = max_dev;
            limits.max_storage_bytes = Some(storage);
        }
    }
    if let Some(usage) = me.get("usage").and_then(Value::as_object)
        && let Some(devices) = usage.get("devices").and_then(json_safe_u64)
        && let Some(storage) = usage.get("storageBytes").and_then(json_safe_u64)
    {
        limits.devices = Some(devices);
        limits.storage_bytes = Some(storage);
    }
    if let Some(balance) = me
        .get("points")
        .and_then(Value::as_object)
        .and_then(|p| p.get("balance"))
        .and_then(json_safe_u64)
    {
        limits.points = Some(balance);
    }
    limits
}

fn normalize_me_nullable_string(val: Option<&Value>) -> Result<Value, &'static str> {
    match val {
        Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(s)) if s.is_empty() => Ok(Value::Null),
        Some(Value::String(s)) => Ok(Value::String(s.clone())),
        _ => Err(REQUEST_FAILED),
    }
}

/// Refresh profile metadata under the same lock as grant rotation. A late
/// /me response must never bring a signed-out account back or undo a rotation.
pub(super) fn save_me(profile: &Path, access: &Access, me: &Value) -> Result<(), &'static str> {
    let slot = profile_refresh_mutex(profile);
    let _guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _file_lock = acquire_refresh_lock(profile, &LockOptions::default())?;
    let file = account_file(profile);
    check_profile_dir(profile)?;
    check_store_file(&file)?;
    let AccountLoadState::SignedIn(current) = read_account_state(profile) else {
        return Err(OPERATION_RESTRICTED);
    };
    if !access.matches_account(&current.profile.id)
        || current.profile.id != me["account"]["id"]
        || access.grant != sha256_hex(current.token.as_bytes())
    {
        return Err(CONFLICT);
    }
    let name = normalize_me_nullable_string(me["account"].get("name"))?;
    let avatar_url = normalize_me_nullable_string(me["account"].get("avatarUrl"))?;
    let doc = json!({
        "version": ACCOUNT_VERSION,
        "profile": {
            "id": current.profile.id,
            "email": me["account"]["email"],
            "name": name,
            "avatarUrl": avatar_url,
        },
        "subscription": me["subscription"]["status"],
        "token": current.token,
        "encrypted": current.encrypted,
        "plainText": current.plain_text,
    });
    let updated = super::store::parse_stored_account(&doc).ok_or(REQUEST_FAILED)?;
    if current != updated {
        let text = SecretBytes::new(serde_json::to_vec(&doc).map_err(|_| REQUEST_FAILED)?);
        write_file_atomic(&file, text.as_bytes())?;
    }
    let limits = parse_me_limits(me);
    with_profile_state(profile, |st| {
        st.limits = Some((current.profile.id, limits));
    });
    Ok(())
}

fn rotate(
    profile: &Path,
    cipher: &dyn CredentialCipher,
    transport: &dyn TokenTransport,
    lock_opts: &LockOptions<'_>,
    endpoint: &Url,
    proxy: &ProxyRoute,
) -> Result<Access, &'static str> {
    let _file_lock_guard = acquire_refresh_lock(profile, lock_opts)?;

    // Re-read the account inside the lock so queued callers see any just-persisted rotation.
    let file = account_file(profile);
    check_profile_dir(profile)?;
    check_store_file(&file)?;
    let original = match read_account_state(profile) {
        AccountLoadState::SignedIn(stored) => stored,
        AccountLoadState::SignedOut | AccountLoadState::Unavailable => {
            return Err(OPERATION_RESTRICTED);
        }
    };
    let original_refresh = open_and_validate_refresh_token(&original, cipher)?;

    // Perform the single bounded refresh exchange.
    let response = transport.post_refresh(endpoint, proxy, DESKTOP_CLIENT_ID, &original_refresh)?;
    drop(original_refresh);

    let now_ms = (lock_opts.now_ms)();
    let parsed = parse_token_response(&response, Some(&original.profile.id), now_ms)?;
    drop(response);

    // Re-verify disk state and compare the original sealed grant before atomic persistence.
    let grant = persist_rotated_grant(profile, &file, &original, parsed.refresh_token, cipher)?;

    Ok(Access {
        token: parsed.access_token,
        expires_at: parsed.expires_at,
        account_id: original.profile.id,
        grant,
    })
}

fn preflight(
    profile: &Path,
    raw: &Value,
    cipher: &dyn CredentialCipher,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(Url, ProxyRoute), &'static str> {
    validate_cloud_enabled_settings(raw)?;
    check_account_url_env(env_lookup)?;
    let endpoint = validate_official_token_endpoint(OFFICIAL_TOKEN_ENDPOINT)?;
    let proxy = resolve_proxy_for_host(
        raw,
        OFFICIAL_ACCOUNT_HOST,
        OFFICIAL_ACCOUNT_PORT,
        cipher,
        env_lookup,
    )?;

    // Validate profile containment and readable signed-in state before creating any lock file.
    check_profile_dir(profile)?;
    let file = account_file(profile);
    check_store_file(&file)?;
    let stored = match read_account_state(profile) {
        AccountLoadState::SignedIn(stored) => stored,
        AccountLoadState::SignedOut | AccountLoadState::Unavailable => {
            return Err(OPERATION_RESTRICTED);
        }
    };
    let preflight_refresh = open_and_validate_refresh_token(&stored, cipher)?;
    drop(preflight_refresh);

    Ok((endpoint, proxy))
}

fn validate_cloud_enabled_settings(raw: &Value) -> Result<(), &'static str> {
    let map = match raw {
        Value::Null => return Ok(()),
        Value::Object(map) => map,
        _ => return Err(REQUEST_FAILED),
    };

    if matches!(map.get("unread"), Some(Value::Bool(true))) {
        return Err(REQUEST_FAILED);
    }
    if let Some(version) = map.get("version")
        && json_i64_opt(Some(version)) != Some(1)
    {
        return Err(REQUEST_FAILED);
    }

    let cloud = match map.get("cloud") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => opt_bool_field(obj, "enabled", true)?,
        Some(_) => return Err(REQUEST_FAILED),
    };
    if !cloud {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(())
}

pub(crate) fn resolve_proxy_for_host(
    raw: &Value,
    host: &str,
    port: u16,
    cipher: &dyn CredentialCipher,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<ProxyRoute, &'static str> {
    let map = match raw {
        Value::Null => return resolve_env_proxy(host, port, env_lookup),
        Value::Object(map) => map,
        _ => return Err(REQUEST_FAILED),
    };

    if matches!(map.get("unread"), Some(Value::Bool(true))) {
        return Err(REQUEST_FAILED);
    }
    if let Some(version) = map.get("version")
        && json_i64_opt(Some(version)) != Some(1)
    {
        return Err(REQUEST_FAILED);
    }

    let stored = map
        .get("networkProxy")
        .filter(|v| !v.is_null())
        .or_else(|| map.get("proxy").filter(|v| !v.is_null()));

    let Some(cfg) = stored else {
        return resolve_env_proxy(host, port, env_lookup);
    };
    let obj = cfg.as_object().ok_or(REQUEST_FAILED)?;
    let mode = match obj.get("mode") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err(REQUEST_FAILED),
    };
    let has_url = obj.get("url").is_some_and(|v| !v.is_null());
    let has_sealed = obj.get("sealedUrl").is_some_and(|v| !v.is_null());

    match mode {
        Some("off" | "direct") if !has_url && !has_sealed => return Ok(ProxyRoute::Direct),
        Some("environment") if !has_url && !has_sealed => {
            return resolve_env_proxy(host, port, env_lookup);
        }
        None | Some("custom" | "manual") => {}
        _ => return Err(REQUEST_FAILED),
    }

    if has_url && has_sealed {
        return Err(REQUEST_FAILED);
    }
    let no_proxy = match obj.get("noProxy") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err(REQUEST_FAILED),
    };
    let secret_url = if has_sealed {
        let sealed = obj
            .get("sealedUrl")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        if sealed.is_empty() || sealed.len() > MAX_SEALED_PROXY_BYTES * 2 {
            return Err(REQUEST_FAILED);
        }
        if !cipher.available() || cipher.plain_text() {
            return Err(OPERATION_RESTRICTED);
        }
        let ciphertext = STANDARD
            .decode(sealed.as_bytes())
            .map_err(|_| REQUEST_FAILED)?;
        if ciphertext.is_empty() || ciphertext.len() > MAX_SEALED_PROXY_BYTES {
            return Err(REQUEST_FAILED);
        }
        let plain = SecretBytes::new(cipher.decrypt(&ciphertext)?);
        let url_str = plain.as_str().map_err(|_| REQUEST_FAILED)?;
        validate_proxy_url(url_str)?
    } else if has_url {
        let url_str = obj
            .get("url")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        validate_proxy_url(url_str)?
    } else {
        return Err(REQUEST_FAILED);
    };

    if is_no_proxy_match(host, Some(port), no_proxy) {
        Ok(ProxyRoute::Direct)
    } else {
        Ok(ProxyRoute::Proxy(secret_url))
    }
}

fn resolve_env_proxy(
    host: &str,
    port: u16,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<ProxyRoute, &'static str> {
    const PROXY_VARS: [&str; 4] = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"];
    let no_proxy = env_lookup("NO_PROXY")
        .filter(|v| !v.trim().is_empty())
        .or_else(|| env_lookup("no_proxy"))
        .unwrap_or_default();
    if is_no_proxy_match(host, Some(port), &no_proxy) {
        return Ok(ProxyRoute::Direct);
    }
    for var in PROXY_VARS {
        if let Some(raw) = env_lookup(var) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return validate_proxy_url(trimmed).map(ProxyRoute::Proxy);
            }
        }
    }
    Ok(ProxyRoute::Direct)
}

fn validate_proxy_url(raw: &str) -> Result<SecretBytes, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || utf16_len(trimmed) > MAX_PROXY_URL_CHARS
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(REQUEST_FAILED);
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&candidate).map_err(|_| REQUEST_FAILED)?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none_or(str::is_empty)
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !(parsed.path().is_empty() || parsed.path() == "/")
    {
        return Err(REQUEST_FAILED);
    }
    Ok(SecretBytes::new(candidate.into_bytes()))
}

fn check_account_url_env(env_lookup: &dyn Fn(&str) -> Option<String>) -> Result<(), &'static str> {
    let Some(raw) = env_lookup(ACCOUNT_URL_ENV) else {
        return Ok(());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let url = Url::parse(trimmed).map_err(|_| OPERATION_RESTRICTED)?;
    let path = url.path().trim_end_matches('/');
    if url.scheme() == "https"
        && url.host_str() == Some(OFFICIAL_ACCOUNT_HOST)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && path.is_empty()
        && url.query().is_none()
        && url.fragment().is_none()
    {
        Ok(())
    } else {
        Err(OPERATION_RESTRICTED)
    }
}

fn validate_official_endpoint(raw: &str, expected_path: &str) -> Result<Url, &'static str> {
    let url = Url::parse(raw).map_err(|_| OPERATION_RESTRICTED)?;
    let allowed = url.scheme() == "https"
        && url.host_str() == Some(OFFICIAL_ACCOUNT_HOST)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == expected_path
        && url.query().is_none()
        && url.fragment().is_none();
    if allowed {
        Ok(url)
    } else {
        Err(OPERATION_RESTRICTED)
    }
}

fn validate_official_token_endpoint(raw: &str) -> Result<Url, &'static str> {
    validate_official_endpoint(raw, OFFICIAL_TOKEN_PATH)
}

pub(crate) fn official_page(path: &str, zh: bool) -> String {
    let prefix = if zh { "/zh-CN" } else { "" };
    format!("{OFFICIAL_ORIGIN}{prefix}{path}")
}

fn validate_official_page_url(raw: &str) -> Result<Url, &'static str> {
    if raw.chars().any(char::is_control) {
        return Err(OPERATION_RESTRICTED);
    }
    let url = Url::parse(raw).map_err(|_| OPERATION_RESTRICTED)?;
    let path = url.path();
    let allowed_path = path.starts_with("/account/")
        || path.starts_with("/zh-CN/account/")
        || path == "/signin/app/"
        || path == "/zh-CN/signin/app/";
    if url.scheme() == "https"
        && url.host_str() == Some(OFFICIAL_ACCOUNT_HOST)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && allowed_path
    {
        Ok(url)
    } else {
        Err(OPERATION_RESTRICTED)
    }
}

pub(crate) fn open_official_page(path: &str, zh: bool) -> Result<(), &'static str> {
    let url = validate_official_page_url(&official_page(path, zh))?;
    open_validated_official_url(&url)
}

pub(crate) fn open_validated_official_url(url: &Url) -> Result<(), &'static str> {
    let checked = validate_official_page_url(url.as_str())?;
    open_browser(&checked)
}

pub(crate) fn open_browser(checked: &Url) -> Result<(), &'static str> {
    if checked.scheme() != "https" || !checked.username().is_empty() || checked.password().is_some()
    {
        return Err(OPERATION_RESTRICTED);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let system = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|p| {
                p.is_absolute()
                    && p.ends_with("Windows")
                    && p.components().count() == 3
                    && matches!(
                        p.components().next(),
                        Some(std::path::Component::Prefix(prefix))
                            if matches!(prefix.kind(), std::path::Prefix::Disk(_))
                    )
            })
            .ok_or(REQUEST_FAILED)?;
        let status = Command::new(system.join("System32").join("rundll32.exe"))
            .args(["url.dll,FileProtocolHandler", checked.as_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status()
            .map_err(|_| REQUEST_FAILED)?;
        return status.success().then_some(()).ok_or(REQUEST_FAILED);
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        let status = Command::new("/usr/bin/open")
            .arg(checked.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|_| REQUEST_FAILED)?;
        return status.success().then_some(()).ok_or(REQUEST_FAILED);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::process::{Command, Stdio};
        let opener = ["/usr/bin/xdg-open", "/bin/xdg-open"]
            .into_iter()
            .find(|p| Path::new(p).is_file())
            .ok_or(REQUEST_FAILED)?;
        let status = Command::new(opener)
            .arg(checked.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|_| REQUEST_FAILED)?;
        return status.success().then_some(()).ok_or(REQUEST_FAILED);
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = checked;
        Err(OPERATION_RESTRICTED)
    }
}

pub(crate) fn revoke_token(raw: &Value, refresh_token: &SecretBytes) -> Result<(), &'static str> {
    revoke_with(raw, refresh_token, &SystemCredentialCipher, &|key| {
        std::env::var(key).ok()
    })
}

fn revoke_with(
    raw: &Value,
    refresh_token: &SecretBytes,
    cipher: &dyn CredentialCipher,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(), &'static str> {
    let endpoint = validate_official_endpoint(OFFICIAL_REVOKE_ENDPOINT, OFFICIAL_REVOKE_PATH)?;
    let (client, _) = build_https_client_with(raw, cipher, env_lookup)?;
    let token_str = refresh_token.as_str().map_err(|_| REQUEST_FAILED)?;
    let form_body = encode_revoke_form(DESKTOP_CLIENT_ID, token_str);
    let resp = client
        .post(endpoint)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(form_body.as_bytes().to_vec())
        .send()
        .map_err(|_| REQUEST_FAILED)?;
    drop(form_body);
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(REQUEST_FAILED)
    }
}

fn encode_revoke_form(client_id: &str, refresh_token: &str) -> SecretBytes {
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("token", refresh_token)
        .append_pair("token_type_hint", "refresh_token")
        .append_pair("client_id", client_id)
        .finish();
    SecretBytes::new(body.into_bytes())
}

fn encode_code_exchange_form(
    client_id: &str,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> SecretBytes {
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("client_id", client_id)
        .append_pair("code", code)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_verifier", verifier)
        .finish();
    SecretBytes::new(body.into_bytes())
}

pub(crate) fn new_pkce() -> Result<(SecretBytes, String), &'static str> {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|_| REQUEST_FAILED)?;
    let verifier = URL_SAFE_NO_PAD.encode(raw);
    zero_bytes(&mut raw);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    Ok((SecretBytes::new(verifier.into_bytes()), challenge))
}

pub(crate) fn new_state() -> Result<String, &'static str> {
    let mut raw = [0u8; 24];
    getrandom::fill(&mut raw).map_err(|_| REQUEST_FAILED)?;
    Ok(URL_SAFE_NO_PAD.encode(raw))
}

fn build_client_info_json(device_id: &str) -> Result<String, &'static str> {
    let raw_name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop".to_owned());
    let name: String = raw_name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect();
    let name = if name.is_empty() {
        "desktop".to_owned()
    } else {
        name
    };
    let info = json!({
        "kind": "desktop",
        "name": name,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
        "device_id": device_id,
    });
    serde_json::to_string(&info).map_err(|_| REQUEST_FAILED)
}

fn build_authorize_url(
    redirect_uri: &str,
    challenge: &str,
    state: &str,
    client_info_json: &str,
    zh: bool,
) -> Result<Url, &'static str> {
    let mut url = validate_official_page_url(&official_page("/signin/app/", zh))?;
    url.query_pairs_mut()
        .append_pair("client_id", DESKTOP_CLIENT_ID)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state)
        .append_pair("client_info", client_info_json);
    validate_official_page_url(url.as_str())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LoopbackDecision {
    NotFound,
    WrongState,
    MissingCode,
    Denied,
    DeviceLimit,
    Error,
    Code(String),
}

pub(crate) fn parse_loopback_callback(request: &[u8], expected_state: &str) -> LoopbackDecision {
    let Ok(text) = std::str::from_utf8(request) else {
        return LoopbackDecision::NotFound;
    };
    let Some(first_line) = text.lines().next() else {
        return LoopbackDecision::NotFound;
    };
    let mut parts = first_line.split_whitespace();
    let Some(method) = parts.next() else {
        return LoopbackDecision::NotFound;
    };
    let Some(target) = parts.next() else {
        return LoopbackDecision::NotFound;
    };
    if method != "GET" || !target.starts_with('/') {
        return LoopbackDecision::NotFound;
    }
    let Ok(parsed) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        return LoopbackDecision::NotFound;
    };
    if parsed.path() != "/callback" {
        return LoopbackDecision::NotFound;
    }
    let mut state: Option<String> = None;
    let mut code: Option<String> = None;
    let mut error: Option<String> = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "state" if state.is_none() => state = Some(v.into_owned()),
            "code" if code.is_none() => code = Some(v.into_owned()),
            "error" if error.is_none() => error = Some(v.into_owned()),
            _ => {}
        }
    }
    if state.as_deref() != Some(expected_state) {
        return LoopbackDecision::WrongState;
    }
    if let Some(err) = error.filter(|e| !e.is_empty()) {
        return match err.as_str() {
            "access_denied" => LoopbackDecision::Denied,
            "device_limit" => LoopbackDecision::DeviceLimit,
            _ => LoopbackDecision::Error,
        };
    }
    match code.filter(|c| !c.is_empty()) {
        Some(c) => LoopbackDecision::Code(c),
        None => LoopbackDecision::MissingCode,
    }
}

pub(crate) fn send_loopback_text(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn send_loopback_redirect(stream: &mut TcpStream, location: &str) {
    let response = format!(
        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

pub(crate) fn read_loopback_request(stream: &mut TcpStream) -> Vec<u8> {
    let _ = stream.set_read_timeout(Some(LOOPBACK_READ_TIMEOUT));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while buf.len() < MAX_LOOPBACK_REQUEST_BYTES {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let take = n.min(MAX_LOOPBACK_REQUEST_BYTES - buf.len());
                buf.extend_from_slice(&chunk[..take]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.windows(2).any(|w| w == b"\n\n")
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    buf
}

pub(crate) struct PreparedSignIn {
    profile: PathBuf,
    raw: Value,
    zh: bool,
    listener: TcpListener,
    redirect_uri: String,
    verifier: SecretBytes,
    state: String,
    authorize_url: Url,
}

impl PreparedSignIn {
    pub(crate) fn prepare(profile: &Path, raw: &Value, zh: bool) -> Result<Self, &'static str> {
        validate_cloud_enabled_settings(raw)?;
        let env_lookup = |key: &str| std::env::var(key).ok();
        check_account_url_env(&env_lookup)?;
        let _ = resolve_proxy_for_host(
            raw,
            OFFICIAL_ACCOUNT_HOST,
            OFFICIAL_ACCOUNT_PORT,
            &SystemCredentialCipher,
            &env_lookup,
        )?;
        check_profile_dir(profile)?;
        let file = account_file(profile);
        check_store_file(&file)?;
        check_store_file(&device_id_file(profile))?;
        if !matches!(read_account_state(profile), AccountLoadState::SignedOut) {
            return Err(OPERATION_RESTRICTED);
        }
        let device_id = load_or_create_device_id(profile)?;
        let (verifier, challenge) = new_pkce()?;
        let state = new_state()?;
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| REQUEST_FAILED)?;
        listener.set_nonblocking(true).map_err(|_| REQUEST_FAILED)?;
        let port = listener.local_addr().map_err(|_| REQUEST_FAILED)?.port();
        let redirect_uri = format!("http://127.0.0.1:{port}/callback");
        let client_info_json = build_client_info_json(&device_id)?;
        let authorize_url =
            build_authorize_url(&redirect_uri, &challenge, &state, &client_info_json, zh)?;
        with_profile_state(profile, |st| {
            st.sign_in_phase = SignInPhase::SigningIn;
            st.signed_out_reason = None;
            st.signed_out_failure = None;
            st.devices_url_available = false;
        });
        Ok(Self {
            profile: profile.to_path_buf(),
            raw: raw.clone(),
            zh,
            listener,
            redirect_uri,
            verifier,
            state,
            authorize_url,
        })
    }

    pub(crate) fn open_browser(&self) -> Result<(), &'static str> {
        if let Err(err) = open_validated_official_url(&self.authorize_url) {
            with_profile_state(&self.profile, |st| {
                st.sign_in_phase = SignInPhase::Idle;
                st.signed_out_failure = Some("local");
            });
            return Err(err);
        }
        Ok(())
    }

    pub(crate) fn wait_and_complete(self, cancelled: &AtomicBool) {
        let deadline = Instant::now() + SIGN_IN_TIMEOUT;
        let failure_text = if self.zh {
            "登录失败，请返回 Oinas 重试。"
        } else {
            "Sign-in failed. Return to Oinas and try again."
        };
        let (mut callback_stream, code) = loop {
            if cancelled.load(Ordering::Acquire) {
                self.finish_cancelled();
                return;
            }
            if Instant::now() >= deadline {
                self.finish_failed("timeout", false);
                return;
            }
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let req = read_loopback_request(&mut stream);
                    match parse_loopback_callback(&req, &self.state) {
                        LoopbackDecision::NotFound => {
                            send_loopback_text(&mut stream, 404, "Not Found", "Not found");
                        }
                        LoopbackDecision::WrongState => {
                            send_loopback_text(
                                &mut stream,
                                400,
                                "Bad Request",
                                "This is not the sign-in Oinas is waiting for. Go back to Oinas and sign in again.",
                            );
                        }
                        LoopbackDecision::MissingCode => {
                            send_loopback_text(
                                &mut stream,
                                400,
                                "Bad Request",
                                "The sign-in came back without a code.",
                            );
                        }
                        LoopbackDecision::Denied => {
                            let loc = official_page("/signin/app/?cancelled=1", self.zh);
                            send_loopback_redirect(&mut stream, &loc);
                            self.finish_cancelled();
                            return;
                        }
                        LoopbackDecision::DeviceLimit => {
                            let loc = official_page("/signin/app/?cancelled=1", self.zh);
                            send_loopback_redirect(&mut stream, &loc);
                            self.finish_failed("device-limit", true);
                            return;
                        }
                        LoopbackDecision::Error => {
                            send_loopback_text(&mut stream, 400, "Bad Request", failure_text);
                            self.finish_failed("service", false);
                            return;
                        }
                        LoopbackDecision::Code(code) => break (stream, code),
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(LOOPBACK_POLL_DELAY);
                }
                Err(_) => {
                    self.finish_failed("local", false);
                    return;
                }
            }
        };

        if cancelled.load(Ordering::Acquire) {
            send_loopback_text(
                &mut callback_stream,
                410,
                "Gone",
                "Oinas stopped this sign-in.",
            );
            self.finish_cancelled();
            return;
        }

        with_profile_state(&self.profile, |st| {
            st.sign_in_phase = SignInPhase::Saving;
        });

        let exchanged = self.exchange_and_persist(&code, cancelled);
        match exchanged {
            Ok(()) => {
                let loc = official_page("/signin/app/?done=1", self.zh);
                send_loopback_redirect(&mut callback_stream, &loc);
            }
            Err(SignInPersistErr::Cancelled) => {
                send_loopback_text(
                    &mut callback_stream,
                    410,
                    "Gone",
                    "Oinas stopped this sign-in.",
                );
                self.finish_cancelled();
            }
            Err(SignInPersistErr::Failed(reason)) => {
                send_loopback_text(&mut callback_stream, 502, "Bad Gateway", failure_text);
                self.finish_failed(reason, reason == "device-limit");
            }
        }
    }

    fn finish_cancelled(&self) {
        with_profile_state(&self.profile, |st| {
            st.sign_in_phase = SignInPhase::Idle;
        });
    }

    fn finish_failed(&self, failure: &'static str, devices_url: bool) {
        with_profile_state(&self.profile, |st| {
            st.sign_in_phase = SignInPhase::Idle;
            st.signed_out_reason = None;
            st.signed_out_failure = Some(failure);
            st.devices_url_available = devices_url;
        });
    }

    fn exchange_and_persist(
        &self,
        code: &str,
        cancelled: &AtomicBool,
    ) -> Result<(), SignInPersistErr> {
        let (client, _) =
            build_https_client(&self.raw).map_err(|_| SignInPersistErr::Failed("network"))?;
        let token_endpoint = validate_official_token_endpoint(OFFICIAL_TOKEN_ENDPOINT)
            .map_err(|_| SignInPersistErr::Failed("local"))?;
        let verifier_str = self
            .verifier
            .as_str()
            .map_err(|_| SignInPersistErr::Failed("local"))?;
        let form =
            encode_code_exchange_form(DESKTOP_CLIENT_ID, code, &self.redirect_uri, verifier_str);
        let mut resp = client
            .post(token_endpoint)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form.as_bytes().to_vec())
            .send()
            .map_err(|_| SignInPersistErr::Failed("network"))?;
        drop(form);
        let status = resp.status();
        if status.is_redirection() {
            return Err(SignInPersistErr::Failed("service"));
        }
        let mut body = Vec::new();
        if (&mut resp)
            .take((MAX_TOKEN_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut body)
            .is_err()
            || body.len() > MAX_TOKEN_RESPONSE_BYTES
        {
            zero_bytes(&mut body);
            return Err(SignInPersistErr::Failed("network"));
        }
        let http_resp = HttpResponse {
            status: status.as_u16(),
            body,
        };
        if !(200..300).contains(&http_resp.status) {
            let failure = classify_sign_in_error(&http_resp);
            return Err(SignInPersistErr::Failed(failure));
        }
        let tokens = parse_token_response(&http_resp, None, now_unix_ms())
            .map_err(|_| SignInPersistErr::Failed("service"))?;
        drop(http_resp);

        if cancelled.load(Ordering::Acquire) {
            let _ = revoke_token(&self.raw, &tokens.refresh_token);
            return Err(SignInPersistErr::Cancelled);
        }

        let me_endpoint = validate_official_endpoint(OFFICIAL_ME_ENDPOINT, OFFICIAL_ME_PATH)
            .map_err(|_| SignInPersistErr::Failed("local"))?;
        let access_str = tokens
            .access_token
            .as_str()
            .map_err(|_| SignInPersistErr::Failed("service"))?;
        let me_res = client
            .get(me_endpoint)
            .header(ACCEPT, "application/json")
            .bearer_auth(access_str)
            .send();
        let mut me_resp = match me_res {
            Ok(r) if r.status().is_success() => r,
            Ok(_) => {
                let _ = revoke_token(&self.raw, &tokens.refresh_token);
                return Err(SignInPersistErr::Failed("service"));
            }
            Err(_) => {
                let _ = revoke_token(&self.raw, &tokens.refresh_token);
                return Err(SignInPersistErr::Failed("network"));
            }
        };
        let mut me_bytes = Vec::new();
        if (&mut me_resp)
            .take((MAX_ME_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut me_bytes)
            .is_err()
            || me_bytes.len() > MAX_ME_RESPONSE_BYTES
        {
            let _ = revoke_token(&self.raw, &tokens.refresh_token);
            return Err(SignInPersistErr::Failed("network"));
        }
        let Ok(me) = serde_json::from_slice::<Value>(&me_bytes) else {
            let _ = revoke_token(&self.raw, &tokens.refresh_token);
            return Err(SignInPersistErr::Failed("service"));
        };

        if cancelled.load(Ordering::Acquire) {
            let _ = revoke_token(&self.raw, &tokens.refresh_token);
            return Err(SignInPersistErr::Cancelled);
        }

        match persist_new_sign_in(
            &self.profile,
            &me,
            tokens,
            &SystemCredentialCipher,
            cancelled,
        ) {
            Ok(()) => Ok(()),
            Err((err, maybe_refresh)) => {
                if let Some(ref rt) = maybe_refresh {
                    let _ = revoke_token(&self.raw, rt);
                }
                Err(err)
            }
        }
    }
}

enum SignInPersistErr {
    Cancelled,
    Failed(&'static str),
}

fn classify_sign_in_error(resp: &HttpResponse) -> &'static str {
    if let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&resp.body) {
        match obj.get("error").and_then(Value::as_str) {
            Some("device_limit") => return "device-limit",
            Some("account_disabled") => return "disabled",
            _ => {}
        }
    }
    "service"
}

fn persist_new_sign_in(
    profile: &Path,
    me: &Value,
    tokens: ParsedTokenResponse,
    cipher: &dyn CredentialCipher,
    cancelled: &AtomicBool,
) -> Result<(), (SignInPersistErr, Option<SecretBytes>)> {
    let ParsedTokenResponse {
        access_token,
        refresh_token,
        expires_at,
    } = tokens;
    let refresh_str = match refresh_token.as_str() {
        Ok(s) => s,
        Err(_) => return Err((SignInPersistErr::Failed("service"), Some(refresh_token))),
    };
    let sealed = match seal_account_token(refresh_str, cipher) {
        Ok(s) => s,
        Err(_) => return Err((SignInPersistErr::Failed("local"), Some(refresh_token))),
    };
    let name = match normalize_me_nullable_string(me["account"].get("name")) {
        Ok(v) => v,
        Err(_) => return Err((SignInPersistErr::Failed("service"), Some(refresh_token))),
    };
    let avatar_url = match normalize_me_nullable_string(me["account"].get("avatarUrl")) {
        Ok(v) => v,
        Err(_) => return Err((SignInPersistErr::Failed("service"), Some(refresh_token))),
    };
    let doc = json!({
        "version": ACCOUNT_VERSION,
        "profile": {
            "id": me["account"]["id"],
            "email": me["account"]["email"],
            "name": name,
            "avatarUrl": avatar_url,
        },
        "subscription": me["subscription"]["status"],
        "token": sealed.token,
        "encrypted": sealed.encrypted,
        "plainText": sealed.plain_text,
    });
    let Some(parsed) = super::store::parse_stored_account(&doc) else {
        return Err((SignInPersistErr::Failed("service"), Some(refresh_token)));
    };
    let limits = parse_me_limits(me);
    let slot = profile_refresh_mutex(profile);
    let mut cache = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cancelled.load(Ordering::Acquire) {
        return Err((SignInPersistErr::Cancelled, Some(refresh_token)));
    }
    if ensure_private_dir(profile, &profile.join("remote")).is_err() {
        return Err((SignInPersistErr::Failed("local"), Some(refresh_token)));
    }
    let _file_lock = match acquire_refresh_lock(profile, &LockOptions::default()) {
        Ok(g) => g,
        Err(_) => return Err((SignInPersistErr::Failed("local"), Some(refresh_token))),
    };
    let file = account_file(profile);
    if check_profile_dir(profile).is_err() || check_store_file(&file).is_err() {
        return Err((SignInPersistErr::Failed("local"), Some(refresh_token)));
    }
    let mut serialized = match serde_json::to_string_pretty(&doc) {
        Ok(s) => s,
        Err(_) => return Err((SignInPersistErr::Failed("local"), Some(refresh_token))),
    };
    serialized.push('\n');
    let write_res = write_file_atomic(&file, serialized.as_bytes());
    if !sealed.encrypted {
        zero_string(&mut serialized);
    }
    if write_res.is_err() {
        return Err((SignInPersistErr::Failed("local"), Some(refresh_token)));
    }
    let grant = sha256_hex(sealed.token.as_bytes());
    *cache = Some(Arc::new(Access {
        token: access_token,
        expires_at,
        account_id: parsed.profile.id.clone(),
        grant,
    }));
    with_profile_state(profile, |st| {
        st.sign_in_phase = SignInPhase::Idle;
        st.signed_out_reason = None;
        st.signed_out_failure = None;
        st.devices_url_available = false;
        st.limits = Some((parsed.profile.id, limits));
        st.invalidate_sync_and_backends();
    });
    drop(refresh_token);
    Ok(())
}

fn is_no_proxy_match(host: &str, port: Option<u16>, no_proxy: &str) -> bool {
    let host_norm = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    for raw in no_proxy.split([',', ';']) {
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

fn open_and_validate_refresh_token(
    stored: &StoredAccount,
    cipher: &dyn CredentialCipher,
) -> Result<SecretBytes, &'static str> {
    let opened = open_account_token(stored, cipher)?;
    let text = opened.as_str().map_err(|_| REQUEST_FAILED)?;
    if !is_valid_token_text(text, MAX_STORED_TOKEN_CHARS) {
        return Err(REQUEST_FAILED);
    }
    Ok(opened)
}

fn is_valid_token_text(text: &str, max_utf16: usize) -> bool {
    let len = utf16_len(text);
    if len == 0 || len > max_utf16 {
        return false;
    }
    !text.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

fn encode_refresh_form(client_id: &str, refresh_token: &str) -> SecretBytes {
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("client_id", client_id)
        .append_pair("refresh_token", refresh_token)
        .finish();
    SecretBytes::new(body.into_bytes())
}

struct ParsedTokenResponse {
    access_token: SecretBytes,
    refresh_token: SecretBytes,
    expires_at: i64,
}

fn parse_token_response(
    response: &HttpResponse,
    expected_account_id: Option<&str>,
    now_ms: i64,
) -> Result<ParsedTokenResponse, &'static str> {
    if (300..400).contains(&response.status) {
        return Err(REQUEST_FAILED);
    }
    if response.body.len() > MAX_TOKEN_RESPONSE_BYTES {
        return Err(REQUEST_FAILED);
    }

    if !(200..300).contains(&response.status) {
        if (400..500).contains(&response.status)
            && let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&response.body)
            && matches!(
                obj.get("error").and_then(Value::as_str),
                Some("invalid_grant" | "account_disabled")
            )
        {
            return Err(OPERATION_RESTRICTED);
        }
        return Err(REQUEST_FAILED);
    }

    let Ok(Value::Object(mut obj)) = serde_json::from_slice::<Value>(&response.body) else {
        return Err(REQUEST_FAILED);
    };

    // Move both token strings out of the JSON map immediately so both scrub on any error path.
    let access_raw = take_secret_string(&mut obj, "access_token");
    let refresh_raw = take_secret_string(&mut obj, "refresh_token");
    let access_token = validate_secret_token(access_raw, MAX_ACCESS_TOKEN_CHARS)?;
    let refresh_token = validate_secret_token(refresh_raw, MAX_STORED_TOKEN_CHARS)?;

    if let Some(token_type) = obj.get("token_type")
        && !token_type.is_null()
        && !token_type
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case("bearer"))
    {
        return Err(REQUEST_FAILED);
    }

    if let Some(expected) = expected_account_id {
        validate_response_account(&obj, expected)?;
    }

    let expires_in = obj
        .get("expires_in")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0 && *v <= MAX_EXPIRES_IN_SECS)
        .ok_or(REQUEST_FAILED)?;
    let raw_ms = (expires_in * 1000.0).floor() as i64;
    let ttl_ms = raw_ms.saturating_sub(EXPIRY_MARGIN_MS).max(0);
    let expires_at = now_ms.saturating_add(ttl_ms);

    Ok(ParsedTokenResponse {
        access_token,
        refresh_token,
        expires_at,
    })
}

fn take_secret_string(obj: &mut Map<String, Value>, key: &str) -> Option<SecretBytes> {
    match obj.remove(key) {
        Some(Value::String(text)) => Some(SecretBytes::new(text.into_bytes())),
        _ => None,
    }
}

fn validate_secret_token(
    secret: Option<SecretBytes>,
    max_utf16: usize,
) -> Result<SecretBytes, &'static str> {
    let secret = secret.ok_or(REQUEST_FAILED)?;
    let valid = secret
        .as_str()
        .is_ok_and(|s| is_valid_token_text(s, max_utf16));
    if !valid {
        return Err(REQUEST_FAILED);
    }
    Ok(secret)
}

fn validate_response_account(
    obj: &Map<String, Value>,
    expected_account_id: &str,
) -> Result<(), &'static str> {
    if let Some(account_val) = obj.get("account")
        && !account_val.is_null()
    {
        let id = account_val
            .as_object()
            .and_then(|acc| acc.get("id"))
            .and_then(Value::as_str);
        if id != Some(expected_account_id) {
            return Err(REQUEST_FAILED);
        }
    }
    for key in ["account_id", "accountId", "sub"] {
        if let Some(val) = obj.get(key)
            && !val.is_null()
            && val.as_str() != Some(expected_account_id)
        {
            return Err(REQUEST_FAILED);
        }
    }
    Ok(())
}

fn persist_rotated_grant(
    profile: &Path,
    file: &Path,
    original: &StoredAccount,
    new_refresh: SecretBytes,
    cipher: &dyn CredentialCipher,
) -> Result<String, &'static str> {
    check_profile_dir(profile)?;
    check_store_file(file)?;
    let current = match read_account_state(profile) {
        AccountLoadState::SignedIn(stored) => stored,
        AccountLoadState::SignedOut | AccountLoadState::Unavailable => {
            return Err(OPERATION_RESTRICTED);
        }
    };
    if current.profile.id != original.profile.id {
        return Err(OPERATION_RESTRICTED);
    }
    if current.token != original.token
        || current.encrypted != original.encrypted
        || current.plain_text != original.plain_text
    {
        return Err(CONFLICT);
    }

    let refresh_str = new_refresh.as_str().map_err(|_| REQUEST_FAILED)?;
    let sealed = seal_account_token(refresh_str, cipher)?;
    drop(new_refresh);

    // Never silently downgrade a previously encrypted grant to plaintext.
    if original.encrypted && (!sealed.encrypted || sealed.plain_text) {
        return Err(OPERATION_RESTRICTED);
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
    let mut serialized = serde_json::to_string_pretty(&doc).map_err(|_| REQUEST_FAILED)?;
    serialized.push('\n');
    let write_res = write_file_atomic(file, serialized.as_bytes());
    if !sealed.encrypted {
        zero_string(&mut serialized);
    }
    write_res.map(|()| super::store::sha256_hex(sealed.token.as_bytes()))
}

fn profile_lock_key(profile: &Path) -> PathBuf {
    let canonical = fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf());
    #[cfg(windows)]
    {
        PathBuf::from(canonical.to_string_lossy().to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        canonical
    }
}

type AccessSlot = Arc<Mutex<Option<Arc<Access>>>>;

fn profile_refresh_mutex(profile: &Path) -> AccessSlot {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, AccessSlot>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = profile_lock_key(profile);
    let mut guard = map
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(guard.entry(key).or_default())
}

fn refresh_lock_file(profile: &Path) -> PathBuf {
    let mut os = account_file(profile).into_os_string();
    os.push(".refresh.lock");
    PathBuf::from(os)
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
    let pid_i64 = json_i64_opt(obj.get("pid"))?;
    let pid = u32::try_from(pid_i64).ok().filter(|&p| p > 0)?;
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

fn next_lock_owner(now_ms: i64) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("rust-{}-{now_ms:x}-{seq:x}", std::process::id())
}

fn acquire_refresh_lock(
    profile: &Path,
    opts: &LockOptions<'_>,
) -> Result<RefreshLockGuard, &'static str> {
    check_profile_dir(profile)?;
    let lock_path = refresh_lock_file(profile);
    let Some(parent) = lock_path.parent() else {
        return Err(OPERATION_RESTRICTED);
    };
    match check_dir_or_missing(parent) {
        Ok(true) => {}
        Ok(false) => return Err(OPERATION_RESTRICTED),
        Err(err) if err.kind() == io::ErrorKind::InvalidInput => return Err(OPERATION_RESTRICTED),
        Err(_) => return Err(REQUEST_FAILED),
    }

    let owner = next_lock_owner((opts.now_ms)());
    let deadline = Instant::now() + opts.wait_timeout;
    let mut corrupt_first_seen: Option<i64> = None;

    loop {
        let now_ms = (opts.now_ms)();
        let payload = serde_json::to_vec(&json!({
            "pid": std::process::id(),
            "owner": owner,
            "createdAt": now_ms,
            "updatedAt": now_ms,
        }))
        .map_err(|_| REQUEST_FAILED)?;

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
                    return Err(REQUEST_FAILED);
                }
                return Ok(RefreshLockGuard {
                    path: lock_path,
                    owner,
                });
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            // Windows reports access denied for CREATE_NEW on a directory.
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                return Err(match fs::symlink_metadata(&lock_path) {
                    Ok(meta) if !is_regular_single_link_file(&meta) => OPERATION_RESTRICTED,
                    _ => REQUEST_FAILED,
                });
            }
            Err(_) => return Err(REQUEST_FAILED),
        }

        // Inspect existing lock file without following symlinks or reparse points.
        let meta = match fs::symlink_metadata(&lock_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if Instant::now() < deadline {
                    continue;
                }
                return Err(CONFLICT);
            }
            Err(_) => return Err(REQUEST_FAILED),
        };
        if !is_regular_single_link_file(&meta) {
            return Err(OPERATION_RESTRICTED);
        }

        let raw = match read_checked_file(&lock_path, MAX_LOCK_FILE_BYTES) {
            Ok(Some(bytes)) => Some(bytes),
            Ok(None) => {
                if Instant::now() < deadline {
                    continue;
                }
                return Err(CONFLICT);
            }
            Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
                return Err(OPERATION_RESTRICTED);
            }
            Err(_) => None,
        };

        let current_now = (opts.now_ms)();
        let record = raw.as_deref().and_then(parse_lock_record);
        let stale = if let Some(ref rec) = record {
            corrupt_first_seen = None;
            !(opts.is_pid_running)(rec.pid)
                || current_now.saturating_sub(rec.updated_at) >= opts.stale_ms
        } else {
            let first = *corrupt_first_seen.get_or_insert(current_now);
            let mtime_age = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_millis()).ok())
                .map_or(0, |mtime_ms| current_now.saturating_sub(mtime_ms));
            current_now.saturating_sub(first) >= opts.corrupt_grace_ms
                || mtime_age >= opts.corrupt_grace_ms
        };

        if stale {
            let expected_owner = record.as_ref().map(|r| r.owner.as_str());
            if reclaim_stale_lock(&lock_path, expected_owner, opts) {
                if Instant::now() < deadline {
                    continue;
                }
                return Err(CONFLICT);
            }
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(CONFLICT);
        }
        thread::sleep(opts.retry_delay.min(remaining));
    }
}

fn reclaim_stale_lock(
    lock_path: &Path,
    expected_owner: Option<&str>,
    opts: &LockOptions<'_>,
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
                    .map_or(0, |mtime_ms| (opts.now_ms)().saturating_sub(mtime_ms));
                if age >= opts.stale_ms.min(opts.corrupt_grace_ms) {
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
        // SAFETY: Opening a process for synchronize-only probing and closing immediately.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            // ERROR_ACCESS_DENIED (5) means the process exists without synchronize permission.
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
        // SAFETY: Signal 0 only checks process existence without delivering a signal.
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
