//! Strict frontend eligibility check for explicit, user-initiated plain-text web link previews.
use url::{Host, Url};

const MAX_URL_LEN: usize = 2048;

const BLOCKED_TLDS: &[&str] = &[
    "localhost",
    "local",
    "internal",
    "lan",
    "home",
    "arpa",
    "intranet",
    "corp",
    "localdomain",
    "onion",
    "test",
    "example",
    "invalid",
    "private",
    "localnet",
    "alt",
];

const SENSITIVE_PATH_FRAGMENTS: &[&str] = &[
    "/oauth/",
    "/authorize",
    "/callback",
    "/reset-password",
    "/password-reset",
    "/magic-link",
    "/verify-email",
    "/invite/",
    "/token/",
    "/api-key",
    "/webhook/",
    "/webhooks/",
    "token=",
    "secret=",
    "api_key=",
    "apikey=",
    "auth=",
    "sk-",
    "ghp_",
    "gho_",
    "xoxb-",
    "xoxp-",
    "aiza",
];

fn has_unsafe_chars(value: &str) -> bool {
    value.chars().any(|ch| {
        ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    })
}

fn has_authority_credentials(raw: &str) -> bool {
    let Some(scheme_end) = raw.find("://") else {
        return true;
    };
    let after = &raw[scheme_end + 3..];
    let authority = match after.find(['/', '?', '#', '\\']) {
        Some(idx) => &after[..idx],
        None => after,
    };
    authority.contains('@')
}

fn is_public_safe_host(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.ends_with('.')
        || host.contains('[')
        || host.contains(']')
        || !host.contains('.')
    {
        return false;
    }
    let lower = host.to_ascii_lowercase();
    let labels: Vec<&str> = lower.split('.').collect();
    if labels.iter().any(|label| {
        label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        return false;
    }
    let Some(&tld) = labels.last() else {
        return false;
    };
    if BLOCKED_TLDS.contains(&tld) || tld.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if labels.iter().all(|label| {
        label.bytes().all(|b| b.is_ascii_digit())
            || label
                .strip_prefix("0x")
                .is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()))
    }) {
        return false;
    }
    psl::domain_str(&lower).is_some()
}

fn is_sensitive_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    SENSITIVE_PATH_FRAGMENTS
        .iter()
        .any(|frag| lower.contains(frag))
}

/// Returns the canonical URL when `address` (from `raw`) is eligible for an explicit
/// plain-text preview: public HTTP(S), default port, no credentials, no query, no fragment,
/// no IP/local/reserved host, and no sensitive path markers.
pub(crate) fn previewable_url(address: &Url, raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > MAX_URL_LEN
        || has_unsafe_chars(raw)
        || raw.contains("<redacted>")
        || raw.contains('?')
        || raw.contains('#')
        || raw.contains('\\')
        || has_authority_credentials(raw)
    {
        return None;
    }
    if !matches!(address.scheme(), "http" | "https") {
        return None;
    }
    if !address.username().is_empty() || address.password().is_some() {
        return None;
    }
    if address.port().is_some() || address.query().is_some() || address.fragment().is_some() {
        return None;
    }
    let Host::Domain(host) = address.host()? else {
        return None;
    };
    if !is_public_safe_host(host) || is_sensitive_path(address.path()) {
        return None;
    }
    Some(address.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(raw: &str) -> Option<String> {
        let url = Url::parse(raw).ok()?;
        previewable_url(&url, raw)
    }

    #[test]
    fn accepts_public_default_port_http_and_https_without_query_or_fragment() {
        assert_eq!(
            check("https://docs.rust-lang.org/book/").as_deref(),
            Some("https://docs.rust-lang.org/book/")
        );
        assert_eq!(
            check("https://DOCS.RUST-LANG.ORG:443/book").as_deref(),
            Some("https://docs.rust-lang.org/book")
        );
        assert_eq!(
            check("http://example.org:80/guide").as_deref(),
            Some("http://example.org/guide")
        );
        assert_eq!(
            check("https://example.org").as_deref(),
            Some("https://example.org/")
        );
    }

    #[test]
    fn rejects_credentials_query_fragment_ports_ips_local_and_sensitive_urls() {
        for bad in [
            "https://user:pass@example.org/docs",
            "https://user@example.org/docs",
            "https://example.org/docs?token=abc",
            "https://example.org/docs?",
            "https://example.org/docs#section",
            "https://example.org/docs#",
            "https://example.org:8443/docs",
            "http://example.org:443/docs",
            "https://example.org:80/docs",
            "http://127.0.0.1/admin",
            "https://10.0.0.1/internal",
            "https://[::1]/local",
            "http://localhost/app",
            "https://sub.localhost/app",
            "https://printer.local/status",
            "https://wiki.internal/secret",
            "https://router.lan/config",
            "https://hidden.onion/page",
            "https://app.test/dev",
            "https://site.invalid/x",
            "https://singlelabel/path",
            "https://example.org./path",
            "https://example.org/oauth/authorize",
            "https://example.org/reset-password/abc",
            "https://example.org/webhooks/123",
            "https://example.org/docs/sk-secret-123",
            "https://example.org/docs\n",
            " https://example.org/docs",
            "https://example.org/docs/<redacted>",
            "file:///etc/passwd",
            "ftp://example.org/file",
        ] {
            assert_eq!(check(bad), None, "must reject preview for {bad}");
        }
    }
}
