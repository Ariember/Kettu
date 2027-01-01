//! Conservative sensitive-content detector for cold plain-text drafts.
//!
//! Forms a strict superset of `isSensitiveText()` in
//! `native/desktop/preview/live-drafts.ts` (`redactLogText(text) !== text ||
//! EXTRA_SENSITIVE_RE.test(text)`), including all token shapes, header/key-value
//! secret patterns from `src/shared/log/redact.ts`, and user home-directory path
//! forms (plain, backslash-escaped, Windows forward-slash, and percent-encoded).
//!
//! Any match delegates to `Err("needs_host")` before writing so Node runs exact
//! redaction and anti-resurrection logic without ever leaking secrets to disk.

use std::sync::OnceLock;

use regex::Regex;

struct SensitivePatterns {
    token_or_key: Regex,
    url_password: Regex,
    named_secret_kv: Regex,
    bounded_quoted_kv: Regex,
    bounded_assigned_kv: Regex,
    bounded_header_kv: Regex,
}

fn patterns() -> &'static SensitivePatterns {
    static PATTERNS: OnceLock<SensitivePatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| SensitivePatterns {
        // Covers PRIVATE_KEY, BEARER/BASIC, EXTRA_SENSITIVE_RE (sk-, gh*_, github_pat_,
        // xox*-, AKIA/ASIA, Authorization: Bearer), AUTH_HEADER_KEY, COOKIE_HEADER_KEY.
        token_or_key: Regex::new(concat!(
            r"(?i)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----",
            r"|(?i)\b(?:bearer|basic)\s+\S",
            r"|(?i)\b(?:proxy[_ -]?)?authorization\b(?:\\.|[",
            "\"'",
            r"])?\s*[:=]",
            r"|(?i)(?:set[_ -]?cookie|cookies?)\b(?:\\.|[",
            "\"'",
            r"])?\s*[:=]",
            r"|\bsk-[A-Za-z0-9_-]{16,}",
            r"|\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})",
            r"|\bxox[baprs]-[A-Za-z0-9-]{10,}\b",
            r"|\b(?:AKIA|ASIA)[0-9A-Z]{16}\b",
        ))
        .expect("valid token_or_key regex"),
        url_password: Regex::new(r#"(?i)[a-z][a-z0-9+.-]{0,31}://[^\s:/@"']+:[^\s@/"']+@"#)
            .expect("valid url_password regex"),
        // Superset of NAMED_SECRET_WORD + suffix + quote + `:`/`=` in redact.ts.
        named_secret_kv: Regex::new(concat!(
            r"(?i)(?:api[_ -]?key|secret|token|passw(?:or)?d|pwd",
            r"|pass[_ -]?(?:phrase|code)|credential",
            r"|(?:private|access|session|signing|(?:en|de)cryption|master|ssh)[_ -]?key",
            r"|cookie|bearer|auth[_ -]?(?:key|header))",
            r"[A-Za-z0-9_.-]*(?:\\.|[",
            "\"'",
            r"])?\s*[:=]",
        ))
        .expect("valid named_secret_kv regex"),
        // Supersets of BOUNDED_AUTH_KEY, BOUNDED_SESSION_KEY, BOUNDED_PASS_KEY in redact.ts.
        bounded_quoted_kv: Regex::new(concat!(
            r"(?i)(?:\\.|[",
            "\"'",
            r"])(?:[A-Za-z0-9_-]+[_ -])?(?:auth|session|pass)(?:\\.|[",
            "\"'",
            r"])\s*[:=]",
        ))
        .expect("valid bounded_quoted_kv regex"),
        bounded_assigned_kv: Regex::new(
            r"(?i)\b(?:[A-Za-z0-9_-]+[_-])?(?:auth|session|pass)\b[ \t]*=",
        )
        .expect("valid bounded_assigned_kv regex"),
        bounded_header_kv: Regex::new(
            r"(?im)^[ \t]*(?:[A-Za-z0-9_-]+[_-])?(?:auth|session|pass)\b[ \t]*:",
        )
        .expect("valid bounded_header_kv regex"),
    })
}

