//! SSRF-safe, deadline-bounded HTTP/HTTPS HTML metadata fetcher with DNS
//! pinning, manual redirect validation, and proxy policy enforcement.

use std::collections::HashMap;
use std::io::Read;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, ACCEPT_ENCODING, ACCEPT_LANGUAGE, USER_AGENT};
use reqwest::redirect::Policy;
use serde_json::Value;

use super::meta::{
    PreviewReply, WEB_PREVIEW_MAX_HTML_BYTES, decode_html_buffer, decompress_body,
    is_html_content_type, parse_web_meta, project_meta_to_preview,
};
use super::url_guard::{
    display_host, is_public_hostname, is_public_ip_addr, parse_redirect_preview_url,
};

pub const WEB_PREVIEW_TIMEOUT_MS: u64 = 5_000;
pub const WEB_PREVIEW_MAX_REDIRECTS: usize = 3;

const PREVIEW_USER_AGENT: &str =
    "Mozilla/5.0 (compatible; Oinas/1.0; +https://github.com/Ariember/Oinas)";
const PREVIEW_ACCEPT: &str = "text/html,application/xhtml+xml;q=0.9,*/*;q=0.1";
const PREVIEW_ACCEPT_ENCODING: &str = "gzip, deflate, identity";
const PREVIEW_ACCEPT_LANGUAGE: &str = "zh-CN,zh;q=0.9,en;q=0.8";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxyRoute {
    Direct,
    HttpProxy(String),
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchError {
    UnsupportedProxy,
    Blocked,
    Timeout,
    Network,
}

pub struct RawHttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub truncated: bool,
}

pub trait HttpTransport: Send + Sync {
    fn get_html(
        &self,
        url: &Url,
        proxy: &ProxyRoute,
        deadline: Instant,
        public_suffix_ok: &dyn Fn(&str) -> bool,
    ) -> Result<RawHttpResponse, FetchError>;
}

pub struct LiveHttpTransport;

impl HttpTransport for LiveHttpTransport {
    fn get_html(
        &self,
        url: &Url,
        proxy: &ProxyRoute,
        deadline: Instant,
        public_suffix_ok: &dyn Fn(&str) -> bool,
    ) -> Result<RawHttpResponse, FetchError> {
        let host = url.host_str().ok_or(FetchError::Blocked)?;
        let clean_host = host.strip_suffix('.').unwrap_or(host);
        if !is_public_hostname(clean_host) || !public_suffix_ok(clean_host) {
            return Err(FetchError::Blocked);
        }
        let port = url.port_or_known_default().ok_or(FetchError::Blocked)?;

        let remaining = remaining_budget(deadline)?;
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(remaining)
            .timeout(remaining);

        match proxy {
            ProxyRoute::Direct => {
                let public_addrs = resolve_public_addrs_with_deadline(clean_host, port, deadline)?;
                let remaining = remaining_budget(deadline)?;
                builder = builder
                    .connect_timeout(remaining)
                    .timeout(remaining)
                    .resolve_to_addrs(clean_host, &public_addrs);
            }
            ProxyRoute::HttpProxy(proxy_url) => {
                let parsed_proxy = reqwest::Proxy::all(proxy_url.as_str())
                    .map_err(|_| FetchError::UnsupportedProxy)?;
                builder = builder.proxy(parsed_proxy);
            }
            ProxyRoute::Unsupported => return Err(FetchError::UnsupportedProxy),
        }

        let client = builder.build().map_err(|_| FetchError::Network)?;
        let response = client
            .get(url.clone())
            .header(USER_AGENT, PREVIEW_USER_AGENT)
            .header(ACCEPT, PREVIEW_ACCEPT)
            .header(ACCEPT_ENCODING, PREVIEW_ACCEPT_ENCODING)
            .header(ACCEPT_LANGUAGE, PREVIEW_ACCEPT_LANGUAGE)
            .send()
            .map_err(|err| {
                if err.is_timeout() {
                    FetchError::Timeout
                } else {
                    FetchError::Network
                }
            })?;

        let status = response.status().as_u16();
        let mut headers = HashMap::new();
        for (name, value) in response.headers() {
            if let Ok(text) = value.to_str() {
                let key = name.as_str().to_ascii_lowercase();
                headers
                    .entry(key)
                    .and_modify(|existing: &mut String| {
                        existing.push_str(", ");
                        existing.push_str(text);
                    })
                    .or_insert_with(|| text.to_owned());
            }
        }

        // Redirects need no body read.
        if is_redirect_status(status) {
            return Ok(RawHttpResponse {
                status,
                headers,
                body: Vec::new(),
                truncated: false,
            });
        }

        // Non-2xx or non-HTML responses need no body read.
        if !(200..300).contains(&status) {
            return Ok(RawHttpResponse {
                status,
                headers,
                body: Vec::new(),
                truncated: false,
            });
        }
        if !headers
            .get("content-type")
            .is_some_and(|ct| is_html_content_type(ct))
        {
            return Ok(RawHttpResponse {
                status,
                headers,
                body: Vec::new(),
                truncated: false,
            });
        }

        let (body, truncated) = read_body_bounded(response, WEB_PREVIEW_MAX_HTML_BYTES, deadline)?;
        Ok(RawHttpResponse {
            status,
            headers,
            body,
            truncated,
        })
    }
}

