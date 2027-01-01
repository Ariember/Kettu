//! Secret/home-folder redaction, line sanitization, UTF-16 clipping, and SHA-256
//! message anchors matching `src/shared/log/redact.ts`, `native/desktop/preview/live-search.ts`,
//! and `native/desktop/preview/protocol.ts`.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use sha2::{Digest, Sha256};

use super::fold::{is_js_whitespace, slice_utf16, trim_js, utf16_len};

pub(super) const REDACTED: &str = "<redacted>";
const MAX_ARRAY_DEPTH: usize = 16;
const MAX_SPACED_KEYWORD_PREFIX: usize = 10;
const MAX_NON_SECRET_SUFFIX_LEN: usize = 20;
const MAX_ENTRY_ID_UNITS: usize = 256;
const MAX_ID_UNITS: usize = 64;

struct Patterns {
    private_key: Regex,
    bearer: Regex,
    auth_header_key: Regex,
    cookie_header_key: Regex,
    api_key: Regex,
    github_token: Regex,
    aws_key: Regex,
    jwt: Regex,
    url_password: Regex,
    named_secret_word: Regex,
    non_secret_key_suffix: Regex,
    plain_value: Regex,
    plain_value_non_numeric: Regex,
    numeric_value: Regex,
    bearer_prefix: Regex,
    json_primitive: Regex,
    bounded_auth_quoted: Regex,
    bounded_auth_plain: Regex,
    bounded_session_quoted: Regex,
    bounded_session_plain: Regex,
    bounded_pass_quoted: Regex,
    bounded_pass_plain: Regex,
    archive_secret_label: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        private_key: Regex::new(
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)",
        )
        .unwrap(),
        bearer: Regex::new(r"\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}").unwrap(),
        auth_header_key: Regex::new(r#"(?i)\b(?:proxy[_ -]?)?authorization\b(\\"|["'])?\s*[:=]\s*"#)
            .unwrap(),
        cookie_header_key: Regex::new(r#"(?i)(?:set[_ -]?cookie|cookies?)\b(\\"|["'])?\s*([:=])\s*"#)
            .unwrap(),
        api_key: Regex::new(r"\bsk-[A-Za-z0-9_-]{16,}").unwrap(),
        github_token: Regex::new(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})")
            .unwrap(),
        aws_key: Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").unwrap(),
        jwt: Regex::new(r"\beyJ[A-Za-z0-9_-]{8,2048}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}")
            .unwrap(),
        url_password: Regex::new(r#"(?i)\b([a-z][a-z0-9+.-]{0,31}://[^\s:/@"']+:)[^\s@/"']+@"#)
            .unwrap(),
        named_secret_word: Regex::new(
            r"(?i)(?:api[_ -]?key|secret|token|passw(?:or)?d|pwd|pass[_ -]?(?:phrase|code)|credential|(?:private|access|session|signing|(?:en|de)cryption|master|ssh)[_ -]?key|cookie|bearer|auth[_ -]?(?:key|header))",
        )
        .unwrap(),
        non_secret_key_suffix: Regex::new(
            r"(?i)^(?:[_.-]?(?:(?:file[_.-]?)?paths?|files?|file[_.-]?names?|dirs?|directory|folders?|locations?|fingerprints?))$",
        )
        .unwrap(),
        plain_value: Regex::new(r"(?i)^(?:\d+(?:\.\d+)?|true|false|null|undefined|none|\*+|<redacted>)$")
            .unwrap(),
        plain_value_non_numeric: Regex::new(
            r"(?i)^(?:true|false|null|undefined|none|\*+|<redacted>)$",
        )
        .unwrap(),
        numeric_value: Regex::new(r"^-?\d+(?:\.\d+)?$").unwrap(),
        bearer_prefix: Regex::new(r"(?is)^(Bearer|Basic)(\s+)(.+)$").unwrap(),
        json_primitive: Regex::new(r"^(?:true|false|null|undefined|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)")
            .unwrap(),
        bounded_auth_quoted: Regex::new(
            r#"(?i)(\\"|["'])(?:(?:x(?:-[A-Za-z0-9_]+)*|proxy|basic|http|api|client|user|custom)[_ -])?auth(\\"|["'])\s*[:=]\s*"#,
        )
        .unwrap(),
        bounded_auth_plain: Regex::new(
            r"(?im)(?:^|[ \t]|[^A-Za-z0-9_./-])((?:(?:x(?:-[A-Za-z0-9_]+)*|proxy|basic|http|api|client|user|custom)[_-])?auth)\b[ \t]*([:=])[ \t]*",
        )
        .unwrap(),
        bounded_session_quoted: Regex::new(
            r#"(?i)(\\"|["'])(?:(?:x(?:-[A-Za-z0-9_]+)*|user|auth|web|app|http)[_ -])?session(\\"|["'])\s*[:=]\s*"#,
        )
        .unwrap(),
        bounded_session_plain: Regex::new(
            r"(?im)(?:^|[ \t]|[^A-Za-z0-9_./-])((?:(?:x(?:-[A-Za-z0-9_]+)*|user|auth|web|app|http)[_-])?session)\b[ \t]*([:=])[ \t]*",
        )
        .unwrap(),
        bounded_pass_quoted: Regex::new(r#"(?i)(\\"|["'])pass(\\"|["'])\s*[:=]\s*"#).unwrap(),
        bounded_pass_plain: Regex::new(
            r"(?im)(?:^|[ \t]|[^A-Za-z0-9_./-])(pass)\b[ \t]*([:=])[ \t]*",
        )
        .unwrap(),
        archive_secret_label: Regex::new(
            r"(?i)-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-|\b(?:bearer|basic)\s+[a-z0-9._~+/=-]{8,}|\bsk-[\w-]{12,}|(?:api[_-]?key|access[_-]?token|secret|password)\s*[:=]|\S*://\S+@",
        )
        .unwrap(),
    })
}

