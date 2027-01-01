//! Privacy-preserving URL validation, complete-URL text extraction, and SSRF
//! host/IP classification for web link previews.
//!
//! Mirrors `src/shared/network-host.ts`, `src/agent-host/host/public-address.ts`,
//! `src/agent-host/web-preview.ts` (`isPreviewableWebUrl`), and
//! `native/desktop/preview/live-linkpreview.ts` (`parseSafePreviewUrl`,
//! `extractCompleteUrlsFromText`).

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::OnceLock;

use regex::Regex;
use reqwest::Url;

pub const MAX_URL_CHARS: usize = 2048;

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

const PRIVATE_DNS_SUFFIXES: &[&str] = &[
    "local",
    "internal",
    "localdomain",
    "lan",
    "home",
    "corp",
    "intranet",
    "private",
    "localnet",
    "test",
];

const SPECIAL_USE_DNS_SUFFIXES: &[&str] = &["arpa", "onion", "invalid", "alt"];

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAddressKind {
    Loopback,
    Unspecified,
    PrivateLan,
    LinkLocal,
    Cgnat,
    Special,
    PrivateHostname,
    Public,
    Hostname,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClassifiedHost {
    pub kind: HostAddressKind,
    pub is_ip: bool,
    pub has_zone: bool,
    pub non_standard_ipv4_embedding: bool,
}

const INVALID_HOST: ClassifiedHost = ClassifiedHost {
    kind: HostAddressKind::Invalid,
    is_ip: false,
    has_zone: false,
    non_standard_ipv4_embedding: false,
};

pub fn is_unsafe_char(ch: char) -> bool {
    let code = ch as u32;
    code <= 0x1f
        || code == 0x7f
        || (0x80..=0x9f).contains(&code)
        || (0x202a..=0x202e).contains(&code)
        || (0x2066..=0x2069).contains(&code)
}

pub fn has_unsafe_chars(value: &str) -> bool {
    value.chars().any(is_unsafe_char)
}

fn has_control_or_space(raw: &str) -> bool {
    raw.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.encode_utf16().count()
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

pub fn is_sensitive_path(path_or_query: &str) -> bool {
    let lower = path_or_query.to_ascii_lowercase();
    SENSITIVE_PATH_FRAGMENTS
        .iter()
        .any(|frag| lower.contains(frag))
}

fn parse_ipv4_part(part: &str) -> Option<u32> {
    if part.is_empty() {
        return None;
    }
    if let Some(digits) = part.strip_prefix("0x") {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let trimmed = digits.trim_start_matches('0');
        let effective = if trimmed.is_empty() { "0" } else { trimmed };
        if effective.len() > 8 {
            return None;
        }
        return u32::from_str_radix(effective, 16).ok();
    }
    if part.len() > 1 && part.starts_with('0') {
        if !part.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return None;
        }
        let trimmed = part.trim_start_matches('0');
        let effective = if trimmed.is_empty() { "0" } else { trimmed };
        if effective.len() > 11 {
            return None;
        }
        let val = u64::from_str_radix(effective, 8).ok()?;
        return u32::try_from(val).ok();
    }
    if part != "0" && (part.starts_with('0') || !part.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    if part.len() > 10 {
        return None;
    }
    let val = part.parse::<u64>().ok()?;
    u32::try_from(val).ok()
}

fn parse_ipv4_octets(text: &str) -> Option<[u8; 4]> {
    let body = if text.len() > 1 && text.ends_with('.') && !text.ends_with("..") {
        &text[..text.len() - 1]
    } else {
        text
    };
    let parts: Vec<&str> = body.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut nums = Vec::with_capacity(parts.len());
    for part in parts {
        nums.push(parse_ipv4_part(part)?);
    }
    for &n in &nums[..nums.len() - 1] {
        if n > 255 {
            return None;
        }
    }
    let last = *nums.last()?;
    match nums.len() {
        4 => {
            if last > 255 {
                return None;
            }
            Some([nums[0] as u8, nums[1] as u8, nums[2] as u8, last as u8])
        }
        3 => {
            if last > 0xffff {
                return None;
            }
            Some([
                nums[0] as u8,
                nums[1] as u8,
                ((last >> 8) & 0xff) as u8,
                (last & 0xff) as u8,
            ])
        }
        2 => {
            if last > 0x00ff_ffff {
                return None;
            }
            Some([
                nums[0] as u8,
                ((last >> 16) & 0xff) as u8,
                ((last >> 8) & 0xff) as u8,
                (last & 0xff) as u8,
            ])
        }
        1 => Some([
            ((last >> 24) & 0xff) as u8,
            ((last >> 16) & 0xff) as u8,
            ((last >> 8) & 0xff) as u8,
            (last & 0xff) as u8,
        ]),
        _ => None,
    }
}

fn parse_strict_dotted_ipv4(text: &str) -> Option<[u8; 4]> {
    let mut octets = [0u8; 4];
    let mut count = 0usize;
    for part in text.split('.') {
        if count >= 4 || part.is_empty() || part.len() > 3 {
            return None;
        }
        if part.len() > 1 && part.starts_with('0') {
            return None;
        }
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let val = part.parse::<u16>().ok()?;
        if val > 255 {
            return None;
        }
        octets[count] = val as u8;
        count += 1;
    }
    (count == 4).then_some(octets)
}

fn parse_hex_groups(part: &str) -> Option<Vec<u16>> {
    if part.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for seg in part.split(':') {
        if seg.is_empty()
            || seg.len() > 4
            || !seg
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        out.push(u16::from_str_radix(seg, 16).ok()?);
    }
    Some(out)
}

fn parse_ipv6_groups(text: &str) -> Option<([u16; 8], bool)> {
    if !text.contains(':') {
        return None;
    }
    let (addr, has_zone) = match text.find('%') {
        Some(pct) => {
            let zone = &text[pct + 1..];
            if zone.is_empty() || zone.contains('%') {
                return None;
            }
            (&text[..pct], true)
        }
        None => (text, false),
    };

    let (prefix, v4_groups, expected_prefix_groups) = if addr.contains('.') {
        let last_colon = addr.rfind(':')?;
        let octets = parse_strict_dotted_ipv4(&addr[last_colon + 1..])?;
        let v4 = [
            ((octets[0] as u16) << 8) | (octets[1] as u16),
            ((octets[2] as u16) << 8) | (octets[3] as u16),
        ];
        let before = &addr[..=last_colon];
        let prefix = if before.ends_with("::") {
            before
        } else {
            &addr[..last_colon]
        };
        (prefix, Some(v4), 6usize)
    } else {
        (addr, None, 8usize)
    };

    let mut halves = prefix.split("::");
    let first = halves.next()?;
    let second = halves.next();
    if halves.next().is_some() {
        return None;
    }

    let mut groups = Vec::with_capacity(8);
    if let Some(right_raw) = second {
        let left = parse_hex_groups(first)?;
        let right = parse_hex_groups(right_raw)?;
        let used = left.len().checked_add(right.len())?;
        if used >= expected_prefix_groups {
            return None;
        }
        let missing = expected_prefix_groups - used;
        groups.extend_from_slice(&left);
        groups.resize(left.len() + missing, 0);
        groups.extend_from_slice(&right);
    } else {
        if prefix.is_empty() {
            return None;
        }
        let parsed = parse_hex_groups(first)?;
        if parsed.len() != expected_prefix_groups {
            return None;
        }
        groups.extend_from_slice(&parsed);
    }
    if let Some(v4) = v4_groups {
        groups.extend_from_slice(&v4);
    }
    let arr: [u16; 8] = groups.try_into().ok()?;
    Some((arr, has_zone))
}

/// Classifies an IPv4 address. `198.18.0.0/15` stays `Public` to match
/// `src/agent-host/host/public-address.ts` (fake-IP proxy tools answer from it).
pub fn classify_ipv4_octets(octets: [u8; 4]) -> HostAddressKind {
    let [a, b, c, _] = octets;
    if a == 0 {
        return HostAddressKind::Unspecified;
    }
    if a == 127 {
        return HostAddressKind::Loopback;
    }
    if a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) {
        return HostAddressKind::PrivateLan;
    }
    if a == 169 && b == 254 {
        return HostAddressKind::LinkLocal;
    }
    if a == 100 && (64..=127).contains(&b) {
        return HostAddressKind::Cgnat;
    }
    if a == 192 && b == 0 && c == 0 {
        return HostAddressKind::Special;
    }
    if a >= 224 {
        return HostAddressKind::Special;
    }
    HostAddressKind::Public
}

fn classify_ipv6_groups(groups: [u16; 8], has_zone: bool) -> ClassifiedHost {
    let [g0, g1, g2, g3, g4, g5, g6, g7] = groups;

    if g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0 && g4 == 0 && g5 == 0 && g6 == 0 {
        if g7 == 0 {
            return ClassifiedHost {
                kind: HostAddressKind::Unspecified,
                is_ip: true,
                has_zone,
                non_standard_ipv4_embedding: false,
            };
        }
        if g7 == 1 {
            return ClassifiedHost {
                kind: HostAddressKind::Loopback,
                is_ip: true,
                has_zone,
                non_standard_ipv4_embedding: false,
            };
        }
    }

    // IPv4-mapped IPv6 (::ffff:0:0/96).
    if g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0 && g4 == 0 && g5 == 0xffff {
        let octets = [
            ((g6 >> 8) & 0xff) as u8,
            (g6 & 0xff) as u8,
            ((g7 >> 8) & 0xff) as u8,
            (g7 & 0xff) as u8,
        ];
        return ClassifiedHost {
            kind: classify_ipv4_octets(octets),
            is_ip: true,
            has_zone,
            non_standard_ipv4_embedding: false,
        };
    }

    // Deprecated IPv4-compatible (::/96), SIIT (::ffff:0:0:0/96), NAT64 well-known (64:ff9b::/96).
    let is_v4_compat = g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0 && g4 == 0 && g5 == 0;
    let is_v4_trans = g0 == 0 && g1 == 0 && g2 == 0 && g3 == 0 && g4 == 0xffff && g5 == 0;
    let is_nat64 = g0 == 0x0064 && g1 == 0xff9b && g2 == 0 && g3 == 0 && g4 == 0 && g5 == 0;
    if is_v4_compat || is_v4_trans || is_nat64 {
        let octets = [
            ((g6 >> 8) & 0xff) as u8,
            (g6 & 0xff) as u8,
            ((g7 >> 8) & 0xff) as u8,
            (g7 & 0xff) as u8,
        ];
        let embedded = classify_ipv4_octets(octets);
        let kind = match embedded {
            HostAddressKind::Loopback | HostAddressKind::Unspecified => embedded,
            _ => HostAddressKind::Special,
        };
        return ClassifiedHost {
            kind,
            is_ip: true,
            has_zone,
            non_standard_ipv4_embedding: true,
        };
    }

    // RFC 4193 Unique Local Address (fc00::/7).
    if (g0 & 0xfe00) == 0xfc00 {
        return ClassifiedHost {
            kind: HostAddressKind::PrivateLan,
            is_ip: true,
            has_zone,
            non_standard_ipv4_embedding: false,
        };
    }

    // RFC 4291 Link-Local unicast (fe80::/10).
    if (g0 & 0xffc0) == 0xfe80 {
        return ClassifiedHost {
            kind: HostAddressKind::LinkLocal,
            is_ip: true,
            has_zone,
            non_standard_ipv4_embedding: false,
        };
    }

    // Multicast (ff00::/8), deprecated site-local (fec0::/10), RFC 8215 local-use NAT64
    // (64:ff9b:1::/48), and RFC 6666 discard-only (100::/64).
    if (g0 & 0xff00) == 0xff00
        || (g0 & 0xffc0) == 0xfec0
        || (g0 == 0x0064 && g1 == 0xff9b && g2 == 0x0001)
        || (g0 == 0x0100 && g1 == 0 && g2 == 0 && g3 == 0)
    {
        return ClassifiedHost {
            kind: HostAddressKind::Special,
            is_ip: true,
            has_zone,
            non_standard_ipv4_embedding: false,
        };
    }

    ClassifiedHost {
        kind: HostAddressKind::Public,
        is_ip: true,
        has_zone,
        non_standard_ipv4_embedding: false,
    }
}

pub fn classify_host(raw: &str) -> ClassifiedHost {
    if raw.is_empty() || raw.len() > 255 || has_control_or_space(raw) {
        return INVALID_HOST;
    }

    let lower_owned = raw.to_ascii_lowercase();
    let mut lower = lower_owned.as_str();
    let mut bracketed = false;
    if lower.starts_with('[') {
        if !lower.ends_with(']') {
            return INVALID_HOST;
        }
        lower = &lower[1..lower.len() - 1];
        if lower.contains(['[', ']']) {
            return INVALID_HOST;
        }
        bracketed = true;
    } else if lower.contains(['[', ']']) {
        return INVALID_HOST;
    }

    if lower.contains(':') {
        let Some((groups, has_zone)) = parse_ipv6_groups(lower) else {
            return INVALID_HOST;
        };
        return classify_ipv6_groups(groups, has_zone);
    }

    if bracketed || lower.contains('%') {
        return INVALID_HOST;
    }

    if let Some(octets) = parse_ipv4_octets(lower) {
        return ClassifiedHost {
            kind: classify_ipv4_octets(octets),
            is_ip: true,
            has_zone: false,
            non_standard_ipv4_embedding: false,
        };
    }

    let host = if lower.len() > 1 && lower.ends_with('.') && !lower.ends_with("..") {
        &lower[..lower.len() - 1]
    } else {
        lower
    };
    if host.is_empty() || host.len() > 253 {
        return INVALID_HOST;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if !labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    }) {
        return INVALID_HOST;
    }

    let last = *labels.last().expect("non-empty split");
    let is_numeric_or_hex = last.bytes().all(|b| b.is_ascii_digit())
        || last
            .strip_prefix("0x")
            .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()));
    if is_numeric_or_hex {
        return INVALID_HOST;
    }

    if host == "localhost" || host.ends_with(".localhost") {
        return ClassifiedHost {
            kind: HostAddressKind::Loopback,
            is_ip: false,
            has_zone: false,
            non_standard_ipv4_embedding: false,
        };
    }
    if host == "home.arpa" || host.ends_with(".home.arpa") {
        return ClassifiedHost {
            kind: HostAddressKind::PrivateHostname,
            is_ip: false,
            has_zone: false,
            non_standard_ipv4_embedding: false,
        };
    }
    if SPECIAL_USE_DNS_SUFFIXES.contains(&last) {
        return ClassifiedHost {
            kind: HostAddressKind::Special,
            is_ip: false,
            has_zone: false,
            non_standard_ipv4_embedding: false,
        };
    }
    if labels.len() == 1 || PRIVATE_DNS_SUFFIXES.contains(&last) {
        return ClassifiedHost {
            kind: HostAddressKind::PrivateHostname,
            is_ip: false,
            has_zone: false,
            non_standard_ipv4_embedding: false,
        };
    }

    ClassifiedHost {
        kind: HostAddressKind::Hostname,
        is_ip: false,
        has_zone: false,
        non_standard_ipv4_embedding: false,
    }
}

