//! Cloudflare Workers REST API client for artifact publishing.
//!
//! Mirrors `src/host-services/sharing/cloudflare.ts` with strict origin
//! enforcement (`https://api.cloudflare.com`), no redirects, bounded responses,
//! and injectable transport for unit tests.

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::header::AUTHORIZATION;
use reqwest::redirect::Policy;
use serde_json::Value;

use super::store::{
    SharingError, SharingFailure, is_cloudflare_account_id, is_cloudflare_worker, is_dns_subdomain,
};

pub const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";
const CLOUDFLARE_ORIGIN: &str = "https://api.cloudflare.com";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const ACCOUNTS_PER_PAGE: usize = 50;
const MAX_ACCOUNT_PAGES: usize = 20;

const AUTH_CODES: &[i64] = &[1000, 9106, 9109, 10000];
const NOT_FOUND_CODE: i64 = 10007;
const TOO_MANY_WORKERS_CODE: i64 = 10037;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedAccount {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudflareAccountChoice {
    pub id: String,
    pub name: String,
    pub subdomain: Option<String>,
}

pub struct RawHttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

pub trait CloudflareTransport: Sync {
    fn request(
        &self,
        method: &str,
        url: &str,
        token: &str,
        cancelled: &AtomicBool,
    ) -> Result<RawHttpResponse, SharingError>;
}

pub struct ReqwestCloudflareTransport {
    client: Client,
}

impl ReqwestCloudflareTransport {
    pub fn new(raw_settings: &Value) -> Result<Self, SharingError> {
        let mut builder = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT);
        match raw_settings.pointer("/proxy/mode").and_then(Value::as_str) {
            Some("off") => {
                builder = builder.no_proxy();
            }
            Some("manual") => {
                if let Some(proxy_url) = raw_settings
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
        let client = builder
            .build()
            .map_err(|_| SharingError::new(SharingFailure::Network))?;
        Ok(Self { client })
    }
}

impl CloudflareTransport for ReqwestCloudflareTransport {
    fn request(
        &self,
        method: &str,
        url: &str,
        token: &str,
        cancelled: &AtomicBool,
    ) -> Result<RawHttpResponse, SharingError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(SharingError::new(SharingFailure::Network));
        }
        validate_cloudflare_url(url)?;
        let req_method = match method {
            "GET" => reqwest::Method::GET,
            "DELETE" => reqwest::Method::DELETE,
            _ => return Err(SharingError::new(SharingFailure::Failed)),
        };
        let mut resp = self
            .client
            .request(req_method, url)
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .map_err(|_| SharingError::new(SharingFailure::Network))?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(SharingError::new(SharingFailure::Network));
        }
        let mut body = Vec::new();
        (&mut resp)
            .take((MAX_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut body)
            .map_err(|_| SharingError::new(SharingFailure::Network))?;
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(SharingError::new(SharingFailure::Failed));
        }
        Ok(RawHttpResponse {
            status: status.as_u16(),
            body,
        })
    }
}

pub fn validate_cloudflare_url(url: &str) -> Result<(), SharingError> {
    let parsed = Url::parse(url).map_err(|_| SharingError::new(SharingFailure::Failed))?;
    if parsed.origin().ascii_serialization() != CLOUDFLARE_ORIGIN
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    Ok(())
}

fn error_of(status: u16, body: Option<&Value>) -> SharingError {
    let mut codes = Vec::new();
    if let Some(errors) = body.and_then(|v| v.get("errors")).and_then(Value::as_array) {
        for err in errors {
            if let Some(code) = err.get("code").and_then(Value::as_i64) {
                codes.push(code);
            }
        }
    }
    if codes.contains(&TOO_MANY_WORKERS_CODE) {
        return SharingError::new(SharingFailure::WorkerLimit);
    }
    if status == 401 || status == 403 || codes.iter().any(|code| AUTH_CODES.contains(code)) {
        return SharingError::new(SharingFailure::InvalidToken);
    }
    if status == 404 || codes.contains(&NOT_FOUND_CODE) {
        return SharingError::new(SharingFailure::NotFound);
    }
    SharingError::new(SharingFailure::Failed)
}

fn send_envelope(
    transport: &dyn CloudflareTransport,
    token: &str,
    method: &str,
    path: &str,
    cancelled: &AtomicBool,
) -> Result<Value, SharingError> {
    let url = format!("{CLOUDFLARE_API}{path}");
    let resp = transport.request(method, &url, token, cancelled)?;
    let body: Option<Value> = serde_json::from_slice(&resp.body).ok();
    let ok = (200..300).contains(&resp.status);
    let success = body
        .as_ref()
        .and_then(|v| v.get("success"))
        .and_then(Value::as_bool)
        == Some(true);
    if !ok || !success {
        return Err(error_of(resp.status, body.as_ref()));
    }
    body.ok_or_else(|| SharingError::new(SharingFailure::Failed))
}

