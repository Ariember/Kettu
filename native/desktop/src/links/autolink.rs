//! Web URL detection and normalization for session Markdown replies and user messages.
//! Mirrors upstream Kettu's `bare-host-links`, `inline-code-url`, `cjk-autolink`,
//! and `glued-links` rules so bare `http(s)://`, `www.`, `host:port`, and backticked
//! single-URL spans become clickable hyperlinks without breaking CJK text or code.
use std::ops::Range;

use url::{Host, Url};

const MAX_INLINE_URL_CHARS: usize = 8_192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DetectedLink {
    pub(crate) range: Range<usize>,
    pub(crate) url: String,
    pub(crate) host: WebHost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WebHost {
    Local,
    Remote,
}

impl WebHost {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        Self::from_url(&Url::parse(raw).ok()?)
    }

    // Classify the already parsed URL for the thread icon, matching upstream isLocalLink.
    fn from_url(parsed: &Url) -> Option<Self> {
        if !matches!(parsed.scheme(), "http" | "https") {
            return None;
        }
        let host = parsed.host_str()?;
        let local = host.eq_ignore_ascii_case("localhost")
            || host.ends_with(".localhost")
            || host == "[::1]"
            || host == "0.0.0.0"
            || matches!(parsed.host(), Some(Host::Ipv4(ip)) if ip.octets()[0] == 127);
        Some(if local { Self::Local } else { Self::Remote })
    }
}

pub(crate) fn is_web_url(raw: &str) -> bool {
    WebHost::parse(raw).is_some()
}

/// Restores percent-encoded IPv6 host brackets (`http://%5B::1%5D:4173/`) when the
/// decoded target parses as a valid `http(s)` IPv6 URL without userinfo.
pub(crate) fn restore_ipv6_href(href: &str) -> Option<String> {
    let (scheme_prefix, rest) = split_http_scheme_prefix(href)?;
    let rest = rest
        .strip_prefix("%5B")
        .or_else(|| rest.strip_prefix("%5b"))?;
    let close = rest.find("%5D").or_else(|| rest.find("%5d"))?;
    let inner = &rest[..close];
    if inner.len() < 2
        || inner.len() > 45
        || !inner
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
    {
        return None;
    }
    let tail = &rest[close + 3..];
    if !tail.is_empty() && !matches!(tail.as_bytes()[0], b':' | b'/' | b'?' | b'#') {
        return None;
    }
    let candidate = format!("{scheme_prefix}[{inner}]{tail}");
    let parsed = Url::parse(&candidate).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !matches!(parsed.host(), Some(Host::Ipv6(_)))
    {
        return None;
    }
    Some(parsed.to_string())
}

/// Normalizes an explicit Markdown link destination: restores percent-encoded IPv6
/// brackets and promotes bare `host:port` targets to `http://host:port`.
pub(crate) fn normalize_markdown_link_url(raw: &str) -> String {
    if let Some(restored) = restore_ipv6_href(raw) {
        return restored;
    }
    if let Some(normalized) = bare_host_url(raw) {
        return normalized;
    }
    raw.to_owned()
}

/// Resolves an inline-code span to a normalized `http(s)://` URL when its entire trimmed
/// text is one valid web address (explicit `http(s)://` or a bare `localhost:port` /
/// `IP:port` supported by `bare_host_url`), else `None`.
pub(crate) fn parse_inline_code_web_url(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() || text.chars().count() > MAX_INLINE_URL_CHARS {
        return None;
    }
    if text.chars().any(is_disallowed_inline_raw_char) {
        return None;
    }

    if let Some((_scheme, after_scheme)) = split_http_scheme_prefix(text) {
        let auth_end = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..auth_end];
        let (raw_host, raw_port) = split_inline_authority(authority)?;
        if raw_host.chars().any(is_disallowed_inline_host_char) {
            return None;
        }
        let expected_port_num = match raw_port {
            Some(p) => Some(parse_valid_port(p)?),
            None => None,
        };

        let parsed = Url::parse(text).ok()?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return None;
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return None;
        }

        if let Some(port_num) = expected_port_num {
            let default_port = if parsed.scheme() == "https" { 443 } else { 80 };
            let expected = (port_num != default_port).then_some(port_num);
            if parsed.port() != expected {
                return None;
            }
        } else if parsed.port().is_some() {
            return None;
        }

        let parsed_host = parsed.host_str()?;
        if !is_valid_inline_hostname(raw_host, parsed_host, parsed.host()?) {
            return None;
        }
        return Some(parsed.to_string());
    }

    bare_host_url(text)
}