#[derive(Clone, Copy)]
enum UnquotedKind {
    Secret,
    Auth,
    CookieHeader,
}

struct ScannedValue<'a> {
    open: &'static str,
    inner: &'a str,
    close: &'static str,
    end: usize,
}

fn is_closing_delim(text: &str, index: usize) -> bool {
    let rest = &text[index..];
    let trimmed = rest.trim_start_matches(is_js_whitespace);
    trimmed.is_empty()
        || trimmed.starts_with(',')
        || trimmed.starts_with('}')
        || trimmed.starts_with(']')
}

fn scan_unquoted(text: &str, start: usize, kind: UnquotedKind) -> Option<usize> {
    let rest = &text[start..];
    let bytes = rest.as_bytes();
    match kind {
        UnquotedKind::Secret => {
            let mut end = 0usize;
            for (idx, ch) in rest.char_indices() {
                if is_js_whitespace(ch)
                    || matches!(ch, '"' | '\'' | '&' | ',' | ';' | '{' | '}' | '[' | ']')
                {
                    break;
                }
                end = idx + ch.len_utf8();
            }
            (end > 0).then_some(start + end)
        }
        UnquotedKind::Auth => {
            let mut end = 0usize;
            for (idx, ch) in rest.char_indices() {
                if is_js_whitespace(ch)
                    || matches!(ch, '"' | '\'' | ',' | ';' | '{' | '}' | '[' | ']')
                {
                    break;
                }
                end = idx + ch.len_utf8();
            }
            (end > 0).then_some(start + end)
        }
        UnquotedKind::CookieHeader => {
            let mut i = 0usize;
            while i < bytes.len() {
                let b = bytes[i];
                if b == b'\\' {
                    if i + 1 < bytes.len() && matches!(bytes[i + 1], b'\\' | b'"' | b'\'') {
                        break;
                    }
                    i += 1;
                    continue;
                }
                if matches!(b, b'\r' | b'\n' | b'"' | b'\'' | b'{' | b'}' | b'[' | b']') {
                    break;
                }
                i += 1;
            }
            (i > 0).then_some(start + i)
        }
    }
}

fn scan_value<'a>(
    text: &'a str,
    start: usize,
    key_quoted: bool,
    kind: UnquotedKind,
) -> Option<ScannedValue<'a>> {
    if start >= text.len() {
        return None;
    }
    let bytes = text.as_bytes();
    if text[start..].starts_with("\\\"") {
        if !key_quoted && is_closing_delim(text, start + 2) {
            return None;
        }
        let mut i = start + 2;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\r' || b == b'\n' || b == b'"' {
                break;
            }
            if b == b'\\' {
                let next = bytes.get(i + 1).copied();
                if next == Some(b'"') {
                    return Some(ScannedValue {
                        open: "\\\"",
                        inner: &text[start + 2..i],
                        close: "\\\"",
                        end: i + 2,
                    });
                }
                if next == Some(b'\\') {
                    let third = bytes.get(i + 2).copied();
                    if third == Some(b'"') {
                        break;
                    }
                    if third == Some(b'\\')
                        && matches!(bytes.get(i + 3).copied(), Some(b'"' | b'\\'))
                    {
                        i += 4;
                        continue;
                    }
                    if let Some(t) = third
                        && !matches!(t, b'\\' | b'\r' | b'\n')
                    {
                        let ch_len = text[i + 2..].chars().next().map_or(1, char::len_utf8);
                        i += 2 + ch_len;
                        continue;
                    }
                    i += 2;
                    continue;
                }
                if let Some(n) = next
                    && !matches!(n, b'\r' | b'\n')
                {
                    let ch_len = text[i + 1..].chars().next().map_or(1, char::len_utf8);
                    i += 1 + ch_len;
                    continue;
                }
                break;
            }
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
        return Some(ScannedValue {
            open: "\\\"",
            inner: &text[start + 2..i],
            close: "",
            end: i,
        });
    }

    let first = bytes[start];
    if first == b'"' {
        if !key_quoted && is_closing_delim(text, start + 1) {
            return None;
        }
        let mut i = start + 1;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\r' || b == b'\n' {
                break;
            }
            if b == b'\\' {
                if let Some(&n) = bytes.get(i + 1)
                    && !matches!(n, b'\r' | b'\n')
                {
                    let ch_len = text[i + 1..].chars().next().map_or(1, char::len_utf8);
                    i += 1 + ch_len;
                    continue;
                }
                break;
            }
            if b == b'"' {
                return Some(ScannedValue {
                    open: "\"",
                    inner: &text[start + 1..i],
                    close: "\"",
                    end: i + 1,
                });
            }
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
        return Some(ScannedValue {
            open: "\"",
            inner: &text[start + 1..i],
            close: "",
            end: i,
        });
    }

    if first == b'\'' {
        if !key_quoted && is_closing_delim(text, start + 1) {
            return None;
        }
        let mut i = start + 1;
        let mut first_double = None;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\r' || b == b'\n' {
                break;
            }
            if b == b'\\' {
                if let Some(&n) = bytes.get(i + 1)
                    && !matches!(n, b'\r' | b'\n')
                {
                    let ch_len = text[i + 1..].chars().next().map_or(1, char::len_utf8);
                    i += 1 + ch_len;
                    continue;
                }
                break;
            }
            if b == b'\'' {
                return Some(ScannedValue {
                    open: "'",
                    inner: &text[start + 1..i],
                    close: "'",
                    end: i + 1,
                });
            }
            if b == b'"' && first_double.is_none() {
                first_double = Some(i);
            }
            i += text[i..].chars().next().map_or(1, char::len_utf8);
        }
        let end = first_double.unwrap_or(i);
        return Some(ScannedValue {
            open: "'",
            inner: &text[start + 1..end],
            close: "",
            end,
        });
    }

    let end = scan_unquoted(text, start, kind)?;
    Some(ScannedValue {
        open: "",
        inner: &text[start..end],
        close: "",
        end,
    })
}

