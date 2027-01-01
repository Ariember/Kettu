//! Linear-time secret/path redaction and text normalization for panel replies.

use super::session::process_home;

pub(super) const REDACTED: &str = "<redacted>";

/// Matches `promptPrefix` in `native/desktop/preview/requests.ts`:
/// first 400 UTF-16 units -> collapse whitespace & trim -> first 160 UTF-16 units.
pub(super) fn prompt_prefix(text: &str) -> String {
    let head = truncate_utf16(text, 400);
    let mut collapsed = String::with_capacity(head.len().min(160));
    let mut in_space = false;
    for ch in head.chars() {
        if ch.is_whitespace() {
            if !collapsed.is_empty() {
                in_space = true;
            }
            continue;
        }
        if in_space {
            collapsed.push(' ');
            in_space = false;
        }
        collapsed.push(ch);
    }
    truncate_utf16(&collapsed, 160).to_owned()
}

/// Truncates `text` to at most `max_units` UTF-16 code units without splitting
/// a surrogate pair (matching JS `.slice(0, max).replace(/[\ud800-\udbff]$/u, '')`).
fn truncate_utf16(text: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    &text[..end]
}

/// Collapses whitespace, trims, and truncates to 200 chars with ellipsis.
pub(super) fn preview_200(text: &str) -> String {
    let mut out = String::new();
    let mut in_space = false;
    let mut count = 0usize;
    let mut truncated = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                in_space = true;
            }
            continue;
        }
        if in_space {
            if count >= 200 {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
            in_space = false;
        }
        if count >= 200 {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        out.push('\u{2026}');
    }
    out
}

/// Redacts common secret shapes and home-directory paths, then keeps up to 240
/// Unicode scalar values (matching `preview` in `native/desktop/preview/requests.ts`).
pub(super) fn preview_240(text: &str) -> String {
    let redacted = redact_log_text(text);
    redacted.chars().take(240).collect()
}

pub(super) fn redact_log_text(text: &str) -> String {
    redact_with_home(text, process_home().as_deref())
}

pub(super) fn redact_with_home(text: &str, home: Option<&str>) -> String {
    let mut s = redact_pem_blocks(text);
    s = redact_url_passwords(&s);
    s = redact_tokens(&s);
    if let Some(home) = home.filter(|h| h.len() >= 2) {
        s = redact_home_path(&s, home);
    }
    s
}

