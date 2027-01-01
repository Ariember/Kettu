//! Native plain-text web link preview service for the desktop broker.
//!
//! Ports the security, privacy, SSRF, deadline, bounded parsing, and caching
//! behavior of `native/desktop/preview/live-linkpreview.ts` and
//! `src/agent-host/web-preview.ts` into pure Rust without exposing media,
//! favicons, raw HTML, credentials, or internal network targets.

pub mod fetch;
pub mod meta;
pub mod session;
pub mod url_guard;

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub use reqwest::Url;
use serde_json::Value;

pub use fetch::{
    FetchError, HttpTransport, LiveHttpTransport, ProxyRoute, RawHttpResponse,
    WEB_PREVIEW_MAX_REDIRECTS, WEB_PREVIEW_TIMEOUT_MS,
};
pub use meta::{
    MAX_DESC_CHARS, MAX_HOST_CHARS, MAX_KIND_CHARS, MAX_SITE_CHARS, MAX_TITLE_CHARS,
    PlainTextLinkPreview, PreviewReply, WEB_PREVIEW_MAX_DECOMPRESSED_BYTES,
    WEB_PREVIEW_MAX_HTML_BYTES, WebPageMeta, decode_html_buffer, decode_html_entities,
    decompress_body, is_html_content_type, parse_web_meta, project_card_value_to_preview,
    project_meta_to_preview, sanitize_plain_text, short_type_label,
};
pub use session::check_session_painted_url;
pub use url_guard::{
    ClassifiedHost, HostAddressKind, MAX_URL_CHARS, classify_host, default_public_suffix_ok,
    display_host, extract_complete_urls_from_text, is_public_hostname, is_public_ip_addr,
    is_public_ip_address, is_public_safe_host, is_sensitive_path, parse_redirect_preview_url,
    parse_safe_preview_url, text_contains_complete_url,
};

pub const WEB_PREVIEW_CACHE_MAX: usize = 200;
pub const WEB_PREVIEW_OK_TTL_MS: i64 = 30 * 60_000;
pub const WEB_PREVIEW_FAIL_TTL_MS: i64 = 5 * 60_000;
pub const WEB_PREVIEW_MAX_CONCURRENT: usize = 4;

type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

struct CacheEntry {
    reply: PreviewReply,
    expires_at: i64,
    last_used: u64,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<String, CacheEntry>,
    seq: u64,
}

impl CacheState {
    fn get(&mut self, key: &str, now_ms: i64) -> Option<PreviewReply> {
        let expired = self
            .entries
            .get(key)
            .is_some_and(|entry| now_ms >= entry.expires_at);
        if expired {
            self.entries.remove(key);
            return None;
        }
        let entry = self.entries.get_mut(key)?;
        self.seq = self.seq.saturating_add(1);
        entry.last_used = self.seq;
        Some(entry.reply.clone())
    }

    fn insert(&mut self, key: String, reply: PreviewReply, now_ms: i64) {
        let ttl = if reply.is_ok() {
            WEB_PREVIEW_OK_TTL_MS
        } else {
            WEB_PREVIEW_FAIL_TTL_MS
        };
        self.seq = self.seq.saturating_add(1);
        let entry = CacheEntry {
            reply,
            expires_at: now_ms.saturating_add(ttl),
            last_used: self.seq,
        };
        self.entries.insert(key, entry);
        if self.entries.len() > WEB_PREVIEW_CACHE_MAX {
            self.entries.retain(|_, v| now_ms < v.expires_at);
        }
        while self.entries.len() > WEB_PREVIEW_CACHE_MAX {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone());
            let Some(oldest_key) = oldest else {
                break;
            };
            self.entries.remove(&oldest_key);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

struct ConcurrencyLimiter {
    max: usize,
    active: Mutex<usize>,
    ready: Condvar,
}

struct ConcurrencyPermit<'a> {
    limiter: &'a ConcurrencyLimiter,
}

impl ConcurrencyLimiter {
    fn new(max: usize) -> Self {
        Self {
            max: max.max(1),
            active: Mutex::new(0),
            ready: Condvar::new(),
        }
    }