pub fn is_public_ip_addr(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(v4: Ipv4Addr) -> bool {
    classify_ipv4_octets(v4.octets()) == HostAddressKind::Public
}

fn is_public_ipv6(v6: Ipv6Addr) -> bool {
    let classified = classify_ipv6_groups(v6.segments(), false);
    classified.kind == HostAddressKind::Public && !classified.non_standard_ipv4_embedding
}

pub fn is_public_ip_address(raw: &str) -> bool {
    let classified = classify_host(raw);
    classified.kind == HostAddressKind::Public
        && classified.is_ip
        && !classified.has_zone
        && !classified.non_standard_ipv4_embedding
}

/// True when `hostname` is a public DNS name (never an IP literal, loopback,
/// private/local/reserved suffix, or single-label intranet host).
pub fn is_public_hostname(hostname: &str) -> bool {
    let classified = classify_host(hostname);
    !classified.has_zone
        && !classified.non_standard_ipv4_embedding
        && !classified.is_ip
        && classified.kind == HostAddressKind::Hostname
}

/// Fallback public-suffix check when the caller does not supply a full PSL lookup.
pub fn default_public_suffix_ok(hostname: &str) -> bool {
    let lower = hostname.to_ascii_lowercase();
    if lower.is_empty() || lower.ends_with('.') || !lower.contains('.') {
        return false;
    }
    let labels: Vec<&str> = lower.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let Some(&tld) = labels.last() else {
        return false;
    };
    if BLOCKED_TLDS.contains(&tld) || tld.len() < 2 {
        return false;
    }
    is_public_hostname(&lower)
}

pub fn is_public_safe_host(hostname: &str, public_suffix_ok: impl Fn(&str) -> bool) -> bool {
    let host = hostname.to_ascii_lowercase();
    if host.is_empty()
        || host.len() > 253
        || host.ends_with('.')
        || host.contains('[')
        || host.contains(']')
        || !host.contains('.')
    {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().any(|label| {
        label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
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
    is_public_hostname(&host) && public_suffix_ok(&host)
}

/// Validates and canonicalizes a single public HTTP(S) URL eligible for explicit
/// plain-text preview. Matches `live-linkpreview.ts::parseSafePreviewUrl`.
pub fn parse_safe_preview_url(
    raw: &str,
    public_suffix_ok: impl Fn(&str) -> bool,
) -> Option<String> {
    if raw.is_empty()
        || utf16_len(raw) > MAX_URL_CHARS
        || has_unsafe_chars(raw)
        || raw.chars().any(char::is_whitespace)
        || raw.contains("<redacted>")
        || raw.contains('?')
        || raw.contains('#')
        || raw.contains('\\')
    {
        return None;
    }
    let starts_http = raw
        .as_bytes()
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"http://"));
    let starts_https = raw
        .as_bytes()
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"https://"));
    if !starts_http && !starts_https {
        return None;
    }
    if has_authority_credentials(raw) {
        return None;
    }

    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.port().is_some() || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let host = url.host_str()?;
    if !is_public_safe_host(host, public_suffix_ok) {
        return None;
    }
    if is_sensitive_path(url.path()) {
        return None;
    }
    Some(url.as_str().to_owned())
}