fn remaining_budget(deadline: Instant) -> Result<Duration, FetchError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        Err(FetchError::Timeout)
    } else {
        Ok(rem)
    }
}

fn read_body_bounded(
    mut reader: impl Read,
    max_bytes: usize,
    deadline: Instant,
) -> Result<(Vec<u8>, bool), FetchError> {
    let mut body = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        if Instant::now() >= deadline {
            return Err(FetchError::Timeout);
        }
        match reader.read(&mut buf) {
            Ok(0) => return Ok((body, false)),
            Ok(n) => {
                if body.len().saturating_add(n) > max_bytes {
                    let keep = max_bytes.saturating_sub(body.len());
                    body.extend_from_slice(&buf[..keep]);
                    return Ok((body, true));
                }
                body.extend_from_slice(&buf[..n]);
            }
            Err(_) => return Err(FetchError::Network),
        }
    }
}

pub fn filter_public_addrs(
    addrs: impl IntoIterator<Item = SocketAddr>,
) -> Result<Vec<SocketAddr>, FetchError> {
    let allowed: Vec<SocketAddr> = addrs
        .into_iter()
        .filter(|addr| is_public_ip_addr(addr.ip()))
        .collect();
    if allowed.is_empty() {
        Err(FetchError::Blocked)
    } else {
        Ok(allowed)
    }
}

fn resolve_public_addrs_with_deadline(
    host: &str,
    port: u16,
    deadline: Instant,
) -> Result<Vec<SocketAddr>, FetchError> {
    let remaining = remaining_budget(deadline)?;
    let (tx, rx) = mpsc::sync_channel(1);
    let host_owned = host.to_owned();
    let _ = thread::Builder::new()
        .name("linkpreview-dns".into())
        .spawn(move || {
            let resolved = (host_owned.as_str(), port)
                .to_socket_addrs()
                .map(|iter| iter.collect::<Vec<_>>());
            let _ = tx.send(resolved);
        })
        .map_err(|_| FetchError::Network)?;

    let addrs = match rx.recv_timeout(remaining) {
        Ok(Ok(addrs)) => addrs,
        Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => return Err(FetchError::Network),
        Err(mpsc::RecvTimeoutError::Timeout) => return Err(FetchError::Timeout),
    };
    filter_public_addrs(addrs)
}

pub fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Resolves the proxy policy for `url` from raw desktop settings (`networkProxy` /
/// `proxy`) and environment variables without ever leaking proxy URLs or secrets.
pub fn resolve_proxy_route(
    raw_settings: &Value,
    url: &Url,
    env_lookup: impl Fn(&str) -> Option<String>,
) -> ProxyRoute {
    let stored = raw_settings
        .get("networkProxy")
        .filter(|v| !v.is_null())
        .or_else(|| raw_settings.get("proxy").filter(|v| !v.is_null()));

    if let Some(cfg) = stored {
        let Some(obj) = cfg.as_object() else {
            return ProxyRoute::Unsupported;
        };
        if obj.contains_key("sealedUrl") || obj.contains_key("sealed") {
            return ProxyRoute::Unsupported;
        }
        if let Some(mode) = obj.get("mode").and_then(Value::as_str) {
            match mode {
                "off" | "direct" => return ProxyRoute::Direct,
                "environment" => return resolve_env_proxy(url, env_lookup),
                "custom" => {}
                _ => return ProxyRoute::Unsupported,
            }
        }
        let Some(proxy_url) = obj.get("url").and_then(Value::as_str) else {
            return ProxyRoute::Unsupported;
        };
        let no_proxy = obj.get("noProxy").and_then(Value::as_str).unwrap_or("");
        if matches_no_proxy(url, no_proxy) {
            return ProxyRoute::Direct;
        }
        return classify_proxy_url(proxy_url, true);
    }

    resolve_env_proxy(url, env_lookup)
}

fn resolve_env_proxy(url: &Url, env_lookup: impl Fn(&str) -> Option<String>) -> ProxyRoute {
    let no_proxy = env_lookup("NO_PROXY")
        .or_else(|| env_lookup("no_proxy"))
        .unwrap_or_default();
    if matches_no_proxy(url, &no_proxy) {
        return ProxyRoute::Direct;
    }
    let candidates: &[&str] = if url.scheme() == "https" {
        &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
    } else {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    for key in candidates {
        if let Some(val) = env_lookup(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return classify_proxy_url(trimmed, false);
            }
        }
    }
    ProxyRoute::Direct
}

fn classify_proxy_url(raw: &str, reject_credentials: bool) -> ProxyRoute {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return ProxyRoute::Unsupported;
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let Ok(parsed) = Url::parse(&candidate) else {
        return ProxyRoute::Unsupported;
    };
    if reject_credentials && (!parsed.username().is_empty() || parsed.password().is_some()) {
        return ProxyRoute::Unsupported;
    }
    match parsed.scheme() {
        "http" | "https" => ProxyRoute::HttpProxy(parsed.as_str().to_owned()),
        _ => ProxyRoute::Unsupported,
    }
}

pub fn matches_no_proxy(url: &Url, no_proxy: &str) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let port = url.port_or_known_default();
    for entry in no_proxy.split([',', ' ', '\t', '\n', '\r']) {
        let token = entry.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if token == "*" {
            return true;
        }
        let (pattern_host, pattern_port) = match token.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() && !h.contains(']') && p.parse::<u16>().is_ok() => {
                (h, p.parse::<u16>().ok())
            }
            _ => (token.as_str(), None),
        };
        if let Some(expected_port) = pattern_port
            && port != Some(expected_port)
        {
            continue;
        }
        let suffix = pattern_host
            .strip_prefix("*.")
            .or_else(|| pattern_host.strip_prefix('.'))
            .unwrap_or(pattern_host)
            .trim_end_matches('.');
        if suffix.is_empty() {
            continue;
        }
        if host == suffix || host.ends_with(&format!(".{suffix}")) {
            return true;
        }
    }
    false
}