fn format_redacted_value(
    scanned: &ScannedValue<'_>,
    preserve_bearer_scheme: bool,
    mask_numbers: bool,
) -> Option<String> {
    if scanned.inner.is_empty() {
        return None;
    }
    let p = patterns();
    let plain = if mask_numbers {
        &p.plain_value_non_numeric
    } else {
        &p.plain_value
    };
    if preserve_bearer_scheme {
        if scanned.open.is_empty() {
            let is_bearer_or_basic = {
                let low = scanned.inner.to_ascii_lowercase();
                low == "bearer"
                    || low == "basic"
                    || (low.starts_with("bearer")
                        && !scanned.inner.as_bytes()[6].is_ascii_alphanumeric()
                        && scanned.inner.as_bytes()[6] != b'_')
                    || (low.starts_with("basic")
                        && !scanned.inner.as_bytes()[5].is_ascii_alphanumeric()
                        && scanned.inner.as_bytes()[5] != b'_')
            };
            return (!is_bearer_or_basic && !plain.is_match(scanned.inner))
                .then(|| REDACTED.to_owned());
        }
        if let Some(caps) = p.bearer_prefix.captures(scanned.inner) {
            return Some(format!("{}{}{REDACTED}", &caps[1], &caps[2]));
        }
        return (!plain.is_match(scanned.inner)).then(|| REDACTED.to_owned());
    }
    (!plain.is_match(scanned.inner)).then(|| REDACTED.to_owned())
}

struct ArrayRedaction {
    replacement: String,
    end: usize,
    changed: bool,
    closed: bool,
}

fn match_json_primitive(text: &str, start: usize) -> Option<&str> {
    let rest = &text[start..];
    let m = patterns().json_primitive.find(rest)?;
    let after = &rest[m.end()..];
    let boundary_ok = after.is_empty()
        || after
            .chars()
            .next()
            .is_some_and(|ch| is_js_whitespace(ch) || ch == ',' || ch == ']')
        || after.starts_with("\\n")
        || after.starts_with("\\r")
        || after.starts_with("\\t");
    boundary_ok.then_some(m.as_str())
}

fn redact_array(
    text: &str,
    start: usize,
    escaped: bool,
    preserve_bearer_scheme: bool,
    depth: usize,
    mask_numbers: bool,
) -> Option<ArrayRedaction> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'[') || depth >= MAX_ARRAY_DEPTH {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::from("[");
    let mut changed = false;

    let skip_ws = |idx: &mut usize, buf: &mut String| {
        let ws_start = *idx;
        while *idx < bytes.len() {
            let b = bytes[*idx];
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                *idx += 1;
                continue;
            }
            if escaped
                && b == b'\\'
                && matches!(bytes.get(*idx + 1).copied(), Some(b'n' | b'r' | b't'))
            {
                *idx += 2;
                continue;
            }
            break;
        }
        if *idx > ws_start {
            buf.push_str(&text[ws_start..*idx]);
        }
    };

    skip_ws(&mut i, &mut out);
    if bytes.get(i) == Some(&b']') {
        return Some(ArrayRedaction {
            replacement: String::new(),
            end: i + 1,
            changed: false,
            closed: true,
        });
    }

    while i < bytes.len() {
        if bytes[i] == b'[' {
            let Some(nested) = redact_array(
                text,
                i,
                escaped,
                preserve_bearer_scheme,
                depth + 1,
                mask_numbers,
            ) else {
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i,
                    changed,
                    closed: false,
                });
            };
            if nested.changed {
                out.push_str(&nested.replacement);
                changed = true;
            } else {
                out.push_str(&text[i..nested.end]);
            }
            i = nested.end;
            if !nested.closed {
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i,
                    changed,
                    closed: false,
                });
            }
        } else if text[i..].starts_with("\\\"") || bytes[i] == b'"' || bytes[i] == b'\'' {
            let Some(scanned) = scan_value(text, i, true, UnquotedKind::Secret) else {
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i,
                    changed,
                    closed: false,
                });
            };
            if let Some(masked) =
                format_redacted_value(&scanned, preserve_bearer_scheme, mask_numbers)
                && masked != scanned.inner
            {
                out.push_str(scanned.open);
                out.push_str(&masked);
                out.push_str(scanned.close);
                changed = true;
            } else {
                out.push_str(&text[i..scanned.end]);
            }
            i = scanned.end;
            if scanned.close.is_empty() {
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i,
                    changed,
                    closed: false,
                });
            }
        } else {
            let Some(prim) = match_json_primitive(text, i) else {
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i,
                    changed,
                    closed: false,
                });
            };
            if mask_numbers && patterns().numeric_value.is_match(prim) {
                let quote = if escaped { "\\\"" } else { "\"" };
                out.push_str(quote);
                out.push_str(REDACTED);
                out.push_str(quote);
                changed = true;
            } else {
                out.push_str(prim);
            }
            i += prim.len();
        }

        skip_ws(&mut i, &mut out);
        if bytes.get(i) == Some(&b',') {
            out.push(',');
            i += 1;
            skip_ws(&mut i, &mut out);
            if bytes.get(i) == Some(&b']') {
                out.push(']');
                return Some(ArrayRedaction {
                    replacement: if changed { out } else { String::new() },
                    end: i + 1,
                    changed,
                    closed: true,
                });
            }
            continue;
        }
        if bytes.get(i) == Some(&b']') {
            out.push(']');
            return Some(ArrayRedaction {
                replacement: if changed { out } else { String::new() },
                end: i + 1,
                changed,
                closed: true,
            });
        }
        return Some(ArrayRedaction {
            replacement: if changed { out } else { String::new() },
            end: i,
            changed,
            closed: false,
        });
    }

    Some(ArrayRedaction {
        replacement: if changed { out } else { String::new() },
        end: i,
        changed,
        closed: false,
    })
}