/// Validates a redirect `Location` target resolved against `base`.
/// Mirrors `web-preview.ts::isPreviewableWebUrl` plus unsafe-char and sensitive-path checks.
pub fn parse_redirect_preview_url(
    base: &Url,
    location: &str,
    public_suffix_ok: impl Fn(&str) -> bool,
) -> Option<Url> {
    let trimmed = location.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > MAX_URL_CHARS || has_unsafe_chars(trimmed) {
        return None;
    }
    let mut resolved = base.join(trimmed).ok()?;
    resolved.set_fragment(None);
    let href = resolved.as_str();
    if href.is_empty()
        || utf16_len(href) > MAX_URL_CHARS
        || has_unsafe_chars(href)
        || href.contains("<redacted>")
    {
        return None;
    }
    if !matches!(resolved.scheme(), "http" | "https") {
        return None;
    }
    if !resolved.username().is_empty() || resolved.password().is_some() {
        return None;
    }
    if resolved.port().is_some() {
        return None;
    }
    let host = resolved.host_str()?;
    let host_no_dot = host.strip_suffix('.').unwrap_or(host);
    if !is_public_safe_host(host_no_dot, public_suffix_ok) {
        return None;
    }
    if is_sensitive_path(resolved.path()) {
        return None;
    }
    if let Some(query) = resolved.query()
        && is_sensitive_path(query)
    {
        return None;
    }
    Some(resolved)
}