/// The normalized `http://` URL when the whole string is one bare `host:port` address.
pub(crate) fn bare_host_url(text: &str) -> Option<String> {
    let first = find_bare_host_links(text).into_iter().next()?;
    (first.range == (0..text.len())).then_some(first.url)
}

/// Finds bare IPv4, `localhost` (`*.localhost`), and bracketed IPv6 `host:port`
/// web addresses in plain text.
fn find_bare_host_links(text: &str) -> Vec<DetectedLink> {
    let mut links = Vec::new();
    append_bare_host_links(text, 0, &mut links);
    links
}

fn append_bare_host_links(text: &str, offset: usize, links: &mut Vec<DetectedLink>) {
    if !text.contains(':') {
        return;
    }
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        // Check the boundary before scanning a label, once per token instead
        // of rescanning every suffix of long identifiers and numeric output.
        if i > 0 && is_bare_host_lookbehind_rejected(bytes[i - 1]) {
            i += 1;
            continue;
        }
        // Only ASCII bytes can begin a host, so a match always starts on a UTF-8 boundary.
        let Some((host_end, kind)) = match_bare_host_at(text, i) else {
            i += 1;
            continue;
        };
        if bytes.get(host_end) != Some(&b':') {
            i += 1;
            continue;
        }

        let port_start = host_end + 1;
        let mut port_end = port_start;
        while port_end < len && bytes[port_end].is_ascii_digit() {
            port_end += 1;
        }
        let port_str = &text[port_start..port_end];
        let Some(port_num) = parse_valid_port(port_str) else {
            i = port_end.max(i + 1);
            continue;
        };

        let raw_suffix_end = if port_end < len && matches!(bytes[port_end], b'/' | b'?' | b'#') {
            let mut end = port_end + 1;
            while end < len && is_bare_host_suffix_byte(bytes[end]) {
                end += 1;
            }
            end
        } else {
            if bare_host_lookahead_rejected(bytes, port_end) {
                i = port_end;
                continue;
            }
            port_end
        };

        let suffix = trim_link_end(&text[port_end..raw_suffix_end], false);
        let end = port_end + suffix.len();
        let written = &text[i..end];
        let host = &text[i..host_end];

        let candidate = format!("http://{written}");
        if let Ok(parsed) = Url::parse(&candidate)
            && parsed.scheme() == "http"
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.port() == (port_num != 80).then_some(port_num)
            && let Some(parsed_host) = parsed.host_str()
        {
            let host_ok = match kind {
                BareHostKind::Ipv4 => parsed_host == host,
                BareHostKind::Localhost => parsed_host.eq_ignore_ascii_case(host),
                BareHostKind::Ipv6 => {
                    matches!(parsed.host(), Some(Host::Ipv6(_)))
                        && parsed_host.starts_with('[')
                        && parsed_host.ends_with(']')
                }
            };
            if host_ok && let Some(host) = WebHost::from_url(&parsed) {
                links.push(DetectedLink {
                    range: offset + i..offset + end,
                    url: parsed.into(),
                    host,
                });
                i = end;
                continue;
            }
        }

        i = port_end;
    }
}

/// Finds non-overlapping web autolinks (`http(s)://...`, `www....`, and bare `host:port`)
/// in prose text, handling CJK boundaries, glued URLs, and balanced brackets.
pub(crate) fn find_autolinks(text: &str) -> Vec<DetectedLink> {
    if text.len() < 4 || (!text.contains(':') && !text.contains('.')) {
        return Vec::new();
    }

    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut cursor = 0;
    let mut i = 0;

    // Explicit URLs take priority. Scan the preceding gap for bare hosts
    // before emitting each URL so we only need one ordered result list.
    while i < len {
        let candidate = match bytes[i] {
            b'h' | b'H' => match_protocol_autolink(text, i),
            b'w' | b'W' => match_www_autolink(text, i),
            _ => None,
        };
        let Some(link) = candidate else {
            i += 1;
            continue;
        };
        append_bare_host_links(&text[cursor..i], cursor, &mut out);
        cursor = link.range.end;
        i = cursor;
        out.push(link);
    }

    append_bare_host_links(&text[cursor..], cursor, &mut out);
    out
}

