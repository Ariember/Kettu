use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::RwLock;
use std::time::Duration;

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use url::Url;

use crate::control::Lease;

pub const ANTHROPIC_VERSION_HEADER_VALUE: &str = "2023-06-01";

/// Matches Go's `url.PathEscape`: keeps RFC 3986 unreserved (`A-Z a-z 0-9 - . _ ~`) and
/// path sub-delimiters (`! $ & ' ( ) * + , ; = : @`), percent-encoding everything else including
/// `?`, `#`, `%`, spaces, and `/`.
const PATH_ESCAPE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

pub struct TransportPool {
    direct: reqwest::Client,
    by_proxy_url: RwLock<HashMap<String, reqwest::Client>>,
}

impl Default for TransportPool {
    fn default() -> Self {
        Self::new()
    }
}

impl TransportPool {
    pub fn new() -> Self {
        let direct = build_client(None).expect("direct reqwest client must build");
        Self {
            direct,
            by_proxy_url: RwLock::new(HashMap::new()),
        }
    }

    pub fn client(&self, proxy_raw: &str) -> Result<reqwest::Client, String> {
        let trimmed = proxy_raw.trim();
        if trimmed.is_empty() {
            return Ok(self.direct.clone());
        }
        {
            let guard = self.by_proxy_url.read().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.get(trimmed) {
                return Ok(existing.clone());
            }
        }

        let parsed = Url::parse(trimmed).map_err(|_| "invalid proxy URL".to_owned())?;
        if parsed.host_str().is_none_or(str::is_empty) {
            return Err("invalid proxy URL".to_owned());
        }
        let scheme = parsed.scheme().to_ascii_lowercase();
        match scheme.as_str() {
            "http" | "https" | "socks5" | "socks5h" => {}
            _ => return Err(format!("unsupported proxy scheme {:?}", parsed.scheme())),
        }

        let mut guard = self.by_proxy_url.write().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.get(trimmed) {
            return Ok(existing.clone());
        }
        let client = build_client(Some(parsed))?;
        guard.insert(trimmed.to_owned(), client.clone());
        Ok(client)
    }
}

fn build_client(proxy_url: Option<Url>) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .tcp_keepalive(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(64)
        // The server follows same-origin redirects after checking every location.
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();

    if let Some(proxy_target) = proxy_url {
        let proxy = reqwest::Proxy::custom(move |url| {
            if url.host_str().is_some_and(is_loopback_hostname) {
                None
            } else {
                Some(proxy_target.clone())
            }
        });
        builder = builder.proxy(proxy);
    }

    builder
        .build()
        .map_err(|err| format!("failed to build HTTP client: {}", err.without_url()))
}