    fn acquire(&self) -> ConcurrencyPermit<'_> {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        while *active >= self.max {
            active = self.ready.wait(active).unwrap_or_else(|e| e.into_inner());
        }
        *active += 1;
        ConcurrencyPermit { limiter: self }
    }
}

impl Drop for ConcurrencyPermit<'_> {
    fn drop(&mut self) {
        let mut active = self
            .limiter
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
        self.limiter.ready.notify_one();
    }
}

/// Stateful, bounded, cached plain-text link preview fetcher.
pub struct Service {
    cache: Mutex<CacheState>,
    limiter: ConcurrencyLimiter,
    transport: Arc<dyn HttpTransport>,
    env_lookup: EnvLookup,
    timeout: Duration,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            cache: Mutex::new(CacheState::default()),
            limiter: ConcurrencyLimiter::new(WEB_PREVIEW_MAX_CONCURRENT),
            transport: Arc::new(LiveHttpTransport),
            env_lookup: Arc::new(|key| std::env::var(key).ok()),
            timeout: Duration::from_millis(WEB_PREVIEW_TIMEOUT_MS),
        }
    }
}

impl Service {
    pub fn with_transport(transport: Arc<dyn HttpTransport>, timeout: Duration) -> Self {
        Self {
            cache: Mutex::new(CacheState::default()),
            limiter: ConcurrencyLimiter::new(WEB_PREVIEW_MAX_CONCURRENT),
            transport,
            env_lookup: Arc::new(|_| None),
            timeout,
        }
    }

    pub fn with_transport_and_env(
        transport: Arc<dyn HttpTransport>,
        env_lookup: EnvLookup,
        timeout: Duration,
    ) -> Self {
        Self {
            cache: Mutex::new(CacheState::default()),
            limiter: ConcurrencyLimiter::new(WEB_PREVIEW_MAX_CONCURRENT),
            transport,
            env_lookup,
            timeout,
        }
    }

    /// Fetches (or serves from bounded LRU cache) a plain-text metadata preview
    /// for one already-canonicalized public HTTP(S) URL.
    ///
    /// Returns `Err(FetchError::UnsupportedProxy)` when a sealed/SOCKS proxy is
    /// configured so the caller never bypasses the user's proxy.
    pub fn preview(
        &self,
        canonical_url: &str,
        raw_settings: &Value,
        now_ms: i64,
        public_suffix_ok: impl Fn(&str) -> bool,
    ) -> Result<PreviewReply, FetchError> {
        let Some(verified) = parse_safe_preview_url(canonical_url, &public_suffix_ok) else {
            return Ok(PreviewReply::Unavailable);
        };
        let Ok(url) = Url::parse(&verified) else {
            return Ok(PreviewReply::Unavailable);
        };

        let route = fetch::resolve_proxy_route(raw_settings, &url, |k| (self.env_lookup)(k));
        if route == ProxyRoute::Unsupported {
            return Err(FetchError::UnsupportedProxy);
        }

        let proxy_key =
            fetch::proxy_cache_fingerprint(raw_settings, &url, |k| (self.env_lookup)(k));
        let cache_key = format!("{proxy_key}\n{verified}");

        {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = cache.get(&cache_key, now_ms) {
                return Ok(hit);
            }
        }

        let _permit = self.limiter.acquire();
        let env_ref: &dyn Fn(&str) -> Option<String> = self.env_lookup.as_ref();
        let reply = fetch::fetch_preview_with_transport(
            &url,
            raw_settings,
            self.timeout,
            self.transport.as_ref(),
            env_ref,
            &public_suffix_ok,
        )?;

        {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.insert(cache_key, reply.clone(), now_ms);
        }

        Ok(reply)
    }