/// Computes a secret-free fingerprint of the active proxy settings so switching
/// proxy configuration does not serve stale cached preview failures/results.
pub fn proxy_cache_fingerprint(
    raw_settings: &Value,
    url: &Url,
    env_lookup: impl Fn(&str) -> Option<String>,
) -> String {
    match resolve_proxy_route(raw_settings, url, env_lookup) {
        ProxyRoute::Direct => "direct".to_owned(),
        ProxyRoute::Unsupported => "unsupported".to_owned(),
        ProxyRoute::HttpProxy(proxy_url) => match Url::parse(&proxy_url) {
            Ok(parsed) => format!(
                "proxy:{}://{}:{}",
                parsed.scheme(),
                parsed.host_str().unwrap_or(""),
                parsed.port_or_known_default().unwrap_or(0)
            ),
            Err(_) => "proxy:custom".to_owned(),
        },
    }
}

pub fn fetch_preview_with_transport(
    initial_url: &Url,
    raw_settings: &Value,
    timeout: Duration,
    transport: &dyn HttpTransport,
    env_lookup: &dyn Fn(&str) -> Option<String>,
    public_suffix_ok: &dyn Fn(&str) -> bool,
) -> Result<PreviewReply, FetchError> {
    let deadline = Instant::now() + timeout;
    let mut current = initial_url.clone();

    for hop in 0..=WEB_PREVIEW_MAX_REDIRECTS {
        let proxy = resolve_proxy_route(raw_settings, &current, env_lookup);
        if proxy == ProxyRoute::Unsupported {
            return Err(FetchError::UnsupportedProxy);
        }

        let response = match transport.get_html(&current, &proxy, deadline, public_suffix_ok) {
            Ok(resp) => resp,
            Err(FetchError::UnsupportedProxy) => return Err(FetchError::UnsupportedProxy),
            Err(_) => return Ok(PreviewReply::Unavailable),
        };

        if is_redirect_status(response.status) && hop < WEB_PREVIEW_MAX_REDIRECTS {
            let Some(location) = response.headers.get("location") else {
                return Ok(PreviewReply::Unavailable);
            };
            let Some(next_url) = parse_redirect_preview_url(&current, location, public_suffix_ok)
            else {
                return Ok(PreviewReply::Unavailable);
            };
            current = next_url;
            continue;
        }

        if !(200..300).contains(&response.status) {
            return Ok(PreviewReply::Unavailable);
        }
        let Some(content_type) = response.headers.get("content-type") else {
            return Ok(PreviewReply::Unavailable);
        };
        if !is_html_content_type(content_type) {
            return Ok(PreviewReply::Unavailable);
        }

        let Some(raw_bytes) = decompress_body(
            &response.body,
            response.headers.get("content-encoding").map(String::as_str),
            response.truncated,
        ) else {
            return Ok(PreviewReply::Unavailable);
        };

        let html = decode_html_buffer(&raw_bytes, Some(content_type));
        let Some(meta) = parse_web_meta(&html) else {
            return Ok(PreviewReply::Unavailable);
        };

        let host = display_host(&current);
        return Ok(project_meta_to_preview(&meta, &host));
    }

    Ok(PreviewReply::Unavailable)
}