fn extra_sensitive_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----",
            r"|Authorization\s*:\s*Bearer\s+\S+",
            r"|\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|xox[baprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16})\b",
        ))
        .expect("valid extra_sensitive_re")
    })
}

/// Exact parity with `isSensitiveText()` in `native/desktop/preview/live-drafts.ts`
/// (`redactLogText(text) !== text || EXTRA_SENSITIVE_RE.test(text)`).
pub(crate) fn is_exact_sensitive(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    crate::desktop::files::redact_log_text(text) != text || extra_sensitive_re().is_match(text)
}

/// Returns `true` if `text` might be classified as sensitive by `live-drafts.ts`.
pub(crate) fn may_be_sensitive(text: &str) -> bool {
    let home = current_home_dir();
    may_be_sensitive_with_home(text, home.as_deref(), cfg!(windows))
}

pub(crate) fn may_be_sensitive_with_home(text: &str, home: Option<&str>, is_windows: bool) -> bool {
    if text.is_empty() {
        return false;
    }

    // JWT candidate (exact check in redact.ts guards on `.eyJ`).
    if text.contains(".eyJ") {
        return true;
    }

    let pat = patterns();
    if pat.token_or_key.is_match(text) {
        return true;
    }

    if text.contains("://") && text.contains('@') && pat.url_password.is_match(text) {
        return true;
    }

    if (text.contains(':') || text.contains('='))
        && (pat.named_secret_kv.is_match(text)
            || pat.bounded_quoted_kv.is_match(text)
            || pat.bounded_assigned_kv.is_match(text)
            || pat.bounded_header_kv.is_match(text))
    {
        return true;
    }

    if contains_home_path(text, home, is_windows) {
        return true;
    }

    false
}

fn current_home_dir() -> Option<String> {
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE")
            && !profile.is_empty()
        {
            return Some(profile);
        }
        if let (Ok(drive), Ok(path)) = (std::env::var("HOMEDRIVE"), std::env::var("HOMEPATH")) {
            let combined = format!("{drive}{path}");
            if !combined.is_empty() {
                return Some(combined);
            }
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            return Some(home);
        }
        None
    }
    #[cfg(not(windows))]
    {
        std::env::var("HOME").ok().filter(|s| !s.is_empty())
    }
}

fn contains_home_path(text: &str, home: Option<&str>, is_windows: bool) -> bool {
    let Some(raw_home) = home else {
        // When the process environment lacks a home variable, fail conservatively
        // on common home-directory path prefixes.
        let lower = text.to_ascii_lowercase();
        return lower.contains("/users/")
            || lower.contains("/home/")
            || lower.contains(":\\users\\")
            || lower.contains(":/users/")
            || lower.contains("%5cusers%5c")
            || lower.contains("%2fusers%2f")
            || lower.contains("%2fhome%2f");
    };

    let trimmed = raw_home.trim_end_matches(['/', '\\']);
    if trimmed.len() < 2 {
        return false;
    }

    let escaped = trimmed.replace('\\', "\\\\");
    let slashed = is_windows.then(|| trimmed.replace('\\', "/"));

    let check_haystack = |haystack: &str| -> bool {
        if contains_str(haystack, trimmed, is_windows)
            || contains_str(haystack, &escaped, is_windows)
        {
            return true;
        }
        if let Some(ref fwd) = slashed
            && contains_str(haystack, fwd, is_windows)
        {
            return true;
        }
        false
    };

    if check_haystack(text) {
        return true;
    }

    // Matches any `encodeURI` / `encodeURIComponent` encoding (any hex case)
    // produced by `homePatterns()` in `src/shared/log/redact.ts`.
    if text.contains('%') {
        let decoded = percent_decode_lossy(text);
        if check_haystack(&decoded) {
            return true;
        }
    }

    false
}

fn contains_str(haystack: &str, needle: &str, case_insensitive: bool) -> bool {
    if !case_insensitive {
        return haystack.contains(needle);
    }
    if haystack.len() < needle.len() {
        return false;
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
