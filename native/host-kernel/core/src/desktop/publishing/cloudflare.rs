//! Cloudflare Workers Static Assets REST API client for artifact publishing.
//!
//! Mirrors `src/host-services/sharing/cloudflare.ts` and `src/host-services/sharing/page.ts`
//! with strict origin enforcement (`https://api.cloudflare.com`), no redirects, bounded
//! responses, proxy support, rollback safety, and injectable transport for offline tests.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::redirect::Policy;
use serde_json::{Map, Value, json};

use crate::desktop::account::store::sha256_hex;
use crate::desktop::account::vault::SystemCredentialCipher;

use super::auto::ARTIFACT_CSP;
use super::kettu::{PageFile, PublishedResult, apply_proxy, resolve_proxy_for_url};
use super::store::{
    ShareAccess, SharingError, SharingFailure, is_cloudflare_account_id, is_cloudflare_worker,
    is_dns_subdomain,
};

pub const CLOUDFLARE_API: &str = "https://api.cloudflare.com/client/v4";
const CLOUDFLARE_ORIGIN: &str = "https://api.cloudflare.com";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const CLOUDFLARE_TIMEOUT_MS: u64 = 30_000;
pub const CLOUDFLARE_UPLOAD_TIMEOUT_MS: u64 = 120_000;
pub const CLOUDFLARE_UPLOAD_MAX_TIMEOUT_MS: u64 = 10 * 60_000;
const MIB: u64 = 1024 * 1024;
const UPLOAD_EXTRA_MS_PER_MIB: u64 = 15_000;
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const ACCOUNTS_PER_PAGE: usize = 50;
const MAX_ACCOUNT_PAGES: usize = 20;

pub const COMPATIBILITY_DATE: &str = "2026-10-01";
pub const WORKER_MODULE: &str =
    "export default { fetch: (request, env) => env.ASSETS.fetch(request) }\n";

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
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

pub struct CloudflareRequestSpec<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub token: &'a str,
    pub body: Option<(&'a str, Vec<u8>)>,
    pub timeout_ms: u64,
}

pub trait CloudflareTransport: Sync {
    fn request(
        &self,
        method: &str,
        url: &str,
        token: &str,
        cancelled: &AtomicBool,
    ) -> Result<RawHttpResponse, SharingError>;

    fn send(
        &self,
        spec: CloudflareRequestSpec<'_>,
        cancelled: &AtomicBool,
    ) -> Result<RawHttpResponse, SharingError> {
        if spec.body.is_some() {
            return Err(SharingError::new(SharingFailure::Unavailable));
        }
        self.request(spec.method, spec.url, spec.token, cancelled)
    }
}

pub struct ReqwestCloudflareTransport {
    client: Client,
}

impl ReqwestCloudflareTransport {
    pub fn new(raw_settings: &Value) -> Result<Self, SharingError> {
        let cf_url =
            Url::parse(CLOUDFLARE_API).map_err(|_| SharingError::new(SharingFailure::Failed))?;
        let route =
            resolve_proxy_for_url(raw_settings, &cf_url, &SystemCredentialCipher, &|key| {
                std::env::var(key).ok()
            })?;
        let builder = Client::builder()
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(Duration::from_millis(CLOUDFLARE_TIMEOUT_MS));
        let client = apply_proxy(builder, &route)?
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
        self.send(
            CloudflareRequestSpec {
                method,
                url,
                token,
                body: None,
                timeout_ms: CLOUDFLARE_TIMEOUT_MS,
            },
            cancelled,
        )
    }

    fn send(
        &self,
        spec: CloudflareRequestSpec<'_>,
        cancelled: &AtomicBool,
    ) -> Result<RawHttpResponse, SharingError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(SharingError::new(SharingFailure::Network));
        }
        validate_cloudflare_url(spec.url)?;
        let req_method = match spec.method {
            "GET" => reqwest::Method::GET,
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            "DELETE" => reqwest::Method::DELETE,
            _ => return Err(SharingError::new(SharingFailure::Failed)),
        };
        let mut req = self
            .client
            .request(req_method, spec.url)
            .timeout(Duration::from_millis(spec.timeout_ms.max(1)))
            .header(AUTHORIZATION, format!("Bearer {}", spec.token));
        if let Some((content_type, bytes)) = spec.body {
            req = req.header(CONTENT_TYPE, content_type).body(bytes);
        }
        let mut resp = req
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