fn apply_key_redaction(
    text: &str,
    key_end: usize,
    closing_quote: Option<&str>,
    kind: UnquotedKind,
    preserve_bearer_scheme: bool,
    mask_numbers: bool,
) -> Option<(Option<String>, usize)> {
    if text.as_bytes().get(key_end) == Some(&b'[') {
        let Some(arr) = redact_array(
            text,
            key_end,
            closing_quote == Some("\\\""),
            preserve_bearer_scheme,
            0,
            mask_numbers,
        ) else {
            return Some((None, key_end + 1));
        };
        return Some((arr.changed.then_some(arr.replacement), arr.end));
    }
    let scanned = scan_value(text, key_end, closing_quote.is_some(), kind)?;
    let Some(masked) = format_redacted_value(&scanned, preserve_bearer_scheme, mask_numbers) else {
        return Some((None, scanned.end));
    };
    if masked == scanned.inner {
        return Some((None, scanned.end));
    }
    if mask_numbers
        && scanned.open.is_empty()
        && let Some(quote) = closing_quote
    {
        return Some((Some(format!("{quote}{masked}{quote}")), scanned.end));
    }
    Some((
        Some(format!("{}{masked}{}", scanned.open, scanned.close)),
        scanned.end,
    ))
}

fn redact_cookie_values(text: &str) -> String {
    let re = &patterns().cookie_header_key;
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut search_from = 0usize;
    while let Some(caps) = re.captures_at(text, search_from) {
        let full = caps.get(0).unwrap();
        let key_end = full.end();
        let closing_quote = caps.get(1).map(|m| m.as_str());
        let sep = caps.get(2).map_or("=", |m| m.as_str());
        if text.as_bytes().get(key_end) == Some(&b'[') {
            if let Some(arr) = redact_array(
                text,
                key_end,
                closing_quote == Some("\\\""),
                false,
                0,
                false,
            ) {
                if arr.changed {
                    out.push_str(&text[cursor..key_end]);
                    out.push_str(&arr.replacement);
                    cursor = arr.end;
                }
                search_from = arr.end;
                continue;
            }
            search_from = key_end;
            continue;
        }
        let kind = if sep == ":" {
            UnquotedKind::CookieHeader
        } else {
            UnquotedKind::Secret
        };
        if closing_quote.is_none() && text[key_end..].starts_with(REDACTED) {
            let after = key_end + REDACTED.len();
            let boundary_ok = after >= text.len()
                || text[after..].chars().next().is_some_and(|ch| {
                    is_js_whitespace(ch) || matches!(ch, ',' | ';' | ')' | '}' | ']' | '"' | '\'')
                });
            if boundary_ok {
                search_from = after;
                continue;
            }
        }
        if let Some(scanned) = scan_value(text, key_end, closing_quote.is_some(), kind) {
            if !scanned.inner.is_empty() && !patterns().plain_value.is_match(scanned.inner) {
                out.push_str(&text[cursor..key_end]);
                out.push_str(scanned.open);
                out.push_str(REDACTED);
                out.push_str(scanned.close);
                cursor = scanned.end;
            }
            search_from = scanned.end;
        } else {
            search_from = key_end;
        }
    }
    if cursor == 0 {
        return text.to_owned();
    }
    out.push_str(&text[cursor..]);
    out
}

#[inline]
fn is_key_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

#[inline]
fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c | 0x0b)
}

fn is_word_or_camel_boundary(text: &str, index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let bytes = text.as_bytes();
    let prev = bytes[index - 1];
    let prev_lower = prev.is_ascii_lowercase();
    let prev_upper = prev.is_ascii_uppercase();
    if !prev_lower && !prev_upper {
        return true;
    }
    let first = bytes[index];
    let first_upper = first.is_ascii_uppercase();
    if prev_lower && first_upper {
        return true;
    }
    if prev_upper && first_upper {
        return bytes.get(index + 1).is_some_and(u8::is_ascii_lowercase);
    }
    false
}