fn redact_pem_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("-----BEGIN ") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(header_end) = after.find("PRIVATE KEY-----") else {
            out.push_str("-----BEGIN ");
            rest = &after["-----BEGIN ".len()..];
            continue;
        };
        let label = &after["-----BEGIN ".len()..header_end];
        if !label
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ')
        {
            out.push_str("-----BEGIN ");
            rest = &after["-----BEGIN ".len()..];
            continue;
        }
        out.push_str(REDACTED);
        let body_start = header_end + "PRIVATE KEY-----".len();
        let body = &after[body_start..];
        if let Some(end_pos) = body.find("-----END ")
            && let Some(tail) = body[end_pos..].find("PRIVATE KEY-----")
        {
            rest = &body[end_pos + tail + "PRIVATE KEY-----".len()..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn redact_url_passwords(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut copied = 0usize;
    while i + 3 < bytes.len() {
        if &bytes[i..i + 3] == b"://" {
            let mut s = i;
            while s > copied && is_scheme_byte(bytes[s - 1]) {
                s -= 1;
            }
            if s < i && bytes[s].is_ascii_alphabetic() && i - s <= 32 {
                let auth_start = i + 3;
                let mut j = auth_start;
                let mut colon = None;
                let mut at = None;
                while j < bytes.len() {
                    let b = bytes[j];
                    if b.is_ascii_whitespace() || matches!(b, b'/' | b'"' | b'\'') {
                        break;
                    }
                    if b == b':' && colon.is_none() {
                        colon = Some(j);
                    } else if b == b'@' {
                        at = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let (Some(c), Some(a)) = (colon, at)
                    && c > auth_start
                    && a > c + 1
                {
                    out.push_str(&text[copied..=c]);
                    out.push_str(REDACTED);
                    out.push('@');
                    copied = a + 1;
                    i = a + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    out.push_str(&text[copied..]);
    out
}

fn redact_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut copied = 0usize;

    while i < bytes.len() {
        let prev_word = i > 0 && is_word_byte(bytes[i - 1]);
        if !prev_word {
            // Bearer / Basic credentials.
            if let Some(scheme_len) = match_auth_scheme(&bytes[i..]) {
                let after_scheme = i + scheme_len;
                let mut ws = after_scheme;
                while ws < bytes.len() && bytes[ws].is_ascii_whitespace() {
                    ws += 1;
                }
                if ws > after_scheme {
                    let mut tok_end = ws;
                    while tok_end < bytes.len() && is_bearer_token_byte(bytes[tok_end]) {
                        tok_end += 1;
                    }
                    if tok_end - ws >= 8 {
                        out.push_str(&text[copied..ws]);
                        out.push_str(REDACTED);
                        copied = tok_end;
                        i = tok_end;
                        continue;
                    }
                }
            }

            // OpenAI-style sk-... API keys.
            if bytes[i..].starts_with(b"sk-") {
                let mut end = i + 3;
                while end < bytes.len() && is_id_dash_byte(bytes[end]) {
                    end += 1;
                }
                if end - (i + 3) >= 16 {
                    out.push_str(&text[copied..i]);
                    out.push_str(REDACTED);
                    copied = end;
                    i = end;
                    continue;
                }
            }

            // GitHub tokens (gh[pousr]_... or github_pat_...).
            if let Some(prefix_len) = match_github_prefix(&bytes[i..]) {
                let mut end = i + prefix_len;
                let allow_underscore = prefix_len > 4;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || (allow_underscore && bytes[end] == b'_'))
                {
                    end += 1;
                }
                if end - (i + prefix_len) >= 20 {
                    out.push_str(&text[copied..i]);
                    out.push_str(REDACTED);
                    copied = end;
                    i = end;
                    continue;
                }
            }

            // AWS access key IDs (AKIA / ASIA + 16 uppercase alnum).
            if (bytes[i..].starts_with(b"AKIA") || bytes[i..].starts_with(b"ASIA"))
                && i + 20 <= bytes.len()
                && bytes[i + 4..i + 20]
                    .iter()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && (i + 20 == bytes.len() || !is_word_byte(bytes[i + 20]))
            {
                out.push_str(&text[copied..i]);
                out.push_str(REDACTED);
                copied = i + 20;
                i += 20;
                continue;
            }

            // JWTs (eyJ... . eyJ... . ...).
            if bytes[i..].starts_with(b"eyJ")
                && let Some(end) = match_jwt(&bytes[i..])
            {
                out.push_str(&text[copied..i]);
                out.push_str(REDACTED);
                copied = i + end;
                i += end;
                continue;
            }
        }
        i += 1;
    }

    out.push_str(&text[copied..]);
    out
}

fn redact_home_path(text: &str, home: &str) -> String {
    let trimmed = home.trim_end_matches(['/', '\\']);
    if trimmed.len() < 2 {
        return text.to_owned();
    }
    let mut variants = Vec::with_capacity(2);
    variants.push(trimmed.to_owned());
    let alt = if trimmed.contains('\\') {
        trimmed.replace('\\', "/")
    } else {
        trimmed.replace('/', "\\")
    };
    if alt != trimmed {
        variants.push(alt);
    }

    let mut current = text.to_owned();
    for needle in variants {
        if cfg!(windows) {
            current = replace_ascii_case_insensitive_path(&current, &needle);
        } else {
            current = replace_path_prefix(&current, &needle);
        }
    }
    current
}

fn replace_path_prefix(text: &str, needle: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(needle) {
        let after = pos + needle.len();
        let next = rest.as_bytes().get(after).copied();
        let boundary = next.is_none_or(|b| {
            matches!(
                b,
                b'/' | b'\\' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b')' | b']'
            )
        });
        if boundary {
            out.push_str(&rest[..pos]);
            out.push('~');
            rest = &rest[after..];
        } else {
            out.push_str(&rest[..after]);
            rest = &rest[after..];
        }
    }
    out.push_str(rest);
    out
}

fn replace_ascii_case_insensitive_path(text: &str, needle: &str) -> String {
    if !needle.is_ascii() {
        return replace_path_prefix(text, needle);
    }
    let needle_bytes = needle.as_bytes();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut copied = 0usize;
    while i + needle_bytes.len() <= bytes.len() {
        if bytes[i..i + needle_bytes.len()].eq_ignore_ascii_case(needle_bytes) {
            let after = i + needle_bytes.len();
            let boundary = bytes.get(after).copied().is_none_or(|b| {
                matches!(
                    b,
                    b'/' | b'\\' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b',' | b')' | b']'
                )
            });
            if boundary && text.is_char_boundary(i) && text.is_char_boundary(after) {
                out.push_str(&text[copied..i]);
                out.push('~');
                copied = after;
                i = after;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&text[copied..]);
    out
}

fn is_scheme_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_id_dash_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_bearer_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

fn match_auth_scheme(bytes: &[u8]) -> Option<usize> {
    if bytes.starts_with(b"Bearer") && bytes.get(6).is_some_and(u8::is_ascii_whitespace) {
        Some(6)
    } else if bytes.starts_with(b"Basic") && bytes.get(5).is_some_and(u8::is_ascii_whitespace) {
        Some(5)
    } else {
        None
    }
}

fn match_github_prefix(bytes: &[u8]) -> Option<usize> {
    if bytes.len() >= 4
        && bytes[0] == b'g'
        && bytes[1] == b'h'
        && matches!(bytes[2], b'p' | b'o' | b'u' | b's' | b'r')
        && bytes[3] == b'_'
    {
        return Some(4);
    }
    if bytes.starts_with(b"github_pat_") {
        return Some(11);
    }
    None
}

fn match_jwt(bytes: &[u8]) -> Option<usize> {
    let mut i = 3usize;
    while i < bytes.len() && i <= 2051 && is_id_dash_byte(bytes[i]) {
        i += 1;
    }
    if i - 3 < 8 || bytes.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    if !bytes[i..].starts_with(b"eyJ") {
        return None;
    }
    let p2_start = i + 3;
    i = p2_start;
    while i < bytes.len() && is_id_dash_byte(bytes[i]) {
        i += 1;
    }
    if i - p2_start < 8 || bytes.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    let sig_start = i;
    while i < bytes.len() && is_id_dash_byte(bytes[i]) {
        i += 1;
    }
    (i - sig_start >= 8).then_some(i)
}