/// Scales an upload timeout by payload size, matching `cloudflareUploadTimeoutMs()`.
pub fn cloudflare_upload_timeout_ms(bytes: u64, base_ms: u64) -> u64 {
    if bytes == 0 {
        return base_ms;
    }
    let extra = (bytes / MIB).saturating_mul(UPLOAD_EXTRA_MS_PER_MIB);
    let cap = base_ms.max(CLOUDFLARE_UPLOAD_MAX_TIMEOUT_MS);
    base_ms.saturating_add(extra).min(cap)
}

/// Builds the published page response headers matching `pageHeaders()` in `page.ts`.
pub fn page_headers() -> Vec<(&'static str, String)> {
    vec![
        (
            "Content-Security-Policy",
            format!("{ARTIFACT_CSP}; frame-ancestors 'self'"),
        ),
        ("X-Robots-Tag", "noindex".to_owned()),
        ("Referrer-Policy", "no-referrer".to_owned()),
        ("X-Content-Type-Options", "nosniff".to_owned()),
    ]
}

/// Renders the Workers Static Assets `_headers` file matching `headersFile()` in `page.ts`.
pub fn headers_file(headers: &[(&str, String)]) -> String {
    let mut out = String::from("/*\n");
    for (name, value) in headers {
        let _ = writeln!(&mut out, "  {name}: {value}");
    }
    out
}

/// Formats `ob-` plus 16 base32 characters from 10 random bytes, matching `workerName()`.
pub fn worker_name_from_bytes(bytes: &[u8; 10]) -> String {
    let mut name = String::with_capacity(19);
    name.push_str("ob-");
    let mut value: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in bytes {
        value = ((value << 8) | u32::from(byte)) & 0xfff;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let idx = ((value >> bits) & 31) as usize;
            name.push(BASE32[idx] as char);
        }
    }
    name
}

/// Generates a random Cloudflare Worker name (`ob-` + 16 base32 chars).
pub fn worker_name() -> Result<String, SharingError> {
    let mut raw = [0u8; 10];
    getrandom::fill(&mut raw).map_err(|_| SharingError::new(SharingFailure::Failed))?;
    Ok(worker_name_from_bytes(&raw))
}

/// Computes the 32-hex-char direct upload manifest hash of `base64 + extension`.
pub fn asset_hash(base64_text: &str, extension: &str) -> String {
    let mut buf = Vec::with_capacity(base64_text.len() + extension.len());
    buf.extend_from_slice(base64_text.as_bytes());
    buf.extend_from_slice(extension.as_bytes());
    sha256_hex(&buf)[..32].to_owned()
}

/// Content-Type for an artifact path by file extension, matching `artifactFileType()`.
pub fn artifact_file_type(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_ascii_lowercase(),
        _ => String::new(),
    };
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "tsv" => "text/tab-separated-values; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        _ => "application/octet-stream",
    }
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

#[allow(clippy::too_many_arguments)]
fn send_envelope_with(
    transport: &dyn CloudflareTransport,
    token: &str,
    method: &str,
    path: &str,
    body: Option<(&str, Vec<u8>)>,
    timeout_ms: u64,
    cancelled: &AtomicBool,
) -> Result<Value, SharingError> {
    let url = format!("{CLOUDFLARE_API}{path}");
    let resp = transport.send(
        CloudflareRequestSpec {
            method,
            url: &url,
            token,
            body,
            timeout_ms,
        },
        cancelled,
    )?;
    let parsed: Option<Value> = serde_json::from_slice(&resp.body).ok();
    let ok = (200..300).contains(&resp.status);
    let success = parsed
        .as_ref()
        .and_then(|v| v.get("success"))
        .and_then(Value::as_bool)
        == Some(true);
    if !ok || !success {
        return Err(error_of(resp.status, parsed.as_ref()));
    }
    parsed.ok_or_else(|| SharingError::new(SharingFailure::Failed))
}