pub fn is_loopback_hostname(hostname: &str) -> bool {
    let host = hostname
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub fn split_upstream_url(raw_url: &str) -> (&str, &str, &str) {
    let mut rest = raw_url.trim();
    let fragment = if let Some(hash) = rest.find('#') {
        let f = &rest[hash..];
        rest = &rest[..hash];
        f
    } else {
        ""
    };
    let query = if let Some(q) = rest.find('?') {
        let qr = &rest[q + 1..];
        rest = &rest[..q];
        qr
    } else {
        ""
    };
    (rest.trim_end_matches('/'), query, fragment)
}

pub fn join_upstream_url(base: &str, query: &str, extra_query: &str, fragment: &str) -> String {
    let mut out =
        String::with_capacity(base.len() + query.len() + extra_query.len() + fragment.len() + 2);
    out.push_str(base);
    match (!query.is_empty(), !extra_query.is_empty()) {
        (true, true) => {
            out.push('?');
            out.push_str(query);
            out.push('&');
            out.push_str(extra_query);
        }
        (true, false) => {
            out.push('?');
            out.push_str(query);
        }
        (false, true) => {
            out.push('?');
            out.push_str(extra_query);
        }
        (false, false) => {}
    }
    out.push_str(fragment);
    out
}

pub fn has_query_key(raw_query: &str, key: &str) -> bool {
    if raw_query.is_empty() {
        return false;
    }
    url::form_urlencoded::parse(raw_query.as_bytes()).any(|(k, _)| k == key)
}

pub fn upstream_inference_url(
    base_url: &str,
    upstream_protocol: &str,
    model: &str,
    stream: bool,
) -> Result<String, String> {
    let (base, query, fragment) = split_upstream_url(base_url);
    if base.is_empty() {
        return Err("missing upstream URL".to_owned());
    }
    match upstream_protocol {
        "gemini" => {
            if model.trim().is_empty() {
                return Err("missing model for Gemini upstream".to_owned());
            }
            if stream {
                let extra = if has_query_key(query, "alt") {
                    ""
                } else {
                    "alt=sse"
                };
                Ok(join_upstream_url(
                    &gemini_model_url(base, model, "streamGenerateContent"),
                    query,
                    extra,
                    fragment,
                ))
            } else {
                Ok(join_upstream_url(
                    &gemini_model_url(base, model, "generateContent"),
                    query,
                    "",
                    fragment,
                ))
            }
        }
        "claude" => {
            if base.ends_with("/v1/messages") || base.ends_with("/messages") {
                Ok(join_upstream_url(base, query, "", fragment))
            } else if base.ends_with("/v1") {
                Ok(join_upstream_url(
                    &format!("{base}/messages"),
                    query,
                    "",
                    fragment,
                ))
            } else {
                Ok(join_upstream_url(
                    &format!("{base}/v1/messages"),
                    query,
                    "",
                    fragment,
                ))
            }
        }
        "openai" => {
            if base.ends_with("/chat/completions") {
                Ok(join_upstream_url(base, query, "", fragment))
            } else {
                Ok(join_upstream_url(
                    &format!("{base}/chat/completions"),
                    query,
                    "",
                    fragment,
                ))
            }
        }
        "openai-response" => {
            if base.ends_with("/responses") {
                Ok(join_upstream_url(base, query, "", fragment))
            } else {
                Ok(join_upstream_url(
                    &format!("{base}/responses"),
                    query,
                    "",
                    fragment,
                ))
            }
        }
        _ => Err(format!(
            "unsupported upstream protocol {upstream_protocol:?}"
        )),
    }
}

pub fn upstream_count_tokens_url(
    base_url: &str,
    upstream_protocol: &str,
    model: &str,
) -> Option<String> {
    let (base, query, fragment) = split_upstream_url(base_url);
    if base.is_empty() {
        return None;
    }
    match upstream_protocol {
        "gemini" => {
            if model.trim().is_empty() {
                return None;
            }
            Some(join_upstream_url(
                &gemini_model_url(base, model, "countTokens"),
                query,
                "",
                fragment,
            ))
        }
        "claude" => {
            if base.ends_with("/count_tokens") {
                Some(join_upstream_url(base, query, "", fragment))
            } else if base.ends_with("/v1/messages") || base.ends_with("/messages") {
                Some(join_upstream_url(
                    &format!("{base}/count_tokens"),
                    query,
                    "",
                    fragment,
                ))
            } else if base.ends_with("/v1") {
                Some(join_upstream_url(
                    &format!("{base}/messages/count_tokens"),
                    query,
                    "",
                    fragment,
                ))
            } else {
                Some(join_upstream_url(
                    &format!("{base}/v1/messages/count_tokens"),
                    query,
                    "",
                    fragment,
                ))
            }
        }
        "openai-response" => {
            if base.ends_with("/responses/input_tokens") {
                Some(join_upstream_url(base, query, "", fragment))
            } else if base.ends_with("/responses") {
                Some(join_upstream_url(
                    &format!("{base}/input_tokens"),
                    query,
                    "",
                    fragment,
                ))
            } else {
                Some(join_upstream_url(
                    &format!("{base}/responses/input_tokens"),
                    query,
                    "",
                    fragment,
                ))
            }
        }
        _ => None,
    }
}

pub fn upstream_models_url(base_url: &str, upstream_protocol: &str) -> String {
    let (base, query, fragment) = split_upstream_url(base_url);
    if base.ends_with("/models") {
        return join_upstream_url(base, query, "", fragment);
    }
    if upstream_protocol == "gemini" {
        return join_upstream_url(
            &format!("{}/models", gemini_versioned_base(base)),
            query,
            "",
            fragment,
        );
    }
    if upstream_protocol == "claude" {
        if base.ends_with("/v1") {
            return join_upstream_url(&format!("{base}/models"), query, "", fragment);
        }
        return join_upstream_url(&format!("{base}/v1/models"), query, "", fragment);
    }
    if has_version_segment(base) {
        return join_upstream_url(&format!("{base}/models"), query, "", fragment);
    }
    join_upstream_url(&format!("{base}/v1/models"), query, "", fragment)
}

/// Appends `v1beta` to a Gemini base URL without a version segment, as Google's SDKs do.
pub fn gemini_versioned_base(base: &str) -> String {
    if let Some(idx) = base.rfind('/')
        && is_gemini_api_version(&base[idx + 1..])
    {
        return base.to_owned();
    }
    format!("{base}/v1beta")
}

/// Matches `v1`, `v1beta`, `v1alpha`, `v2beta3` and similar segments.
pub fn is_gemini_api_version(seg: &str) -> bool {
    let bytes = seg.as_bytes();
    if bytes.len() < 2 || (bytes[0] != b'v' && bytes[0] != b'V') {
        return false;
    }
    let mut i = 1;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 1 {
        return false;
    }
    let mut rest = &seg[i..];
    for stage in ["alpha", "beta"] {
        if let Some(after) = rest.strip_prefix(stage) {
            rest = after;
            break;
        }
    }
    rest.bytes().all(|b| b.is_ascii_digit())
}

pub fn gemini_model_url(base: &str, model: &str, action: &str) -> String {
    let trimmed = model.trim();
    let model = trimmed.strip_prefix("models/").unwrap_or(trimmed);
    let escaped: Vec<String> = model
        .split('/')
        .map(|part| utf8_percent_encode(part, PATH_ESCAPE_SET).to_string())
        .collect();
    format!(
        "{}/models/{}:{}",
        gemini_versioned_base(base),
        escaped.join("/"),
        action
    )
}

pub fn has_version_segment(raw: &str) -> bool {
    let Some(idx) = raw.rfind('/') else {
        return false;
    };
    if idx + 1 >= raw.len() {
        return false;
    }
    let bytes = &raw.as_bytes()[idx + 1..];
    if bytes.len() < 2 || (bytes[0] != b'v' && bytes[0] != b'V') {
        return false;
    }
    bytes[1..].iter().all(u8::is_ascii_digit)
}

pub fn is_hop_by_hop_header(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
    )
}

