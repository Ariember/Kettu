//! Exact sensitive-content detector for composer drafts, matching
//! `isSensitiveText()` in `native/desktop/preview/live-drafts.ts`
//! (`redactLogText(text) !== text || EXTRA_SENSITIVE_RE.test(text)`), including
//! percent-encoded user home-directory path forms from `src/shared/log/redact.ts`.

use std::sync::OnceLock;

use regex::Regex;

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

/// Exact parity with `isSensitiveText()` in `native/desktop/preview/live-drafts.ts`.
pub(crate) fn is_sensitive_text(text: &str) -> bool {
    let home = current_home_dir();
    is_sensitive_text_with_home(text, home.as_deref(), cfg!(windows))
}

pub(crate) fn is_sensitive_text_with_home(
    text: &str,
    home: Option<&str>,
    is_windows: bool,
) -> bool {
    if text.is_empty() {
        return false;
    }
    if crate::desktop::files::redact_log_text(text) != text || extra_sensitive_re().is_match(text) {
        return true;
    }
    contains_home_path(text, home, is_windows)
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
        return false;
    };

    let trimmed = raw_home.trim_end_matches(['/', '\\']);
    if trimmed.len() < 2 {
        return false;
    }

    let escaped = trimmed.replace('\\', "\\\\");
    let slashed = is_windows.then(|| trimmed.replace('\\', "/"));

    let check_haystack = |haystack: &str| -> bool {
        if contains_home_segment(haystack, trimmed, is_windows)
            || contains_home_segment(haystack, &escaped, is_windows)
        {
            return true;
        }
        if let Some(ref fwd) = slashed
            && contains_home_segment(haystack, fwd, is_windows)
        {
            return true;
        }
        false
    };

    if check_haystack(text) {
        return true;
    }

    if text.contains('%') {
        let decoded = percent_decode_lossy(text);
        if check_haystack(&decoded) {
            return true;
        }
    }

    false
}

fn contains_home_segment(haystack: &str, needle: &str, case_insensitive: bool) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    let hay_lower = case_insensitive.then(|| haystack.to_lowercase());
    let needle_lower = case_insensitive.then(|| needle.to_lowercase());
    let hay = hay_lower.as_deref().unwrap_or(haystack);
    let pat = needle_lower.as_deref().unwrap_or(needle);
    let bytes = hay.as_bytes();
    let mut search = 0usize;
    while let Some(rel) = hay[search..].find(pat) {
        let start = search + rel;
        let end = start + pat.len();
        let boundary_after = bytes.get(end).is_none_or(|&b| {
            b.is_ascii_whitespace()
                || matches!(
                    b,
                    b'\\' | b'/' | b'"' | b'\'' | b':' | b';' | b',' | b')' | b']' | b'}'
                )
        });
        if boundary_after {
            return true;
        }
        let step = hay[start..].chars().next().map_or(1, char::len_utf8);
        search = start + step;
    }
    false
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