fn send_envelope(
    transport: &dyn CloudflareTransport,
    token: &str,
    method: &str,
    path: &str,
    cancelled: &AtomicBool,
) -> Result<Value, SharingError> {
    send_envelope_with(
        transport,
        token,
        method,
        path,
        None,
        CLOUDFLARE_TIMEOUT_MS,
        cancelled,
    )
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

/// Returns the subset of `worker_refs` still present on Cloudflare. Fails if the script list
/// is paginated (`total_pages > 1`) so missing pages are never mistaken for deleted Workers.
pub fn existing_workers(
    transport: &dyn CloudflareTransport,
    token: &str,
    account_id: &str,
    worker_refs: &[&str],
    cancelled: &AtomicBool,
) -> Result<HashSet<String>, SharingError> {
    if !is_cloudflare_account_id(account_id) {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    let envelope = send_envelope(
        transport,
        token,
        "GET",
        &format!("/accounts/{account_id}/workers/scripts"),
        cancelled,
    )?;
    if envelope
        .pointer("/result_info/total_pages")
        .and_then(Value::as_u64)
        .is_some_and(|pages| pages > 1)
    {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    let Some(list) = envelope.get("result").and_then(Value::as_array) else {
        return Err(SharingError::new(SharingFailure::Failed));
    };
    let names: HashSet<&str> = list
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str))
        .collect();
    Ok(worker_refs
        .iter()
        .filter(|&&r| names.contains(r))
        .map(|&r| r.to_owned())
        .collect())
}

struct PreparedAsset {
    path: String,
    base64: String,
    size: usize,
    mime: &'static str,
    hash: String,
}

fn prepare_asset(path: String, bytes: &[u8], mime: &'static str) -> PreparedAsset {
    let base64 = STANDARD.encode(bytes);
    let extension = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rfind('.').map(|idx| &name[idx + 1..]))
        .unwrap_or("");
    let hash = asset_hash(&base64, extension);
    PreparedAsset {
        path,
        base64,
        size: bytes.len(),
        mime,
        hash,
    }
}

fn random_boundary() -> Result<String, SharingError> {
    let mut rand_bytes = [0u8; 16];
    getrandom::fill(&mut rand_bytes).map_err(|_| SharingError::new(SharingFailure::Failed))?;
    let mut boundary = String::from("----KettuCf");
    for b in rand_bytes {
        let _ = write!(&mut boundary, "{b:02x}");
    }
    Ok(boundary)
}