/// Applies custom headers and the exact configured authKind (`bearer` / `x-api-key` / `none`),
/// including for loopback upstreams. Gemini upstreams always take the key in `x-goog-api-key`.
pub fn apply_upstream_auth_and_headers(headers: &mut HeaderMap, lease: &Lease) {
    for (k, v) in &lease.headers {
        if is_hop_by_hop_header(k) {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.trim().as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }
    if lease.upstream_protocol == "claude" && !headers.contains_key("anthropic-version") {
        headers.insert(
            HeaderName::from_static("anthropic-version"),
            HeaderValue::from_static(ANTHROPIC_VERSION_HEADER_VALUE),
        );
    }
    if lease.api_key.is_empty() {
        return;
    }
    if lease.upstream_protocol == "gemini" {
        if let Ok(val) = HeaderValue::from_str(&lease.api_key) {
            headers.insert(HeaderName::from_static("x-goog-api-key"), val);
        }
        return;
    }
    match lease.auth_kind.as_str() {
        "bearer" => {
            if let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", lease.api_key)) {
                headers.insert(reqwest::header::AUTHORIZATION, val);
            }
        }
        "x-api-key" => {
            if let Ok(val) = HeaderValue::from_str(&lease.api_key) {
                headers.insert(HeaderName::from_static("x-api-key"), val);
            }
        }
        "none" => {
            // Explicitly no auth header added.
        }
        _ => {}
    }
}