fn redact_named_secret_values(text: &str) -> String {
    let p = patterns();
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut search_from = 0usize;
    while let Some(m) = p.named_secret_word.find_at(text, search_from) {
        let matched = m.as_str();
        if matched.len() >= 7
            && matched.as_bytes()[..7].eq_ignore_ascii_case(b"signing")
            && !is_word_or_camel_boundary(text, m.start())
        {
            search_from = m.end();
            continue;
        }
        let match_end = m.end();
        let mut i = match_end;
        while i < bytes.len() && is_key_char(bytes[i]) {
            i += 1;
        }
        let ident_end = i;

        let closing_quote = if text[i..].starts_with("\\\"") {
            i += 2;
            Some("\\\"")
        } else if bytes.get(i) == Some(&b'"') {
            i += 1;
            Some("\"")
        } else if bytes.get(i) == Some(&b'\'') {
            i += 1;
            Some("'")
        } else {
            None
        };
        while i < bytes.len() && is_ascii_ws(bytes[i]) {
            i += 1;
        }
        if !matches!(bytes.get(i).copied(), Some(b':' | b'=')) {
            search_from = if i - ident_end > 1 {
                i
            } else {
                match_end.max(ident_end.saturating_sub(MAX_SPACED_KEYWORD_PREFIX))
            };
            continue;
        }
        i += 1;
        while i < bytes.len() && is_ascii_ws(bytes[i]) {
            i += 1;
        }
        let key_end = i;

        let suffix_len = ident_end - match_end;
        if suffix_len > 0
            && suffix_len <= MAX_NON_SECRET_SUFFIX_LEN
            && p.non_secret_key_suffix
                .is_match(&text[match_end..ident_end])
        {
            search_from = key_end;
            continue;
        }

        let mask_numbers = suffix_len == 0 && is_pass_phrase_or_code(matched);
        let Some((replacement, end)) = apply_key_redaction(
            text,
            key_end,
            closing_quote,
            UnquotedKind::Secret,
            false,
            mask_numbers,
        ) else {
            search_from = key_end;
            continue;
        };
        if let Some(rep) = replacement {
            out.push_str(&text[cursor..key_end]);
            out.push_str(&rep);
            cursor = end;
        }
        search_from = end;
    }
    if cursor == 0 {
        return text.to_owned();
    }
    out.push_str(&text[cursor..]);
    out
}

fn is_pass_phrase_or_code(word: &str) -> bool {
    let low = word.to_ascii_lowercase();
    let Some(rest) = low.strip_prefix("pass") else {
        return false;
    };
    let tail = rest
        .strip_prefix('_')
        .or_else(|| rest.strip_prefix(' '))
        .or_else(|| rest.strip_prefix('-'))
        .unwrap_or(rest);
    tail == "phrase" || tail == "code"
}

fn redact_auth_header_keys(text: &str) -> String {
    let re = &patterns().auth_header_key;
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut search_from = 0usize;
    while let Some(caps) = re.captures_at(text, search_from) {
        let full = caps.get(0).unwrap();
        let key_end = full.end();
        let closing = caps.get(1).map(|m| m.as_str());
        if let Some((replacement, end)) =
            apply_key_redaction(text, key_end, closing, UnquotedKind::Auth, true, false)
        {
            if let Some(rep) = replacement {
                out.push_str(&text[cursor..key_end]);
                out.push_str(&rep);
                cursor = end;
            }
            search_from = end;
        } else {
            search_from = key_end;
        }
    }
    if cursor == 0 {
        return text.to_owned();
    }
    out.push_str(&text[cursor..]);
    out
}

fn is_line_start_ws(text: &str, mut idx: usize) -> bool {
    let bytes = text.as_bytes();
    while idx > 0 {
        let prev = bytes[idx - 1];
        if prev == b'\n' || prev == b'\r' {
            return true;
        }
        if prev == b' ' || prev == b'\t' {
            idx -= 1;
            continue;
        }
        return false;
    }
    true
}

fn is_disallowed_left_boundary(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-')
}