fn split_http_scheme_prefix(text: &str) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        return Some((&text[..8], &text[8..]));
    }
    if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        return Some((&text[..7], &text[7..]));
    }
    None
}

fn match_protocol_autolink(text: &str, start: usize) -> Option<DetectedLink> {
    let bytes = text.as_bytes();
    if start > 0 && bytes[start - 1].is_ascii_alphabetic() {
        return None;
    }
    let (scheme_prefix, after_scheme) = split_http_scheme_prefix(&text[start..])?;
    let host_start = start + scheme_prefix.len();
    if after_scheme.is_empty() {
        return None;
    }

    let (host_end, has_port, is_ipv6) = scan_autolink_host(text, host_start)?;
    let host_raw = &text[host_start..host_end];
    if !is_ipv6
        && !has_port
        && !host_raw.contains('.')
        && !host_raw.eq_ignore_ascii_case("localhost")
    {
        return None;
    }
    if !is_ipv6 && has_underscore_in_last_two_segments(host_raw) {
        return None;
    }

    let tail = scan_autolink_tail(text, host_end);
    let end = start + trim_link_end(&text[start..tail], true).len();
    if end <= host_start {
        return None;
    }

    let matched = &text[start..end];
    Some(DetectedLink {
        range: start..end,
        host: WebHost::parse(matched)?,
        url: matched.to_owned(),
    })
}

fn match_www_autolink(text: &str, start: usize) -> Option<DetectedLink> {
    let bytes = text.as_bytes();
    if start + 4 >= bytes.len() {
        return None;
    }
    if !bytes[start..start + 4].eq_ignore_ascii_case(b"www.") {
        return None;
    }
    if start > 0 {
        let prev = text[..start].chars().next_back()?;
        if prev.is_ascii()
            && !prev.is_ascii_whitespace()
            && !matches!(prev, '(' | '*' | '_' | '[' | ']' | '~')
        {
            return None;
        }
    }

    let (host_end, _has_port, is_ipv6) = scan_autolink_host(text, start)?;
    if is_ipv6 {
        return None;
    }
    let after_www = text.get(start + 4..host_end)?;
    if !after_www.contains('.') || has_underscore_in_last_two_segments(&text[start..host_end]) {
        return None;
    }

    let tail = scan_autolink_tail(text, host_end);
    let end = start + trim_link_end(&text[start..tail], true).len();
    if end <= start + 4 {
        return None;
    }

    let matched = &text[start..end];
    let candidate = format!("http://{matched}");
    Some(DetectedLink {
        range: start..end,
        host: WebHost::parse(&candidate)?,
        url: candidate,
    })
}

/// Scans an autolink authority (host + optional `:port`), stopping before `/`, `?`, `#`,
/// whitespace, quotes, non-ASCII punctuation, or CJK letters (so `https://a.com查看`
/// cleanly ends the host before `查看`).
fn scan_autolink_host(text: &str, start: usize) -> Option<(usize, bool, bool)> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    if start >= len {
        return None;
    }

    // Bracketed IPv6 literal `[::1]`
    if bytes[start] == b'[' {
        let close = bytes[start + 1..]
            .iter()
            .take(46)
            .position(|&b| b == b']')?;
        let close_abs = start + 1 + close;
        let inner = &text[start + 1..close_abs];
        if inner.len() < 2
            || inner.len() > 45
            || !inner.contains(':')
            || !inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return None;
        }
        let mut end = close_abs + 1;
        let mut has_port = false;
        if end < len && bytes[end] == b':' {
            let port_start = end + 1;
            let mut port_end = port_start;
            while port_end < len && bytes[port_end].is_ascii_digit() {
                port_end += 1;
            }
            if parse_valid_port(&text[port_start..port_end]).is_some() {
                end = port_end;
                has_port = true;
            }
        }
        return Some((end, has_port, true));
    }

    let mut i = start;
    let mut seen_label_char = false;
    while i < len {
        let ch = text[i..].chars().next()?;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_') {
            seen_label_char = true;
            i += 1;
            continue;
        }
        if !ch.is_ascii()
            && !ch.is_whitespace()
            && !ch.is_control()
            && !is_non_ascii_punct_or_symbol(ch)
            && !is_cjk_letter(ch)
        {
            seen_label_char = true;
            i += ch.len_utf8();
            continue;
        }
        break;
    }

    // Strip trailing dots/underscores from host before checking `:port`.
    while i > start && matches!(bytes[i - 1], b'.' | b'_') {
        i -= 1;
    }
    if !seen_label_char || i <= start {
        return None;
    }

    let mut has_port = false;
    if i < len && bytes[i] == b':' {
        let port_start = i + 1;
        let mut port_end = port_start;
        while port_end < len && bytes[port_end].is_ascii_digit() {
            port_end += 1;
        }
        if parse_valid_port(&text[port_start..port_end]).is_some() {
            i = port_end;
            has_port = true;
        }
    }

    Some((i, has_port, false))
}