pub fn display_host(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    if host
        .as_bytes()
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"www."))
    {
        host[4..].to_owned()
    } else {
        host.to_owned()
    }
}

fn trim_bare_token(token: &str) -> &str {
    let mut out = token;
    while let Some(last) = out.chars().next_back() {
        if last == ')' || last == ']' {
            let open = if last == ')' { '(' } else { '[' };
            let mut opens = 0usize;
            let mut closes = 0usize;
            for ch in out.chars() {
                if ch == open {
                    opens += 1;
                } else if ch == last {
                    closes += 1;
                }
            }
            if closes > opens {
                out = &out[..out.len() - last.len_utf8()];
                continue;
            }
            break;
        }
        if matches!(
            last,
            '.' | ','
                | ';'
                | ':'
                | '!'
                | '\u{3002}'
                | '\u{FF0C}'
                | '\u{FF1B}'
                | '\u{FF1A}'
                | '\u{FF01}'
                | '\u{FF09}'
                | '\u{3011}'
                | '\u{300D}'
                | '\u{300B}'
        ) {
            out = &out[..out.len() - last.len_utf8()];
            continue;
        }
        break;
    }
    out
}

fn md_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"\]\(\s*(?:<([^>\s]+)>|([^\s)]+(?:\([^\s)]*\)[^\s)]*)*))(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*\)"#,
        )
        .expect("valid markdown link regex")
    })
}

