//! Native official OAuth refresh-token exchange for already signed-in desktop profiles.
//!
//! Used off the UI thread by desktop profile sync and webhook connectors to obtain short-lived
//! official Kettu access tokens without waking the Node.js host when direct official HTTPS is
//! configured. Mirrors `src/host-services/account/index.ts`, `store.ts`, and
//! `src/shared/account-api.ts`.
//!
//! Invariants:
//! - Only contacts the fixed official endpoint `https://www.kettu.sh/api/oauth/token` over HTTPS
//!   with `reqwest` blocking rustls, no redirects, tightly bounded timeouts, and a 64 KiB response
//!   cap.
//! - Preflights settings, proxy policy, active environment proxies, and custom account URL
//!   overrides strictly BEFORE any lock, disk write, or network request. `Err("needs_host")` is
//!   never returned after any side effect.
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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::redirect::Policy;
use serde_json::{Map, Value, json};

use super::store::{
    ACCOUNT_VERSION, AccountLoadState, CONFLICT, MAX_STORED_TOKEN_CHARS, NEEDS_HOST,
    OPERATION_RESTRICTED, REQUEST_FAILED, StoredAccount, account_file, check_dir_or_missing,
    check_profile_dir, check_store_file, is_regular_single_link_file, is_symlink_or_reparse,
    json_i64_opt, opt_bool_field, read_account_state, read_checked_file, utf16_len,
    write_file_atomic,
};
use super::vault::{
    CredentialCipher, SecretBytes, SystemCredentialCipher, open_account_token, seal_account_token,
    zero_bytes, zero_string,
};

const OFFICIAL_ACCOUNT_HOST: &str = "www.kettu.sh";
const OFFICIAL_ACCOUNT_PORT: u16 = 443;
const OFFICIAL_TOKEN_PATH: &str = "/api/oauth/token";
const OFFICIAL_TOKEN_ENDPOINT: &str = "https://www.kettu.sh/api/oauth/token";
const ACCOUNT_URL_ENV: &str = "KETTU_ACCOUNT_URL";
const DESKTOP_CLIENT_ID: &str = "kettu-desktop";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TOKEN_RESPONSE_BYTES: usize = 64 * 1024;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProxyMode {
    Environment,
    Off,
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
        client_id: &str,
        refresh_token: &SecretBytes,
    ) -> Result<HttpResponse, &'static str>;
}

struct ReqwestTokenTransport;

impl TokenTransport for ReqwestTokenTransport {
    fn post_refresh(
        &self,
        endpoint: &Url,
        client_id: &str,
        refresh_token: &SecretBytes,
    ) -> Result<HttpResponse, &'static str> {
        let validated = validate_official_token_endpoint(endpoint.as_str())?;
        let refresh_str = refresh_token.as_str().map_err(|_| REQUEST_FAILED)?;
        let form_body = encode_refresh_form(client_id, refresh_str);

        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|_| REQUEST_FAILED)?;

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
/// redirects and must be invoked off the UI thread. Persists rotated refresh tokens atomically
/// to `<profile>/remote/account.json` without ever writing the access token to disk.
///
/// Returns `Err("needs_host")` only during preflight before any lock, disk write, or network call
/// when settings, proxy routing, or account URL overrides require the Node.js host.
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
    let endpoint = preflight(profile, raw, cipher, env_lookup)?;

    // Serialize concurrent refresh rotations for this profile in-process and cross-process.
    let profile_mutex = profile_refresh_mutex(profile);
    let mut cache = profile_mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *cache = None;
    rotate(profile, cipher, transport, lock_opts, &endpoint)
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
    let endpoint = preflight(profile, raw, cipher, env_lookup)?;
    let slot = profile_refresh_mutex(profile);
    let mut cache = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(token) = cache.as_ref()
        && !token.is_expired_at((lock_opts.now_ms)())
        && !refused.is_some_and(|old| std::ptr::eq(old, token.as_ref()))
        && let AccountLoadState::SignedIn(account) = read_account_state(profile)
        && token.matches_account(&account.profile.id)
        && token.grant == super::store::sha256_hex(account.token.as_bytes())
    {
        return Ok(Arc::clone(token));
    }
    *cache = None;
    let token = Arc::new(rotate(profile, cipher, transport, lock_opts, &endpoint)?);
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
        || access.grant != super::store::sha256_hex(current.token.as_bytes())
    {
        return Err(CONFLICT);
    }
    let doc = json!({
        "version": ACCOUNT_VERSION,
        "profile": {
            "id":current.profile.id,
            "email":me["account"]["email"],
            "name":me["account"]["name"],
            "avatarUrl":me["account"]["avatarUrl"],
        },
        "subscription":me["subscription"]["status"],
        "token":current.token,
        "encrypted":current.encrypted,
        "plainText":current.plain_text,
    });
    if me["account"].get("avatarUrl").is_none() || me["account"].get("name").is_none() {
        return Err(REQUEST_FAILED);
    }
    let updated = super::store::parse_stored_account(&doc).ok_or(REQUEST_FAILED)?;
    if current != updated {
        let text = SecretBytes::new(serde_json::to_vec(&doc).map_err(|_| REQUEST_FAILED)?);
        write_file_atomic(&file, text.as_bytes())?;
    }
    Ok(())
}