fn scan_autolink_tail(text: &str, host_end: usize) -> usize {
    let bytes = text.as_bytes();
    let len = bytes.len();
    if host_end >= len || !matches!(bytes[host_end], b'/' | b'?' | b'#') {
        return host_end;
    }

    let mut i = host_end;
    while i < len {
        let ch = match text[i..].chars().next() {
            Some(c) => c,
            None => break,
        };
        if ch.is_whitespace()
            || ch.is_control()
            || matches!(ch, '<' | '>' | '"' | '\'' | '`')
            || is_non_ascii_punct_or_symbol(ch)
        {
            break;
        }
        // Mirror upstream `glued-links`: split when a CJK letter immediately precedes another `http(s)://`.
        if is_cjk_letter(ch) {
            let after = i + ch.len_utf8();
            if split_http_scheme_prefix(&text[after..]).is_some() {
                break;
            }
        }
        // Mirror upstream `cjk-autolink`: stop before a CJK letter right after markdown wrapper
        // punctuation (`)`, `*`, `~`), e.g. `**https://a.com**打开` or `(https://a.com)打开`.
        if (is_cjk_letter(ch) || (ch as u32) >= 0x1F000)
            && i > host_end
            && matches!(bytes[i - 1], b')' | b'*' | b'~')
        {
            break;
        }
        i += ch.len_utf8();
    }
    i
}

fn trim_link_end(mut text: &str, markdown: bool) -> &str {
    // Count each kind of unmatched closer at most once, even for a long
    // run of trailing brackets. Balanced pairs are part of the URL.
    let mut excess = [None; 3];
    while let Some(&last) = text.as_bytes().last() {
        let bracket = match last {
            b'.' | b',' | b';' | b':' | b'!' | b'?' => None,
            b'\'' | b'"' | b'~' | b'*' | b'_' | b'<' if markdown => None,
            b')' => Some((0, b'(')),
            b']' => Some((1, b'[')),
            b'}' => Some((2, b'{')),
            _ => break,
        };
        if let Some((index, opener)) = bracket {
            let remaining = excess[index].get_or_insert_with(|| {
                let opens = text.bytes().filter(|&b| b == opener).count();
                let closes = text.bytes().filter(|&b| b == last).count();
                closes.saturating_sub(opens)
            });
            if *remaining == 0 {
                break;
            }
            *remaining -= 1;
        }
        text = &text[..text.len() - 1];
    }
    text
}

fn has_underscore_in_last_two_segments(host_with_opt_port: &str) -> bool {
    let host = host_with_opt_port
        .split_once(':')
        .map_or(host_with_opt_port, |(h, _)| h);
    let mut parts = host.rsplit('.');
    let last = parts.next().unwrap_or("");
    let prev = parts.next().unwrap_or("");
    last.contains('_') || prev.contains('_')
}

fn is_disallowed_inline_raw_char(ch: char) -> bool {
    let cp = ch as u32;
    cp <= 0x1F
        || cp == 0x7F
        || ch.is_whitespace()
        || matches!(ch, '\\' | '<' | '>' | '{' | '}' | '"' | '\'' | '`')
}