fn ref_def_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)^[ \t]{0,3}\[[^\]]+\]:[ \t]*(?:<([^>\s]+)>|(\S+))")
            .expect("valid markdown ref def regex")
    })
}

fn auto_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<(https?://[^<>\s]+)>").expect("valid autolink regex"))
}

fn bare_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)https?://[^\s<>"'`]+"#).expect("valid bare url regex"))
}

fn contains_http_scheme(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 7 {
        return false;
    }
    for i in 0..=bytes.len() - 7 {
        if bytes[i..i + 7].eq_ignore_ascii_case(b"http://")
            || (i + 8 <= bytes.len() && bytes[i..i + 8].eq_ignore_ascii_case(b"https://"))
        {
            return true;
        }
    }
    false
}

/// Extracts only complete, safe, canonicalized HTTP(S) URLs from one projected
/// message text. Never performs substring matching against arbitrary message text.
pub fn extract_complete_urls_from_text(
    text: &str,
    public_suffix_ok: impl Fn(&str) -> bool,
) -> HashSet<String> {
    let mut urls = HashSet::new();
    if text.is_empty() || !contains_http_scheme(text) {
        return urls;
    }

    let mut add_candidate = |candidate: &str| {
        if let Some(canonical) = parse_safe_preview_url(candidate, &public_suffix_ok) {
            urls.insert(canonical);
        }
    };

    // 1. Markdown inline links and images: ](<url>) or ](url "title")
    for caps in md_link_re().captures_iter(text) {
        if let Some(dest) = caps.get(1).or_else(|| caps.get(2)) {
            add_candidate(dest.as_str());
        }
    }

    // 2. Markdown reference link definitions: [label]: <url> or [label]: url
    for caps in ref_def_re().captures_iter(text) {
        if let Some(dest) = caps.get(1).or_else(|| caps.get(2)) {
            add_candidate(dest.as_str());
        }
    }

    // 3. Angle-bracket autolinks: <https://...>
    for caps in auto_link_re().captures_iter(text) {
        if let Some(dest) = caps.get(1) {
            add_candidate(dest.as_str());
        }
    }

    // 4. Bare complete URL tokens (preceded by non-scheme-char, never substring matches).
    let bytes = text.as_bytes();
    for m in bare_url_re().find_iter(text) {
        if m.start() > 0 {
            let prev = bytes[m.start() - 1];
            if prev.is_ascii_alphanumeric() || matches!(prev, b'+' | b'.' | b'-') {
                continue;
            }
        }
        let trimmed = trim_bare_token(m.as_str());
        if !trimmed.is_empty() {
            add_candidate(trimmed);
        }
    }

    urls
}

pub fn text_contains_complete_url(
    text: &str,
    canonical_url: &str,
    public_suffix_ok: impl Fn(&str) -> bool,
) -> bool {
    extract_complete_urls_from_text(text, public_suffix_ok).contains(canonical_url)
}