/// Lists all accounts reachable by `token` (up to 1,000), matching `listAccounts()` in `cloudflare.ts`.
pub fn list_accounts(
    transport: &dyn CloudflareTransport,
    token: &str,
    cancelled: &AtomicBool,
) -> Result<Vec<ListedAccount>, SharingError> {
    let mut accounts = Vec::new();
    let mut seen = 0usize;
    for page in 1..=MAX_ACCOUNT_PAGES {
        let envelope = send_envelope(
            transport,
            token,
            "GET",
            &format!("/accounts?per_page={ACCOUNTS_PER_PAGE}&page={page}"),
            cancelled,
        )?;
        let Some(result) = envelope.get("result").and_then(Value::as_array) else {
            return Err(SharingError::new(SharingFailure::Failed));
        };
        let count = result.len();
        for entry in result {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let (Some(id), Some(name)) = (
                obj.get("id").and_then(Value::as_str),
                obj.get("name").and_then(Value::as_str),
            ) else {
                continue;
            };
            if !is_cloudflare_account_id(id) {
                continue;
            }
            accounts.push(ListedAccount {
                id: id.to_owned(),
                name: name.to_owned(),
            });
        }
        seen += count;
        if count < ACCOUNTS_PER_PAGE {
            return Ok(accounts);
        }
        if let Some(total) = envelope
            .pointer("/result_info/total_count")
            .and_then(Value::as_u64)
            && seen as u64 >= total
        {
            return Ok(accounts);
        }
    }
    Err(SharingError::new(SharingFailure::Failed))
}

/// Fetches the `workers.dev` subdomain for `account_id`, matching `accountSubdomain()` in `cloudflare.ts`.
pub fn account_subdomain(
    transport: &dyn CloudflareTransport,
    token: &str,
    account_id: &str,
    cancelled: &AtomicBool,
) -> Result<Option<String>, SharingError> {
    if !is_cloudflare_account_id(account_id) {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    let envelope = match send_envelope(
        transport,
        token,
        "GET",
        &format!("/accounts/{account_id}/workers/subdomain"),
        cancelled,
    ) {
        Ok(env) => env,
        Err(err) if err.failure == SharingFailure::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let Some(result) = envelope.get("result") else {
        return Err(SharingError::new(SharingFailure::Failed));
    };
    if result.is_null() {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    let Some(sub) = result.get("subdomain").and_then(Value::as_str) else {
        return Ok(None);
    };
    if sub.is_empty() {
        return Ok(None);
    }
    if !is_dns_subdomain(sub) {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    Ok(Some(sub.to_owned()))
}

/// Discovers all accounts a token can publish to with their subdomains, sorted case-insensitively by name.
pub fn find_accounts(
    transport: &dyn CloudflareTransport,
    token: &str,
    cancelled: &AtomicBool,
) -> Result<Vec<CloudflareAccountChoice>, SharingError> {
    let listed = list_accounts(transport, token, cancelled)?;
    let mut found = Vec::with_capacity(listed.len());
    for acc in listed {
        if cancelled.load(Ordering::Acquire) {
            return Err(SharingError::new(SharingFailure::Network));
        }
        match account_subdomain(transport, token, &acc.id, cancelled) {
            Ok(subdomain) => found.push(CloudflareAccountChoice {
                id: acc.id,
                name: acc.name,
                subdomain,
            }),
            Err(err) if err.failure == SharingFailure::InvalidToken => continue,
            Err(err) => return Err(err),
        }
    }
    found.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(found)
}

/// Deletes a Cloudflare Worker script; a 404/not_found counts as already unpublished.
pub fn unpublish_worker(
    transport: &dyn CloudflareTransport,
    token: &str,
    account_id: &str,
    worker_ref: &str,
    cancelled: &AtomicBool,
) -> Result<(), SharingError> {
    if !is_cloudflare_account_id(account_id) || !is_cloudflare_worker(worker_ref) {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    match send_envelope(
        transport,
        token,
        "DELETE",
        &format!("/accounts/{account_id}/workers/scripts/{worker_ref}"),
        cancelled,
    ) {
        Ok(_) => Ok(()),
        Err(err) if err.failure == SharingFailure::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}