fn redact_bounded_key(
    text: &str,
    quoted_re: &Regex,
    plain_re: &Regex,
    kind: UnquotedKind,
    preserve_bearer: bool,
) -> String {
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut search_from = 0usize;
    let bytes = text.as_bytes();

    while search_from < text.len() {
        let next_q = quoted_re.captures_at(text, search_from);
        let next_p = plain_re.captures_at(text, search_from);

        let chosen = match (next_q, next_p) {
            (Some(qc), Some(pc)) => {
                let qm = qc.get(0).unwrap();
                let pm = pc.get(0).unwrap();
                if qm.start() <= pm.start() {
                    Some((true, qc))
                } else {
                    Some((false, pc))
                }
            }
            (Some(qc), None) => Some((true, qc)),
            (None, Some(pc)) => Some((false, pc)),
            (None, None) => None,
        };

        let Some((is_quoted, caps)) = chosen else {
            break;
        };
        let full = caps.get(0).unwrap();
        let key_end = full.end();

        if is_quoted {
            let open_q = caps.get(1).unwrap().as_str();
            let close_q = caps.get(2).unwrap().as_str();
            if open_q != close_q {
                search_from = full.start() + open_q.len();
                continue;
            }
            if let Some((replacement, end)) =
                apply_key_redaction(text, key_end, Some(open_q), kind, preserve_bearer, false)
            {
                if let Some(rep) = replacement {
                    out.push_str(&text[cursor..key_end]);
                    out.push_str(&rep);
                    cursor = end;
                }
                search_from = end;
            } else {
                search_from = key_end;
            }
        } else {
            let key_m = caps.get(1).unwrap();
            let sep = caps.get(2).unwrap().as_str();
            let key_start = key_m.start();
            let word_end = key_m.end();
            let right_ok = !matches!(bytes.get(word_end).copied(), Some(b'_' | b'.' | b'-'));
            let left_ok = if sep == "=" {
                key_start == 0 || !is_disallowed_left_boundary(bytes[key_start - 1])
            } else {
                is_line_start_ws(text, key_start)
            };
            if !left_ok || !right_ok {
                search_from = key_end;
                continue;
            }
            if let Some((replacement, end)) =
                apply_key_redaction(text, key_end, None, kind, preserve_bearer, false)
            {
                if let Some(rep) = replacement {
                    out.push_str(&text[cursor..key_end]);
                    out.push_str(&rep);
                    cursor = end;
                }
                search_from = end;
            } else {
                search_from = key_end;
            }
        }
    }

    if cursor == 0 {
        return text.to_owned();
    }
    out.push_str(&text[cursor..]);
    out
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn encode_uri(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b';' | b','
                    | b'/'
                    | b'?'
                    | b':'
                    | b'@'
                    | b'&'
                    | b'='
                    | b'+'
                    | b'$'
                    | b'-'
                    | b'_'
                    | b'.'
                    | b'!'
                    | b'~'
                    | b'*'
                    | b'\''
                    | b'('
                    | b')'
                    | b'#'
            );
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn is_plain_home_boundary(rest: &str) -> bool {
    let Some(ch) = rest.chars().next() else {
        return true;
    };
    is_js_whitespace(ch)
        || matches!(
            ch,
            '\\' | '/' | '"' | '\'' | ':' | ';' | ',' | ')' | ']' | '}'
        )
}

fn is_percent_home_boundary(rest: &str) -> bool {
    if rest.is_empty() {
        return true;
    }
    if rest.len() >= 3 && rest.as_bytes()[0] == b'%' {
        let hex = &rest[1..3];
        if hex.eq_ignore_ascii_case("2f") || hex.eq_ignore_ascii_case("5c") {
            return true;
        }
    }
    let ch = rest.chars().next().unwrap();
    is_js_whitespace(ch)
        || matches!(
            ch,
            '\\' | '/' | '"' | '\'' | ':' | ';' | ',' | ')' | ']' | '}' | '&' | '#' | '?'
        )
}

fn replace_whole_segment(
    text: &str,
    needle: &str,
    case_insensitive: bool,
    boundary: fn(&str) -> bool,
) -> String {
    if needle.is_empty() || text.len() < needle.len() {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut pos = 0usize;
    let haystack_lower = case_insensitive.then(|| text.to_lowercase());
    let needle_lower = case_insensitive.then(|| needle.to_lowercase());

    if !case_insensitive {
        while let Some(rel) = text[pos..].find(needle) {
            let start = pos + rel;
            let end = start + needle.len();
            if boundary(&text[end..]) {
                out.push_str(&text[cursor..start]);
                out.push('~');
                cursor = end;
                pos = end;
            } else {
                pos = start + text[start..].chars().next().map_or(1, char::len_utf8);
            }
        }
    } else {
        // Only apply direct lowercased byte indexing when byte lengths match per char (common paths).
        let hl = haystack_lower.as_deref().unwrap();
        let nl = needle_lower.as_deref().unwrap();
        if hl.len() == text.len() {
            while let Some(rel) = hl[pos..].find(nl) {
                let start = pos + rel;
                let end = start + nl.len();
                if text.is_char_boundary(start)
                    && text.is_char_boundary(end)
                    && boundary(&text[end..])
                {
                    out.push_str(&text[cursor..start]);
                    out.push('~');
                    cursor = end;
                    pos = end;
                } else {
                    pos = start + hl[start..].chars().next().map_or(1, char::len_utf8);
                }
            }
        } else {
            // Safe char-level fallback for paths with length-changing Unicode case folding.
            let needle_chars: Vec<char> = nl.chars().collect();
            let text_indices: Vec<(usize, char)> = text.char_indices().collect();
            let mut idx = 0usize;
            while idx < text_indices.len() {
                let start = text_indices[idx].0;
                let mut t_idx = idx;
                let mut matched = true;
                let mut n_pos = 0usize;
                while n_pos < needle_chars.len() {
                    if t_idx >= text_indices.len() {
                        matched = false;
                        break;
                    }
                    let lc: Vec<char> = text_indices[t_idx].1.to_lowercase().collect();
                    if n_pos + lc.len() > needle_chars.len()
                        || lc.as_slice() != &needle_chars[n_pos..n_pos + lc.len()]
                    {
                        matched = false;
                        break;
                    }
                    n_pos += lc.len();
                    t_idx += 1;
                }
                if matched {
                    let end = if t_idx < text_indices.len() {
                        text_indices[t_idx].0
                    } else {
                        text.len()
                    };
                    if boundary(&text[end..]) {
                        out.push_str(&text[cursor..start]);
                        out.push('~');
                        cursor = end;
                        idx = t_idx;
                        continue;
                    }
                }
                idx += 1;
            }
        }
    }

    if cursor == 0 {
        return text.to_owned();
    }
    out.push_str(&text[cursor..]);
    out
}

fn redact_home(text: &str, home: Option<&str>, is_windows: bool) -> String {
    let Some(raw_home) = home.filter(|h| h.len() >= 2) else {
        return text.to_owned();
    };
    let trimmed = raw_home.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return text.to_owned();
    }
    let mut plain_forms: Vec<String> = Vec::with_capacity(3);
    let mut seen = HashSet::new();
    for form in [
        trimmed.to_owned(),
        trimmed.replace('\\', "\\\\"),
        if is_windows {
            trimmed.replace('\\', "/")
        } else {
            String::new()
        },
    ] {
        if !form.is_empty() && seen.insert(form.clone()) {
            plain_forms.push(form);
        }
    }

    let mut out = text.to_owned();
    for form in &plain_forms {
        out = replace_whole_segment(&out, form, is_windows, is_plain_home_boundary);
    }

    let mut encoded_forms: Vec<String> = Vec::with_capacity(3);
    let mut seen_enc = HashSet::new();
    for form in [
        encode_uri_component(trimmed),
        encode_uri(trimmed),
        if is_windows {
            encode_uri(&trimmed.replace('\\', "/"))
        } else {
            String::new()
        },
    ] {
        if form.contains('%') && seen_enc.insert(form.clone()) {
            encoded_forms.push(form);
        }
    }
    for form in &encoded_forms {
        if is_windows {
            out = replace_whole_segment(&out, form, true, is_percent_home_boundary);
        } else {
            out = replace_percent_encoded_unix(&out, form);
        }
    }
    out
}

fn replace_percent_encoded_unix(text: &str, needle: &str) -> String {
    if needle.is_empty() || text.len() < needle.len() {
        return text.to_owned();
    }
    let nb = needle.as_bytes();
    let tb = text.as_bytes();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut pos = 0usize;
    while pos + nb.len() <= tb.len() {
        if !text.is_char_boundary(pos) {
            pos += 1;
            continue;
        }
        let mut matched = true;
        let mut i = 0usize;
        while i < nb.len() {
            if nb[i] == b'%' && i + 2 < nb.len() {
                if tb[pos + i] != b'%'
                    || !tb[pos + i + 1].eq_ignore_ascii_case(&nb[i + 1])
                    || !tb[pos + i + 2].eq_ignore_ascii_case(&nb[i + 2])
                {
                    matched = false;
                    break;
                }
                i += 3;
            } else {
                if tb[pos + i] != nb[i] {
                    matched = false;
                    break;
                }
                i += 1;
            }
        }
        if matched
            && text.is_char_boundary(pos + nb.len())
            && is_percent_home_boundary(&text[pos + nb.len()..])
        {
            out.push_str(&text[cursor..pos]);
            out.push('~');
            cursor = pos + nb.len();
            pos = cursor;
        } else {
            pos += text[pos..].chars().next().map_or(1, char::len_utf8);
        }
    }
    if cursor == 0 {
        return text.to_owned();
    }
    out.push_str(&text[cursor..]);
    out
}

pub(super) fn process_home_dir() -> Option<String> {
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return dir.into_string().ok();
        }
        if let (Some(drive), Some(path)) = (
            std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
            std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
        ) {
            let mut full = drive;
            full.push(path);
            return full.into_string().ok();
        }
        None
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .and_then(|v| v.into_string().ok())
    }
}