fn rotate(
    profile: &Path,
    cipher: &dyn CredentialCipher,
    transport: &dyn TokenTransport,
    lock_opts: &LockOptions<'_>,
    endpoint: &Url,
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

    // Perform the single bounded refresh exchange. No `needs_host` fallback beyond this point.
    let response = transport.post_refresh(endpoint, DESKTOP_CLIENT_ID, &original_refresh)?;
    drop(original_refresh);

    let now_ms = (lock_opts.now_ms)();
    let parsed = parse_token_response(&response, &original.profile.id, now_ms)?;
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
) -> Result<Url, &'static str> {
    let proxy_mode = parse_settings_for_refresh(raw)?;
    check_account_url_env(env_lookup)?;
    let endpoint = validate_official_token_endpoint(OFFICIAL_TOKEN_ENDPOINT)?;
    if proxy_mode == ProxyMode::Environment
        && has_active_env_proxy(
            OFFICIAL_ACCOUNT_HOST,
            Some(OFFICIAL_ACCOUNT_PORT),
            env_lookup,
        )
    {
        return Err(NEEDS_HOST);
    }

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

    Ok(endpoint)
}

fn parse_settings_for_refresh(raw: &Value) -> Result<ProxyMode, &'static str> {
    let map = match raw {
        Value::Null => return Ok(ProxyMode::Environment),
        Value::Object(map) => map,
        _ => return Err(NEEDS_HOST),
    };

    if matches!(map.get("unread"), Some(Value::Bool(true))) {
        return Err(NEEDS_HOST);
    }
    if let Some(version) = map.get("version")
        && json_i64_opt(Some(version)) != Some(1)
    {
        return Err(NEEDS_HOST);
    }

    let cloud = match map.get("cloud") {
        None | Some(Value::Null) => true,
        Some(Value::Object(obj)) => opt_bool_field(obj, "enabled", true)?,
        Some(_) => return Err(NEEDS_HOST),
    };
    if !cloud {
        return Err(OPERATION_RESTRICTED);
    }

    match map.get("proxy") {
        None | Some(Value::Null) => Ok(ProxyMode::Environment),
        Some(Value::Object(obj)) => match obj.get("mode").and_then(Value::as_str) {
            Some("off") => Ok(ProxyMode::Off),
            Some("environment") => Ok(ProxyMode::Environment),
            _ => Err(NEEDS_HOST),
        },
        Some(_) => Err(NEEDS_HOST),
    }
}

fn check_account_url_env(env_lookup: &dyn Fn(&str) -> Option<String>) -> Result<(), &'static str> {
    let Some(raw) = env_lookup(ACCOUNT_URL_ENV) else {
        return Ok(());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let url = Url::parse(trimmed).map_err(|_| NEEDS_HOST)?;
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
        Err(NEEDS_HOST)
    }
}

fn validate_official_token_endpoint(raw: &str) -> Result<Url, &'static str> {
    let url = Url::parse(raw).map_err(|_| OPERATION_RESTRICTED)?;
    let allowed = url.scheme() == "https"
        && url.host_str() == Some(OFFICIAL_ACCOUNT_HOST)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == OFFICIAL_TOKEN_PATH
        && url.query().is_none()
        && url.fragment().is_none();
    if allowed {
        Ok(url)
    } else {
        Err(OPERATION_RESTRICTED)
    }
}

fn has_active_env_proxy(
    host: &str,
    port: Option<u16>,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> bool {
    const PROXY_VARS: [&str; 4] = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"];
    let has_proxy = PROXY_VARS
        .iter()
        .any(|var| env_lookup(var).is_some_and(|v| !v.trim().is_empty()));
    if !has_proxy {
        return false;
    }
    let no_proxy = env_lookup("NO_PROXY")
        .filter(|v| !v.trim().is_empty())
        .or_else(|| env_lookup("no_proxy"))
        .unwrap_or_default();
    !is_no_proxy_match(host, port, &no_proxy)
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
    expected_account_id: &str,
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

    validate_response_account(&obj, expected_account_id)?;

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