    #[cfg(test)]
    fn cache_len(&self) -> usize {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use rusqlite::Connection;
    use serde_json::json;
    use std::collections::HashMap;
    use std::fs;
    use std::io::Write;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    type MockHandler = Box<
        dyn Fn(&Url, &ProxyRoute, Instant) -> Result<RawHttpResponse, FetchError> + Send + Sync,
    >;

    struct MockTransport {
        calls: AtomicUsize,
        handler: MockHandler,
    }

    impl MockTransport {
        fn new(
            handler: impl Fn(&Url, &ProxyRoute, Instant) -> Result<RawHttpResponse, FetchError>
            + Send
            + Sync
            + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                handler: Box::new(handler),
            })
        }

        fn count(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl HttpTransport for MockTransport {
        fn get_html(
            &self,
            url: &Url,
            proxy: &ProxyRoute,
            deadline: Instant,
            _public_suffix_ok: &dyn Fn(&str) -> bool,
        ) -> Result<RawHttpResponse, FetchError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.handler)(url, proxy, deadline)
        }
    }

    fn html_response(body: &[u8], content_type: &str, encoding: Option<&str>) -> RawHttpResponse {
        let mut headers = HashMap::new();
        headers.insert("content-type".to_owned(), content_type.to_owned());
        if let Some(enc) = encoding {
            headers.insert("content-encoding".to_owned(), enc.to_owned());
        }
        RawHttpResponse {
            status: 200,
            headers,
            body: body.to_vec(),
            truncated: false,
        }
    }

    fn redirect_response(status: u16, location: &str) -> RawHttpResponse {
        let mut headers = HashMap::new();
        headers.insert("location".to_owned(), location.to_owned());
        RawHttpResponse {
            status,
            headers,
            body: Vec::new(),
            truncated: false,
        }
    }

    #[test]
    fn url_validation_matches_live_linkpreview_rules() {
        assert_eq!(
            parse_safe_preview_url("https://docs.rust-lang.org/book/", default_public_suffix_ok)
                .as_deref(),
            Some("https://docs.rust-lang.org/book/")
        );
        assert_eq!(
            parse_safe_preview_url(
                "https://DOCS.RUST-LANG.ORG:443/book",
                default_public_suffix_ok
            )
            .as_deref(),
            Some("https://docs.rust-lang.org/book")
        );
        assert_eq!(
            parse_safe_preview_url("http://example.org:80/guide", default_public_suffix_ok)
                .as_deref(),
            Some("http://example.org/guide")
        );
        assert_eq!(
            parse_safe_preview_url("https://example.org", default_public_suffix_ok).as_deref(),
            Some("https://example.org/")
        );

        let oversized = format!("https://example.org/{}", "a".repeat(2100));
        for bad in [
            "",
            "not-a-url",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "ftp://example.org/file",
            "https://user:pass@example.org/docs",
            "https://user@example.org/docs",
            "https://example.org/docs?token=secret",
            "https://example.org/docs?",
            "https://example.org/docs#section",
            "https://example.org/docs#",
            "https://example.org:8443/docs",
            "http://example.org:443/docs",
            "https://example.org:80/docs",
            "http://127.0.0.1/admin",
            "https://10.0.0.1/internal",
            "https://172.16.0.1/internal",
            "https://192.168.1.1/admin",
            "https://169.254.169.254/latest/meta-data/",
            "https://100.64.0.1/cgnat",
            "https://[::1]/local",
            "https://[fd00::1]/ula",
            "https://[fe80::1]/link-local",
            "https://[::ffff:127.0.0.1]/mapped",
            "http://localhost/app",
            "https://sub.localhost/app",
            "https://printer.local/status",
            "https://wiki.internal/secret",
            "https://router.lan/config",
            "https://hidden.onion/page",
            "https://app.test/dev",
            "https://site.invalid/x",
            "https://mybox.home.arpa/x",
            "https://singlelabel/path",
            "https://example.org./path",
            "https://example.org/oauth/authorize",
            "https://example.org/reset-password/abc",
            "https://example.org/webhooks/123",
            "https://example.org/docs/sk-secret-123",
            "https://example.org/docs\n",
            "https://example.org/docs\u{202E}txt",
            " https://example.org/docs",
            "https://example.org/docs/<redacted>",
            "\u{4e2d}\u{6587}\u{4e2d}\u{6587}\u{4e2d}\u{6587}",
            oversized.as_str(),
        ] {
            assert_eq!(
                parse_safe_preview_url(bad, default_public_suffix_ok),
                None,
                "must reject URL: {bad}"
            );
        }
    }

    #[test]
    fn ssrf_ip_classification_and_dns_filter_block_private_and_embedded_targets() {
        for blocked in [
            "0.0.0.0",
            "127.0.0.1",
            "127.1",
            "0177.0.0.1",
            "0x7f000001",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.10.12",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.254",
            "192.0.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "::8.8.8.8",
            "64:ff9b::8.8.8.8",
            "64:ff9b:1::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fe80::1%eth0",
            "ff02::1",
            "100::1",
        ] {
            assert!(
                !is_public_ip_address(blocked),
                "must classify as non-public: {blocked}"
            );
        }

        for allowed in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "198.18.0.1",
            "::ffff:93.184.216.34",
            "2606:2800:220:1:248:1893:25c8:1946",
        ] {
            assert!(
                is_public_ip_address(allowed),
                "must classify as public: {allowed}"
            );
        }

        // Mixed DNS results filter out private IPs and keep only public ones.
        let filtered = fetch::filter_public_addrs([
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 443),
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 443),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)), 443),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), 443),
        ])
        .unwrap();
        assert_eq!(
            filtered,
            vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
                443
            )]
        );

        // Private-only DNS results fail closed with Blocked.
        assert_eq!(
            fetch::filter_public_addrs([
                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)), 443),
                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 2)), 443),
            ]),
            Err(FetchError::Blocked)
        );
    }

    #[test]
    fn extracts_only_complete_urls_and_never_matches_substrings() {
        let text = [
            r#"See [Rust Book](https://docs.rust-lang.org/book/ch01.html "Title")."#,
            "Also check https://example.org/docs/subpage and https://example.org/secret?token=abc.",
            "With fragment https://example.org/guide#part1.",
            "Paren (https://example.org/wiki/Rust_(lang)).",
            "Ref link:",
            "[ref]: <https://example.org/ref-page>",
            "Autolink <https://example.org/auto-link> and prefixfoohttps://example.org/attached.",
            "\u{4e2d}\u{6587}\u{53e5}\u{53f7}\u{6d4b}\u{8bd5} https://example.org/cn-guide\u{3002}",
        ]
        .join("\n");

        let extracted = extract_complete_urls_from_text(&text, default_public_suffix_ok);
        assert!(extracted.contains("https://docs.rust-lang.org/book/ch01.html"));
        assert!(extracted.contains("https://example.org/docs/subpage"));
        assert!(extracted.contains("https://example.org/wiki/Rust_(lang)"));
        assert!(extracted.contains("https://example.org/ref-page"));
        assert!(extracted.contains("https://example.org/auto-link"));
        assert!(extracted.contains("https://example.org/cn-guide"));

        assert!(!extracted.contains("https://example.org/docs"));
        assert!(!extracted.contains("https://example.org/secret"));
        assert!(!extracted.contains("https://example.org/guide"));
        assert!(!extracted.contains("https://example.org/attached"));
    }

    #[test]
    fn parses_bounded_html_meta_entities_charset_compression_and_projects_plain_text() {
        let raw_html = r#"<!doctype html>
<html>
<head>
  <script><title>Fake Script Title</title><meta property="og:title" content="Evil"></script>
  <style>.x { content: "</head>"; }</style>
  <meta property="og:title" content="&lt;b&gt;The Rust Book&lt;/b&gt; &amp; Guide &#x2014; 2026">
  <meta property="og:description" content="Learn &quot;Rust&quot; safely.">
  <meta property="og:site_name" content="Rust Docs">
  <meta property="og:type" content="article:tech">
  <meta property="og:image" content="https://example.org/banner.png">
</head>
<body><p>Body ignored</p></body>
</html>"#;

        let meta = parse_web_meta(raw_html).expect("valid meta");
        assert_eq!(meta.title, "<b>The Rust Book</b> & Guide \u{2014} 2026");
        let reply = project_meta_to_preview(&meta, "docs.rust-lang.org");
        assert_eq!(
            reply.to_wire_json(),
            json!({
                "status": "ok",
                "preview": {
                    "title": "The Rust Book & Guide \u{2014} 2026",
                    "description": "Learn \"Rust\" safely.",
                    "siteName": "Rust Docs",
                    "host": "docs.rust-lang.org",
                    "kind": "Article",
                }
            })
        );

        // Bot challenge / error interstitial titles return None.
        for bad_title in [
            "Just a moment...",
            "Attention Required!",
            "403 Forbidden",
            "Verify you are human",
        ] {
            let page = format!("<html><head><title>{bad_title}</title></head></html>");
            assert_eq!(parse_web_meta(&page), None, "must reject {bad_title}");
        }

        // Gzip, zlib deflate, and raw deflate decompression work and cap output.
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(raw_html.as_bytes()).unwrap();
        let gz_bytes = gz.finish().unwrap();
        let decoded_gz = decompress_body(&gz_bytes, Some("gzip"), false).unwrap();
        assert_eq!(decoded_gz, raw_html.as_bytes());

        // Truncated gzip prefix recovers head safely.
        let truncated_gz = &gz_bytes[..gz_bytes.len() - 12];
        let recovered = decompress_body(truncated_gz, Some("gzip"), true).unwrap();
        assert!(!recovered.is_empty());

        let mut zl = ZlibEncoder::new(Vec::new(), Compression::default());
        zl.write_all(raw_html.as_bytes()).unwrap();
        let zl_bytes = zl.finish().unwrap();
        assert_eq!(
            decompress_body(&zl_bytes, Some("deflate"), false).unwrap(),
            raw_html.as_bytes()
        );

        let mut raw_def = DeflateEncoder::new(Vec::new(), Compression::default());
        raw_def.write_all(raw_html.as_bytes()).unwrap();
        let raw_def_bytes = raw_def.finish().unwrap();
        assert_eq!(
            decompress_body(&raw_def_bytes, Some("deflate"), false).unwrap(),
            raw_html.as_bytes()
        );

        // Decompression bomb is strictly capped at WEB_PREVIEW_MAX_DECOMPRESSED_BYTES.
        let bomb_plain = vec![b'A'; WEB_PREVIEW_MAX_DECOMPRESSED_BYTES * 2];
        let mut bomb_gz = GzEncoder::new(Vec::new(), Compression::fast());
        bomb_gz.write_all(&bomb_plain).unwrap();
        let bomb_bytes = bomb_gz.finish().unwrap();
        let bounded = decompress_body(&bomb_bytes, Some("gzip"), false).unwrap();
        assert_eq!(bounded.len(), WEB_PREVIEW_MAX_DECOMPRESSED_BYTES);

        // GB18030 charset decoding via header or <meta charset>.
        let gbk_html = "<html><head><meta charset=\"gbk\"><title>\u{4e2d}\u{6587}\u{6807}\u{9898}</title></head></html>";
        let (encoded_gbk, _, _) = encoding_rs::GB18030.encode(gbk_html);
        let decoded_text = decode_html_buffer(&encoded_gbk, Some("text/html"));
        let gbk_meta = parse_web_meta(&decoded_text).unwrap();
        assert_eq!(gbk_meta.title, "\u{4e2d}\u{6587}\u{6807}\u{9898}");

        // Plain-text card projection matches live-linkpreview.test.mjs.
        let card_reply = project_card_value_to_preview(
            &json!({
                "ok": true,
                "card": {
                    "template": "media-banner",
                    "label": "docs.rust-lang.org",
                    "end": "Article",
                    "title": "<b>The Rust Programming Language</b>\u{0007}",
                    "body": "<script>alert(1)</script> Learn Rust step by step.",
                    "media": { "src": "data:image/png;base64,AAAA" },
                    "footer": { "text": "Rust Docs", "image": "data:image/png;base64,BBBB" },
                }
            }),
            "docs.rust-lang.org",
        );
        assert_eq!(
            card_reply.to_wire_json(),
            json!({
                "status": "ok",
                "preview": {
                    "title": "The Rust Programming Language",
                    "description": "alert(1) Learn Rust step by step.",
                    "siteName": "Rust Docs",
                    "host": "docs.rust-lang.org",
                    "kind": "Article",
                }
            })
        );
    }

    #[test]
    fn redirects_enforce_hop_cap_and_ssrf_boundaries_and_cache_respects_ttls_and_lru() {
        // 1. Safe redirect updates display host; unsafe redirect is blocked with zero follow-up fetch.
        let transport = MockTransport::new(|url, _proxy, _deadline| {
            match url.as_str() {
            "https://example.org/start" => Ok(redirect_response(302, "https://www.docs.example.org/final")),
            "https://www.docs.example.org/final" => Ok(html_response(
                b"<html><head><title>Final Guide</title><meta name=\"description\" content=\"Summary\"></head></html>",
                "text/html; charset=utf-8",
                None,
            )),
            "https://example.org/evil-redirect" => {
                Ok(redirect_response(302, "http://127.0.0.1/admin"))
            }
            "https://example.org/loop" => Ok(redirect_response(302, "https://example.org/loop")),
            "https://example.org/timeout" => Err(FetchError::Timeout),
            other => panic!("unexpected outbound fetch to {other}"),
        }
        });

        let svc = Service::with_transport(transport.clone(), Duration::from_secs(5));
        let empty = json!({});

        let ok = svc
            .preview(
                "https://example.org/start",
                &empty,
                1_000,
                default_public_suffix_ok,
            )
            .unwrap();
        assert_eq!(
            ok.to_wire_json(),
            json!({
                "status": "ok",
                "preview": {
                    "title": "Final Guide",
                    "description": "Summary",
                    "siteName": "docs.example.org",
                    "host": "docs.example.org",
                }
            })
        );
        assert_eq!(transport.count(), 2);

        // Cache hit within 30 min issues zero transport calls.
        let cached = svc
            .preview(
                "https://example.org/start",
                &empty,
                1_000 + WEB_PREVIEW_OK_TTL_MS - 1,
                default_public_suffix_ok,
            )
            .unwrap();
        assert_eq!(cached, ok);
        assert_eq!(transport.count(), 2);

        // Cache expiry after 30 min re-fetches.
        let refreshed = svc
            .preview(
                "https://example.org/start",
                &empty,
                1_000 + WEB_PREVIEW_OK_TTL_MS,
                default_public_suffix_ok,
            )
            .unwrap();
        assert_eq!(refreshed, ok);
        assert_eq!(transport.count(), 4);

        // Redirect to loopback is refused without contacting 127.0.0.1.
        let evil = svc
            .preview(
                "https://example.org/evil-redirect",
                &empty,
                2_000,
                default_public_suffix_ok,
            )
            .unwrap();
        assert_eq!(evil, PreviewReply::Unavailable);
        assert_eq!(transport.count(), 5);

        // Failure result is cached for 5 min (zero extra fetch within TTL).
        let evil_cached = svc
            .preview(
                "https://example.org/evil-redirect",
                &empty,
                2_000 + WEB_PREVIEW_FAIL_TTL_MS - 1,
                default_public_suffix_ok,
            )
            .unwrap();
        assert_eq!(evil_cached, PreviewReply::Unavailable);
        assert_eq!(transport.count(), 5);

        // Redirect loop stops at WEB_PREVIEW_MAX_REDIRECTS + 1 requests.
        let before = transport.count();
        let looped = svc
            .preview(
                "https://example.org/loop",
                &empty,
                3_000,
                default_public_suffix_ok,
            )
            .unwrap();
        assert_eq!(looped, PreviewReply::Unavailable);
        assert_eq!(transport.count() - before, WEB_PREVIEW_MAX_REDIRECTS + 1);

        // Timeout returns clean Unavailable.
        let timed = svc
            .preview(
                "https://example.org/timeout",
                &empty,
                4_000,
                default_public_suffix_ok,
            )
            .unwrap();
        assert_eq!(timed, PreviewReply::Unavailable);

        // LRU cache never grows past WEB_PREVIEW_CACHE_MAX.
        let bulk_transport = MockTransport::new(|url, _, _| {
            let body = format!(
                "<html><head><title>Page {}</title></head></html>",
                url.path()
            );
            Ok(html_response(body.as_bytes(), "text/html", None))
        });
        let bulk_svc = Service::with_transport(bulk_transport, Duration::from_secs(5));
        for i in 0..(WEB_PREVIEW_CACHE_MAX + 25) {
            let u = format!("https://example.org/item-{i}");
            let r = bulk_svc
                .preview(&u, &empty, 10_000 + i as i64, default_public_suffix_ok)
                .unwrap();
            assert!(r.is_ok());
        }
        assert_eq!(bulk_svc.cache_len(), WEB_PREVIEW_CACHE_MAX);
    }

    #[test]
    fn proxy_policy_honors_plain_http_proxy_no_proxy_and_refuses_sealed_or_socks() {
        let target = Url::parse("https://docs.rust-lang.org/book/").unwrap();
        assert_eq!(
            fetch::resolve_proxy_route(&json!({}), &target, |_| None),
            ProxyRoute::Direct
        );
        assert_eq!(
            fetch::resolve_proxy_route(
                &json!({ "networkProxy": { "url": "http://127.0.0.1:7890", "noProxy": "" } }),
                &target,
                |_| None
            ),
            ProxyRoute::HttpProxy("http://127.0.0.1:7890/".to_owned())
        );
        assert_eq!(
            fetch::resolve_proxy_route(
                &json!({ "networkProxy": { "url": "http://127.0.0.1:7890", "noProxy": ".rust-lang.org" } }),
                &target,
                |_| None
            ),
            ProxyRoute::Direct
        );
        assert_eq!(
            fetch::resolve_proxy_route(
                &json!({ "networkProxy": { "sealedUrl": "cipher-blob", "noProxy": "" } }),
                &target,
                |_| None
            ),
            ProxyRoute::Unsupported
        );
        assert_eq!(
            fetch::resolve_proxy_route(
                &json!({ "networkProxy": { "url": "socks5://127.0.0.1:1080", "noProxy": "" } }),
                &target,
                |_| None
            ),
            ProxyRoute::Unsupported
        );

        // Sealed proxy fails closed with UnsupportedProxy and issues zero transport calls.
        let transport = MockTransport::new(|_, _, _| panic!("must not bypass sealed proxy"));
        let svc = Service::with_transport(transport.clone(), Duration::from_secs(5));
        assert_eq!(
            svc.preview(
                "https://docs.rust-lang.org/book/",
                &json!({ "networkProxy": { "sealedUrl": "secret" } }),
                1_000,
                default_public_suffix_ok,
            ),
            Err(FetchError::UnsupportedProxy)
        );
        assert_eq!(transport.count(), 0);
    }

    #[test]
    fn painted_session_url_check_enforces_visibility_paging_and_agent_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let db_path = state.join("threads.db");

        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(include_str!("threads.sql")).unwrap();

        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES ('sess-1', 'codex', 'acp-1', '{}', 6, 100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES ('sess-fake', 'fake-agent', 'acp-f', '{}', 1, 100)",
            [],
        )
        .unwrap();

        // pos 0: ancient user message (unpaged when older cursor = 2)
        let ancient_user = json!({
            "id": "e0",
            "kind": "user",
            "content": [{ "type": "text", "text": "Old link https://example.org/ancient-loaded" }]
        })
        .to_string();
        // pos 1: tool entry (must NEVER authorize preview)
        let tool_entry = json!({
            "id": "e1",
            "kind": "tool",
            "output": "https://example.org/tool-only"
        })
        .to_string();
        // pos 2: thought entry (must NEVER authorize preview)
        let thought_entry = json!({
            "id": "e2",
            "kind": "thought",
            "markdown": "https://example.org/thought-only"
        })
        .to_string();
        // pos 3: agent reply with visible link + hidden kettu-next suggestion link (zstd compressed)
        let agent_entry = json!({
            "id": "e3",
            "kind": "agent",
            "markdown": "Read [Rust Book](https://docs.rust-lang.org/book/ch01.html) and https://example.org/docs/subpage\n<!--kettu-next: Visit https://example.org/hidden-next-->"
        })
        .to_string();
        let agent_zstd = zstd::stream::encode_all(agent_entry.as_bytes(), 1).unwrap();
        // pos 4: user approval entry (hidden; must NEVER authorize preview)
        let approval_user = json!({
            "id": "e4",
            "kind": "user",
            "approval": true,
            "content": [{ "type": "text", "text": "https://example.org/approval-only" }]
        })
        .to_string();
        // pos 5: fake-agent session entry
        let fake_agent_entry = json!({
            "id": "ef0",
            "kind": "agent",
            "markdown": "https://example.org/fake-session-link"
        })
        .to_string();

        conn.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) VALUES \
             ('sess-1', 0, 1, 'e0', 'user', ?1, NULL), \
             ('sess-1', 1, 1, 'e1', 'tool', ?2, NULL), \
             ('sess-1', 2, 1, 'e2', 'thought', ?3, NULL), \
             ('sess-1', 3, 1, 'e3', 'agent', '', ?4), \
             ('sess-1', 4, 2, 'e4', 'user', ?5, NULL), \
             ('sess-fake', 0, 1, 'ef0', 'agent', ?6, NULL)",
            rusqlite::params![
                ancient_user,
                tool_entry,
                thought_entry,
                agent_zstd,
                approval_user,
                fake_agent_entry
            ],
        )
        .unwrap();
        drop(conn);

        // Visible agent link (even zstd-compressed) succeeds when older cursor = 2.
        assert_eq!(
            check_session_painted_url(
                dir.path(),
                "sess-1",
                2,
                "https://docs.rust-lang.org/book/ch01.html",
                default_public_suffix_ok
            ),
            Ok(true)
        );

        // Substring, tool-only, thought-only, approval-only, hidden kettu-next, and unpaged ancient are rejected.
        for blocked in [
            "https://example.org/docs",
            "https://example.org/tool-only",
            "https://example.org/thought-only",
            "https://example.org/approval-only",
            "https://example.org/hidden-next",
            "https://example.org/ancient-loaded",
            "https://example.org/never-seen",
        ] {
            assert_eq!(
                check_session_painted_url(
                    dir.path(),
                    "sess-1",
                    2,
                    blocked,
                    default_public_suffix_ok
                ),
                Ok(false),
                "must reject non-painted URL: {blocked}"
            );
        }

        // Once paged down to pos 0, the ancient link is painted and succeeds.
        assert_eq!(
            check_session_painted_url(
                dir.path(),
                "sess-1",
                0,
                "https://example.org/ancient-loaded",
                default_public_suffix_ok
            ),
            Ok(true)
        );

        // Fake-agent sessions fail closed with session_not_started.
        assert_eq!(
            check_session_painted_url(
                dir.path(),
                "sess-fake",
                0,
                "https://example.org/fake-session-link",
                default_public_suffix_ok
            ),
            Err("session_not_started")
        );
    }
}