fn is_disallowed_inline_host_char(ch: char) -> bool {
    matches!(
        ch,
        '%' | '$' | '\u{200B}'..='\u{200D}' | '\u{FEFF}' | '\u{3002}' | '\u{FF0E}' | '\u{FF61}'
    )
}

fn split_inline_authority(authority: &str) -> Option<(&str, Option<&str>)> {
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    if authority.starts_with('[') {
        let close = authority.find(']')?;
        let raw_host = &authority[..=close];
        let after = &authority[close + 1..];
        if after.is_empty() {
            return Some((raw_host, None));
        }
        let port = after.strip_prefix(':')?;
        return Some((raw_host, Some(port)));
    }
    if authority.contains(['[', ']']) {
        return None;
    }
    match authority.split_once(':') {
        None => Some((authority, None)),
        Some((raw_host, raw_port)) => {
            if raw_host.is_empty() || raw_port.contains(':') {
                return None;
            }
            Some((raw_host, Some(raw_port)))
        }
    }
}

fn is_valid_inline_hostname(raw_host: &str, parsed_host: &str, host_kind: Host<&str>) -> bool {
    if raw_host.starts_with('[') {
        return raw_host.ends_with(']')
            && raw_host.contains(':')
            && matches!(host_kind, Host::Ipv6(_))
            && parsed_host.starts_with('[')
            && parsed_host.ends_with(']');
    }
    if matches!(host_kind, Host::Ipv4(_)) {
        // Reject shorthand, octal, hex, integer, or trailing-dot IPv4 notations.
        return raw_host == parsed_host;
    }
    if parsed_host.is_empty() || parsed_host.len() > 253 {
        return false;
    }
    parsed_host.split('.').all(is_dns_label)
}

fn is_dns_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

fn parse_valid_port(value: &str) -> Option<u16> {
    let bytes = value.as_bytes();
    if bytes.is_empty()
        || bytes.len() > 5
        || !matches!(bytes[0], b'1'..=b'9')
        || !bytes.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    value.parse::<u16>().ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BareHostKind {
    Ipv4,
    Localhost,
    Ipv6,
}

fn match_bare_host_at(text: &str, start: usize) -> Option<(usize, BareHostKind)> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    if start >= len {
        return None;
    }

    // Bracketed IPv6: `[::1]`
    if bytes[start] == b'[' {
        let mut i = start + 1;
        let mut has_colon = false;
        while i < len && bytes[i] != b']' && i - (start + 1) <= 45 {
            let b = bytes[i];
            if b == b':' {
                has_colon = true;
            } else if !b.is_ascii_hexdigit() && b != b'.' {
                return None;
            }
            i += 1;
        }
        let inner_len = i - (start + 1);
        if i < len && bytes[i] == b']' && (2..=45).contains(&inner_len) && has_colon {
            return Some((i + 1, BareHostKind::Ipv6));
        }
        return None;
    }

    // IPv4: `o1.o2.o3.o4`
    if bytes[start].is_ascii_digit()
        && let Some(end) = match_ipv4_at(text, start)
    {
        return Some((end, BareHostKind::Ipv4));
    }

    // `localhost` or `(label.){1..=8}localhost`
    if bytes[start].is_ascii_alphanumeric()
        && let Some(end) = match_localhost_at(text, start)
    {
        return Some((end, BareHostKind::Localhost));
    }

    None
}

fn match_ipv4_at(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = start;
    for part in 0..4 {
        if part > 0 {
            if i >= len || bytes[i] != b'.' {
                return None;
            }
            i += 1;
        }
        let seg_start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let seg = &text[seg_start..i];
        if seg.is_empty() || seg.len() > 3 {
            return None;
        }
        if seg.len() > 1 && seg.starts_with('0') {
            return None;
        }
        if seg.parse::<u16>().ok()? > 255 {
            return None;
        }
    }
    Some(i)
}