fn encode_bucket_multipart(parts: &[&PreparedAsset]) -> Result<(String, Vec<u8>), SharingError> {
    let boundary = random_boundary()?;
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(b"--");
        body.extend_from_slice(boundary.as_bytes());
        body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        body.extend_from_slice(part.hash.as_bytes());
        body.extend_from_slice(b"\"; filename=\"");
        body.extend_from_slice(part.hash.as_bytes());
        body.extend_from_slice(b"\"\r\nContent-Type: ");
        body.extend_from_slice(part.mime.as_bytes());
        body.extend_from_slice(b"\r\n\r\n");
        body.extend_from_slice(part.base64.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

fn encode_script_multipart(metadata_json: &[u8]) -> Result<(String, Vec<u8>), SharingError> {
    let boundary = random_boundary()?;
    let mut body = Vec::with_capacity(metadata_json.len() + WORKER_MODULE.len() + 256);
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"metadata\"\r\nContent-Type: application/json\r\n\r\n",
    );
    body.extend_from_slice(metadata_json);
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(
        b"\r\nContent-Disposition: form-data; name=\"index.js\"; filename=\"index.js\"\r\nContent-Type: application/javascript+module\r\n\r\n",
    );
    body.extend_from_slice(WORKER_MODULE.as_bytes());
    body.extend_from_slice(b"\r\n--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

#[allow(clippy::too_many_arguments)]
fn deploy_worker_assets(
    transport: &dyn CloudflareTransport,
    token: &str,
    account_id: &str,
    worker: &str,
    files: &[PageFile],
    cancelled: &AtomicBool,
    mut on_before_script_write: Option<&mut dyn FnMut(&str) -> Result<(), SharingError>>,
) -> Result<(), SharingError> {
    if !is_cloudflare_account_id(account_id) || !is_cloudflare_worker(worker) {
        return Err(SharingError::new(SharingFailure::Failed));
    }
    if files
        .iter()
        .any(|f| f.path == "_headers" || f.path == "_redirects")
    {
        return Err(SharingError::new(SharingFailure::Failed));
    }

    let headers_text = headers_file(&page_headers());
    let mut assets = Vec::with_capacity(files.len() + 1);
    for file in files {
        assets.push(prepare_asset(
            format!("/{}", file.path),
            &file.bytes,
            artifact_file_type(&file.path),
        ));
    }
    assets.push(prepare_asset(
        "/_headers".to_owned(),
        headers_text.as_bytes(),
        "text/plain; charset=utf-8",
    ));

    let mut manifest = Map::with_capacity(assets.len());
    for asset in &assets {
        manifest.insert(
            asset.path.clone(),
            json!({ "hash": asset.hash, "size": asset.size }),
        );
    }
    let session_body = serde_json::to_vec(&json!({ "manifest": manifest }))
        .map_err(|_| SharingError::new(SharingFailure::Failed))?;
    let scripts_base = format!("/accounts/{account_id}/workers/scripts");
    let session_env = send_envelope_with(
        transport,
        token,
        "POST",
        &format!("{scripts_base}/{worker}/assets-upload-session"),
        Some(("application/json", session_body)),
        CLOUDFLARE_TIMEOUT_MS,
        cancelled,
    )?;
    let session_result = session_env
        .get("result")
        .and_then(Value::as_object)
        .ok_or_else(|| SharingError::new(SharingFailure::Failed))?;
    let upload_jwt = session_result
        .get("jwt")
        .and_then(Value::as_str)
        .ok_or_else(|| SharingError::new(SharingFailure::Failed))?;
    let buckets = session_result
        .get("buckets")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut completion: Option<String> = if buckets.is_empty() {
        Some(upload_jwt.to_owned())
    } else {
        None
    };

    for bucket in buckets {
        let hashes = bucket.as_array().map(Vec::as_slice).unwrap_or(&[]);
        let mut bucket_parts = Vec::with_capacity(hashes.len());
        let mut bucket_bytes = 0u64;
        for raw_hash in hashes {
            let hash = raw_hash
                .as_str()
                .ok_or_else(|| SharingError::new(SharingFailure::Failed))?;
            let asset = assets
                .iter()
                .find(|a| a.hash == hash)
                .ok_or_else(|| SharingError::new(SharingFailure::Failed))?;
            bucket_bytes = bucket_bytes.saturating_add(asset.base64.len() as u64);
            bucket_parts.push(asset);
        }
        let (ct, body) = encode_bucket_multipart(&bucket_parts)?;
        let timeout_ms = cloudflare_upload_timeout_ms(bucket_bytes, CLOUDFLARE_UPLOAD_TIMEOUT_MS);
        let upload_env = send_envelope_with(
            transport,
            upload_jwt,
            "POST",
            &format!("/accounts/{account_id}/workers/assets/upload?base64=true"),
            Some((&ct, body)),
            timeout_ms,
            cancelled,
        )?;
        if let Some(jwt) = upload_env
            .get("result")
            .and_then(|r| r.get("jwt"))
            .and_then(Value::as_str)
        {
            completion = Some(jwt.to_owned());
        }
    }

    let completion_jwt = completion.ok_or_else(|| SharingError::new(SharingFailure::Failed))?;
    let metadata = json!({
        "main_module": "index.js",
        "compatibility_date": COMPATIBILITY_DATE,
        "bindings": [{ "name": "ASSETS", "type": "assets" }],
        "assets": {
            "jwt": completion_jwt,
            "config": { "_headers": headers_text }
        }
    });
    let metadata_bytes =
        serde_json::to_vec(&metadata).map_err(|_| SharingError::new(SharingFailure::Failed))?;
    let (script_ct, script_body) = encode_script_multipart(&metadata_bytes)?;

    if let Some(callback) = on_before_script_write.as_mut() {
        callback(worker)?;
    }
    let _ = send_envelope_with(
        transport,
        token,
        "PUT",
        &format!("{scripts_base}/{worker}"),
        Some((&script_ct, script_body)),
        CLOUDFLARE_UPLOAD_TIMEOUT_MS,
        cancelled,
    )?;
    Ok(())
}

/// Error returned by [`publish_worker`], separating rollback failures so callers keep
/// tracking an orphan Worker in `pendingCleanups`.
#[derive(Clone, Debug)]
pub enum CloudflarePublishError {
    Sharing(SharingError),
    RollbackFailed { worker: String, cause: SharingError },
}

impl CloudflarePublishError {
    pub fn failure(&self) -> SharingFailure {
        match self {
            Self::Sharing(err) => err.failure,
            Self::RollbackFailed { cause, .. } => cause.failure,
        }
    }
}

/// Publishes static files as a new Cloudflare Worker with Workers Static Assets,
/// matching `Cloudflare.publishWorker()` in `cloudflare.ts`.
#[allow(clippy::too_many_arguments)]
pub fn publish_worker(
    transport: &dyn CloudflareTransport,
    token: &str,
    account_id: &str,
    subdomain: &str,
    files: &[PageFile],
    worker_override: Option<&str>,
    reused: bool,
    cancelled: &AtomicBool,
    on_before_script_write: &mut dyn FnMut(&str) -> Result<(), SharingError>,
    on_confirmed_absent: &mut dyn FnMut(&str),
) -> Result<PublishedResult, CloudflarePublishError> {
    if !is_cloudflare_account_id(account_id) || !is_dns_subdomain(subdomain) {
        return Err(CloudflarePublishError::Sharing(SharingError::new(
            SharingFailure::Failed,
        )));
    }
    let worker = match worker_override {
        Some(existing) => existing.to_owned(),
        None => worker_name().map_err(CloudflarePublishError::Sharing)?,
    };
    if !is_cloudflare_worker(&worker) {
        return Err(CloudflarePublishError::Sharing(SharingError::new(
            SharingFailure::Failed,
        )));
    }

    let mut script_write_attempted = false;
    let mut script_deployed = false;
    let mut before_write = |w: &str| -> Result<(), SharingError> {
        on_before_script_write(w)?;
        script_write_attempted = true;
        Ok(())
    };

    let step_res = deploy_worker_assets(
        transport,
        token,
        account_id,
        &worker,
        files,
        cancelled,
        Some(&mut before_write),
    )
    .and_then(|()| {
        script_deployed = true;
        let sub_body = serde_json::to_vec(&json!({
            "enabled": true,
            "previews_enabled": false,
        }))
        .map_err(|_| SharingError::new(SharingFailure::Failed))?;
        send_envelope_with(
            transport,
            token,
            "POST",
            &format!("/accounts/{account_id}/workers/scripts/{worker}/subdomain"),
            Some(("application/json", sub_body)),
            CLOUDFLARE_TIMEOUT_MS,
            cancelled,
        )
        .map(|_| ())
    });

    if let Err(err) = step_res {
        let definite_pre_create = !reused
            && !script_deployed
            && (!script_write_attempted
                || matches!(
                    err.failure,
                    SharingFailure::WorkerLimit | SharingFailure::InvalidToken
                ));
        if definite_pre_create {
            on_confirmed_absent(&worker);
            return Err(CloudflarePublishError::Sharing(err));
        }
        if unpublish_worker(transport, token, account_id, &worker, cancelled).is_err() {
            return Err(CloudflarePublishError::RollbackFailed { worker, cause: err });
        }
        on_confirmed_absent(&worker);
        return Err(CloudflarePublishError::Sharing(err));
    }

    Ok(PublishedResult {
        url: format!("https://{worker}.{subdomain}.workers.dev/"),
        ref_id: worker,
        access: ShareAccess::Public,
        code: None,
    })
}

/// Replaces the static assets of an existing Cloudflare Worker.
pub fn update_worker(
    transport: &dyn CloudflareTransport,
    token: &str,
    account_id: &str,
    worker_ref: &str,
    files: &[PageFile],
    cancelled: &AtomicBool,
) -> Result<(), SharingError> {
    deploy_worker_assets(
        transport, token, account_id, worker_ref, files, cancelled, None,
    )
}