/// Masks secrets and the user's home folder matching `redactLogText` in `@shared/log/process-log`.
pub(super) fn redact_log_text(text: &str) -> String {
    let home = process_home_dir();
    redact_log_text_with_home(text, home.as_deref(), cfg!(windows))
}

pub(super) fn redact_log_text_with_home(
    text: &str,
    home: Option<&str>,
    is_windows: bool,
) -> String {
    let p = patterns();
    let mut out = p.private_key.replace_all(text, REDACTED).into_owned();
    out = p
        .bearer
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            format!("{} {REDACTED}", &caps[1])
        })
        .into_owned();
    out = redact_auth_header_keys(&out);
    out = redact_cookie_values(&out);
    out = p.api_key.replace_all(&out, REDACTED).into_owned();
    out = p.github_token.replace_all(&out, REDACTED).into_owned();
    out = p.aws_key.replace_all(&out, REDACTED).into_owned();
    if out.contains(".eyJ") {
        out = p.jwt.replace_all(&out, REDACTED).into_owned();
    }
    if out.contains("://") && out.contains('@') {
        out = p
            .url_password
            .replace_all(&out, |caps: &regex::Captures<'_>| {
                format!("{}{REDACTED}@", &caps[1])
            })
            .into_owned();
    }
    out = redact_named_secret_values(&out);
    out = redact_bounded_key(
        &out,
        &p.bounded_auth_quoted,
        &p.bounded_auth_plain,
        UnquotedKind::Auth,
        true,
    );
    out = redact_bounded_key(
        &out,
        &p.bounded_session_quoted,
        &p.bounded_session_plain,
        UnquotedKind::Secret,
        false,
    );
    out = redact_bounded_key(
        &out,
        &p.bounded_pass_quoted,
        &p.bounded_pass_plain,
        UnquotedKind::Secret,
        false,
    );
    redact_home(&out, home, is_windows)
}

