//! Kettu Sharing API (`<base>/api/v1/shares`) client and unanswered publish
//! reconciliation.
//!
//! Mirrors `src/host-services/sharing/kettu.ts`, `src/host-services/sharing/unanswered.ts`,
//! and `src/shared/kettu-hosts.ts` (`guardKettuFetch`).

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::redirect::Policy;
use serde_json::Value;

use crate::desktop::account::oauth::{self, Access};
use crate::desktop::account::store::{AccountLoadState, json_safe_u64, read_account_state};
use crate::desktop::account::vault::SecretBytes;

use super::store::{
    ShareAccess, SharingError, SharingFailure, UnansweredPublish, is_access_code, is_kettu_page,
    page_url,
};

pub const DEFAULT_KETTU_BASE: &str = "https://www.kettu.sh";
pub const TIMEOUT_MS: u64 = 120_000;
pub const METADATA_TIMEOUT_MS: u64 = 30_000;
pub const SETTLE_TIMEOUT_MS: u64 = 15_000;
pub const SETTLED_AFTER_MS: u64 = 15_000;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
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

pub struct ReqwestKettuTransport {
    raw_settings: Value,
}

impl ReqwestKettuTransport {
    pub fn new(raw_settings: Value) -> Self {
        Self { raw_settings }
    }

    fn build_client(&self, timeout_ms: u64) -> Result<Client, SharingError> {
        let mut builder = Client::builder()
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(Duration::from_millis(timeout_ms));
        match self
            .raw_settings
            .pointer("/proxy/mode")
            .and_then(Value::as_str)
        {
            Some("off") => {
                builder = builder.no_proxy();
            }
            Some("manual") => {
                if let Some(proxy_url) = self
                    .raw_settings
                    .pointer("/proxy/url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let proxy = reqwest::Proxy::all(proxy_url)
                        .map_err(|_| SharingError::new(SharingFailure::Network))?;
                    builder = builder.proxy(proxy);
                } else {
                    builder = builder.no_proxy();
                }
            }
            _ => {}
        }
        builder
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
        let client = self.build_client(spec.timeout_ms)?;
        let method = match spec.method {
            "GET" => reqwest::Method::GET,
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            "DELETE" => reqwest::Method::DELETE,
            _ => return Err(SharingError::new(SharingFailure::Failed)),
        };
        let mut req = client
            .request(method, spec.url)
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

/// Optional external OAuth token provider hook for environments where
/// `crate::desktop::account::oauth::access` preflight returns `Err("needs_host")`
/// (for example manual proxy, active environment proxy, or custom `KETTU_ACCOUNT_URL`).
pub trait KettuTokenProvider: Send + Sync {
    fn access_token(
        &self,
        profile: &Path,
        raw_settings: &Value,
        expected_account_id: &str,
        force_refresh: bool,
    ) -> Result<SecretBytes, SharingError>;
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
/// defaulting to [`crate::desktop::account::oauth::access`].
pub fn with_kettu_token_using<T>(
    profile: &Path,
    raw_settings: &Value,
    expected_account_id: &str,
    cloud_enabled: bool,
    provider: Option<&dyn KettuTokenProvider>,
    mut call: impl FnMut(&str) -> Result<T, SharingError>,
) -> Result<T, SharingError> {
    if !cloud_enabled {
        return Err(SharingError::new(SharingFailure::SignedOut));
    }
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
                Err("needs_host") => {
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
    Err(SharingError::new(SharingFailure::SignedOut))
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