fn match_localhost_at(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = start;
    let mut labels = 0usize;
    loop {
        if i + 9 <= len
            && bytes[i..i + 9].eq_ignore_ascii_case(b"localhost")
            && (i + 9 == len || bytes[i + 9] == b':')
        {
            return Some(i + 9);
        }
        if labels >= 8 {
            return None;
        }
        let seg_start = i;
        while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
            i += 1;
        }
        let seg = &text[seg_start..i];
        if !is_dns_label(seg) || i >= len || bytes[i] != b'.' {
            return None;
        }
        i += 1;
        labels += 1;
    }
}

fn is_bare_host_lookbehind_rejected(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'_' | b'.'
                | b'@'
                | b'/'
                | b':'
                | b'='
                | b'?'
                | b'&'
                | b'%'
                | b'#'
                | b'~'
                | b'+'
                | b'\\'
                | b'-'
        )
}

fn bare_host_lookahead_rejected(bytes: &[u8], port_end: usize) -> bool {
    let Some(&next) = bytes.get(port_end) else {
        return false;
    };
    if next.is_ascii_alphanumeric() || matches!(next, b'_' | b'@' | b'\\' | b'-') {
        return true;
    }
    if next == b':'
        && bytes
            .get(port_end + 1)
            .is_some_and(|b| !b.is_ascii_whitespace())
    {
        return true;
    }
    if next == b'.'
        && bytes
            .get(port_end + 1)
            .is_some_and(u8::is_ascii_alphanumeric)
    {
        return true;
    }
    false
}

fn is_bare_host_suffix_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b':'
                | b'/'
                | b'?'
                | b'#'
                | b'['
                | b']'
                | b'@'
                | b'!'
                | b'$'
                | b'&'
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b'%'
                | b'{'
                | b'}'
                | b'|'
                | b'^'
        )
}

fn is_cjk_letter(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x11FF
            | 0x3040..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2EBEF
    )
}

fn is_non_ascii_punct_or_symbol(ch: char) -> bool {
    let cp = ch as u32;
    if cp < 0x80 {
        return false;
    }
    matches!(
        cp,
        0x00A0..=0x00BF
            | 0x00D7
            | 0x00F7
            | 0x2000..=0x206F
            | 0x20A0..=0x27BF
            | 0x2900..=0x2BFF
            | 0x3000..=0x303F
            | 0xFE10..=0xFE1F
            | 0xFE30..=0xFE6F
            | 0xFF01..=0xFF0F
            | 0xFF1A..=0xFF20
            | 0xFF3B..=0xFF40
            | 0xFF5B..=0xFF65
            | 0xFFE0..=0xFFEF
            | 0x1F000..=0x1FFFF
    )
}

#[cfg(test)]
mod tests {
    use super::{
        WebHost, bare_host_url, find_autolinks, find_bare_host_links, is_web_url,
        normalize_markdown_link_url, parse_inline_code_web_url,
    };

    #[test]
    fn detects_explicit_https_and_cjk_boundaries() {
        let text = "外部访问：https://artex.ariember.com/api/health 返回 HTTP 200；https://artex.ariember.com/。";
        let found = find_autolinks(text);
        assert_eq!(found.len(), 2);
        assert_eq!(
            &text[found[0].range.clone()],
            "https://artex.ariember.com/api/health"
        );
        assert_eq!(found[0].url, "https://artex.ariember.com/api/health");
        assert_eq!(&text[found[1].range.clone()], "https://artex.ariember.com/");
        assert_eq!(found[1].url, "https://artex.ariember.com/");
    }

    #[test]
    fn splits_glued_cjk_links_and_preserves_balanced_parens() {
        let text =
            "对比https://a.com/x和https://en.wikipedia.org/wiki/Rust_(programming_language)（完）";
        let found = find_autolinks(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].url, "https://a.com/x");
        assert_eq!(
            found[1].url,
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );

        let wrapped = "(https://example.com/docs).";
        let wrapped_found = find_autolinks(wrapped);
        assert_eq!(wrapped_found.len(), 1);
        assert_eq!(wrapped_found[0].url, "https://example.com/docs");
    }

    #[test]
    fn detects_www_and_bare_host_port_links() {
        let text =
            "Visit www.example.com/guide, localhost:3000/api, 127.0.0.1:8080, and [::1]:4173/.";
        let found = find_autolinks(text);
        let urls: Vec<&str> = found.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "http://www.example.com/guide",
                "http://localhost:3000/api",
                "http://127.0.0.1:8080/",
                "http://[::1]:4173/",
            ]
        );
    }

    #[test]
    fn incomplete_hosts_in_streamed_text_leave_following_links_intact() {
        let text = format!(
            "www. {} www.. 后接 http://[::1]:8080",
            "http://[ ".repeat(2_048)
        );
        let found = find_autolinks(&text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].url, "http://[::1]:8080");
    }

    #[test]
    fn long_tokens_do_not_hide_links_or_create_embedded_hosts() {
        let text = format!(
            "{}localhost:1234 {}.0.0.1:9000 查看localhost:8080，https://example.org/ 后接[::1]:4173",
            "a".repeat(16_384),
            "7".repeat(16_384)
        );
        let found = find_autolinks(&text);
        let labels: Vec<_> = found.iter().map(|link| &text[link.range.clone()]).collect();
        assert_eq!(
            labels,
            ["localhost:8080", "https://example.org/", "[::1]:4173"]
        );
    }

    #[test]
    fn trims_only_unmatched_closers_and_preserves_bare_suffix_punctuation() {
        let extra = ")]}.".repeat(2_048);
        let text = format!(
            "https://example.org/(x)[y]{{z}}{extra} localhost:8080/(a)[b]{{c}}{extra} www.example.org/x_*~ localhost:80/x_*~"
        );
        let found = find_autolinks(&text);
        let labels: Vec<_> = found.iter().map(|link| &text[link.range.clone()]).collect();
        assert_eq!(
            labels,
            [
                "https://example.org/(x)[y]{z}",
                "localhost:8080/(a)[b]{c}",
                "www.example.org/x",
                "localhost:80/x_*~"
            ]
        );
    }

    #[test]
    fn rejects_invalid_bare_host_patterns() {
        assert!(find_bare_host_links("v1.2.3.4:8080").is_empty());
        assert!(find_bare_host_links("ws://localhost:3000").is_empty());
        assert!(find_bare_host_links("127.0.0.1:8080:80").is_empty());
        assert!(find_bare_host_links("127.0.0.1:8000-8010").is_empty());
        assert!(find_bare_host_links("999.0.0.1:80").is_empty());
        assert!(find_bare_host_links("user@localhost:3000").is_empty());
        assert_eq!(
            bare_host_url("app.localhost:5173/test"),
            Some("http://app.localhost:5173/test".to_string())
        );
    }

    #[test]
    fn parses_inline_code_web_urls_strictly() {
        assert_eq!(
            parse_inline_code_web_url("https://artex.ariember.com/api/health"),
            Some("https://artex.ariember.com/api/health".to_string())
        );
        assert_eq!(
            parse_inline_code_web_url("localhost:3000/status"),
            Some("http://localhost:3000/status".to_string())
        );
        assert_eq!(parse_inline_code_web_url("curl https://example.com"), None);
        assert_eq!(
            parse_inline_code_web_url("http://user:pass@example.com"),
            None
        );
        assert_eq!(parse_inline_code_web_url("http://127.1:8080"), None);
        assert_eq!(parse_inline_code_web_url("artex-artex-1"), None);
        assert_eq!(parse_inline_code_web_url("HTTP 200"), None);
    }

    #[test]
    fn normalizes_ipv6_and_local_classification() {
        assert_eq!(
            normalize_markdown_link_url("http://%5B::1%5D:4173/path"),
            "http://[::1]:4173/path"
        );
        assert_eq!(
            normalize_markdown_link_url("localhost:3000"),
            "http://localhost:3000/"
        );
        assert!(is_web_url("https://artex.ariember.com/"));
        assert!(!is_web_url("docs/arch.png"));
        for url in [
            "http://localhost:3000/",
            "http://app.localhost:5173/",
            "http://127.0.0.1:8080",
            "http://[::1]:4173/",
            "http://0.0.0.0:8080",
        ] {
            assert_eq!(WebHost::parse(url), Some(WebHost::Local));
        }
        assert_eq!(
            WebHost::parse("https://artex.ariember.com/"),
            Some(WebHost::Remote)
        );
        assert_eq!(WebHost::parse("file:///tmp/test.txt"), None);
    }
}