#[inline]
fn is_bidi_or_scrubbed_ws(ch: char) -> bool {
    is_js_whitespace(ch)
        || ch.is_control()
        || ('\u{202A}'..='\u{202E}').contains(&ch)
        || ('\u{2066}'..='\u{2069}').contains(&ch)
}

/// Redacts secrets, replaces runs of whitespace/control/bidi chars with a single space, and trims.
pub(super) fn sanitize_line_with_home(value: &str, home: Option<&str>) -> String {
    let redacted = redact_log_text_with_home(value, home, cfg!(windows));
    let mut out = String::with_capacity(redacted.len());
    let mut in_space = false;
    let mut wrote_any = false;
    for ch in redacted.chars() {
        if is_bidi_or_scrubbed_ws(ch) {
            if wrote_any {
                in_space = true;
            }
        } else {
            if in_space {
                out.push(' ');
                in_space = false;
            }
            out.push(ch);
            wrote_any = true;
        }
    }
    out
}

/// Clips `text` to at most `max_units` UTF-16 code units, appending `…` when clipped,
/// never splitting a surrogate pair.
pub(super) fn clip_line(text: &str, max_units: usize) -> String {
    if utf16_len(text) <= max_units {
        return text.to_owned();
    }
    if max_units == 0 {
        return String::new();
    }
    let prefix = slice_utf16(text, max_units - 1);
    let mut out = String::with_capacity(prefix.len() + 3);
    out.push_str(prefix);
    out.push('\u{2026}');
    out
}

/// Redacts, normalizes to single line, and clips to `max_units` UTF-16 units.
pub(super) fn safe_line(value: &str, max_units: usize) -> String {
    let home = process_home_dir();
    safe_line_with_home(value, max_units, home.as_deref())
}

pub(super) fn safe_line_with_home(value: &str, max_units: usize, home: Option<&str>) -> String {
    let cleaned = sanitize_line_with_home(value, home);
    if cleaned.is_empty() {
        return String::new();
    }
    clip_line(&cleaned, max_units)
}

/// Sanitizes an archive display label matching `cleanLabel` in `live-admin-archives.ts`:
/// rejects secret patterns completely (returning empty string), collapses whitespace/control/bidi
/// runs to single spaces, and caps at 256 Unicode scalar values.
pub(super) fn clean_archive_label(value: &str) -> String {
    if value.is_empty() || patterns().archive_secret_label.is_match(value) {
        return String::new();
    }
    let mut out = String::with_capacity(value.len().min(256));
    let mut count = 0usize;
    let mut in_space = false;
    let mut wrote_any = false;
    for ch in value.chars() {
        if is_bidi_or_scrubbed_ws(ch) {
            if wrote_any {
                in_space = true;
            }
            continue;
        }
        if in_space {
            if count >= 256 {
                break;
            }
            out.push(' ');
            count += 1;
            in_space = false;
        }
        if count >= 256 {
            break;
        }
        out.push(ch);
        count += 1;
        wrote_any = true;
    }
    out
}

/// Rejects direct secret labels like `cleanLabel` and additionally masks home directories and
/// remaining token patterns so archive metadata never leaks secrets or usernames.
pub(super) fn clean_archive_metadata(value: &str, home: Option<&str>) -> String {
    let first = clean_archive_label(value);
    if first.is_empty() {
        return String::new();
    }
    let redacted = redact_log_text_with_home(&first, home, cfg!(windows));
    clean_archive_label(&redacted)
}

/// Extracts a safe leaf directory name for archive `projectName` without exposing parent folders.
pub(super) fn archive_project_label(raw_path: &str, home: Option<&str>) -> String {
    let Some(leaf) = raw_path.split(['\\', '/']).rfind(|part| !part.is_empty()) else {
        return String::new();
    };
    clean_archive_metadata(leaf, home)
}

/// Validates a resource ID matching `safeId` in `native/desktop/preview/live-search.ts`.
pub(super) fn safe_id(value: &str) -> Option<String> {
    let id = trim_js(value);
    if id.is_empty()
        || utf16_len(id) > MAX_ID_UNITS
        || id.chars().any(is_bidi_or_scrubbed_ws)
        || redact_log_text(id) != id
    {
        return None;
    }
    Some(id.to_owned())
}

/// Validates an entry or session ID matching `parseEntryId` in `native/desktop/preview/protocol.ts`.
pub(super) fn parse_entry_id(value: &str) -> Option<&str> {
    if utf16_len(value) <= MAX_ENTRY_ID_UNITS
        && !trim_js(value).is_empty()
        && !value.chars().any(char::is_control)
    {
        Some(value)
    } else {
        None
    }
}

/// Extracts the sanitized leaf directory name from a Windows or POSIX path.
pub(super) fn folder_basename(raw_path: &str, max_units: usize) -> Option<String> {
    let leaf = raw_path.split(['\\', '/']).rfind(|part| !part.is_empty())?;
    let clean = safe_line(leaf, max_units);
    (!clean.is_empty()).then_some(clean)
}

/// Computes the opaque SHA-256 message anchor matching `messageAnchor(sessionId, entryId)`.
pub(super) fn message_anchor(session_id: &str, entry_id: &str) -> String {
    let payload = serde_json::to_string(&(session_id, entry_id))
        .expect("serializing string tuple cannot fail");
    let digest = Sha256::digest(payload.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in &digest[..] {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
