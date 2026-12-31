//! Log, failure message, OID, and label sanitization mirroring `live-worktrees.ts`.
//!
//! Shares `crate::desktop::files::redact_log_text` and layers defense-in-depth
//! redaction patterns for setup command output and git errors.

use std::sync::OnceLock;

use regex::Regex;

use crate::desktop::files::redact_log_text;

struct SanitizePatterns {
    ansi_osc: Regex,
    ansi_csi: Regex,
    control: Regex,
    pem_key: Regex,
    git_extraheader: Regex,
    auth_header: Regex,
    extra_token: Regex,
    env_secret: Regex,
    flag_secret: Regex,
    query_secret: Regex,
    cookie_header: Regex,
    generic_url_pass: Regex,
}

fn patterns() -> &'static SanitizePatterns {
    static PATTERNS: OnceLock<SanitizePatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| SanitizePatterns {
        ansi_osc: Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap(),
        ansi_csi: Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap(),
        control: Regex::new(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]").unwrap(),
        pem_key: Regex::new(
            r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?-----END [A-Z0-9 ]*PRIVATE KEY-----",
        )
        .unwrap(),
        git_extraheader: Regex::new(
            r"(?i)\b(http\.extraheader\s*=\s*(?:authorization\s*:\s*(?:basic|bearer|token)\s+)?)[^\r\n]+",
        )
        .unwrap(),
        auth_header: Regex::new(
            r#"(?i)\b(authorization\s*[:=]\s*(?:basic|bearer|token)\s+)[^\s'",;\r\n]+"#,
        )
        .unwrap(),
        extra_token: Regex::new(
            r"\b(?:npm_[A-Za-z0-9]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{12,}|xox[baprs]-[A-Za-z0-9-]{16,}|AIza[0-9A-Za-z_-]{30,}|AKIA[0-9A-Z]{16})\b",
        )
        .unwrap(),
        env_secret: Regex::new(
            r#"(?im)(^|[\s;])((?:export\s+)?[A-Z0-9_]*(?:TOKEN|SECRET|PASSWORD|PASSWD|API_KEY|ACCESS_KEY|PRIVATE_KEY|AUTH|COOKIE|DATABASE_URL|DSN|CREDENTIAL)[A-Z0-9_]*=)("[^"\n]*"|'[^'\n]*'|[^\s"'`;]+)"#,
        )
        .unwrap(),
        flag_secret: Regex::new(
            r#"(?i)(--(?:token|password|passwd|secret|api-key|auth|header)(?:=|\s+))("[^"\n]*"|'[^'\n]*'|[^\s"'`]+)"#,
        )
        .unwrap(),
        query_secret: Regex::new(
            r#"(?i)([?&](?:token|access_token|api_key|apikey|key|secret|password|sig|signature|x-amz-signature|x-amz-security-token)=)([^&#\s"']+)"#,
        )
        .unwrap(),
        cookie_header: Regex::new(r"(?i)(\b(?:set-)?cookie\s*:\s*)([^\r\n]+)").unwrap(),
        generic_url_pass: Regex::new(r#"(?i)\b([a-z][a-z0-9+.-]*://)([^\s/"'<>]+)(@[^\s/"'<>]+)"#)
            .unwrap(),
    })
}

pub(super) fn safe_oid(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    let len = trimmed.len();
    ((7..=64).contains(&len) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| trimmed.to_owned())
}

fn slice_u16_safe(text: &str, max_u16: usize, keep_tail: bool) -> (String, bool) {
    let total = super::paths::utf16_len(text);
    if total <= max_u16 {
        return (text.to_owned(), false);
    }
    if max_u16 == 0 {
        return (String::new(), true);
    }
    if keep_tail {
        let mut used = 0usize;
        let mut start_byte = text.len();
        for (byte_idx, ch) in text.char_indices().rev() {
            let w = ch.len_utf16();
            if used + w > max_u16 {
                break;
            }
            used += w;
            start_byte = byte_idx;
        }
        (text[start_byte..].to_owned(), true)
    } else {
        let mut used = 0usize;
        let mut end_byte = 0usize;
        for (byte_idx, ch) in text.char_indices() {
            let w = ch.len_utf16();
            if used + w > max_u16 {
                break;
            }
            used += w;
            end_byte = byte_idx + ch.len_utf8();
        }
        (text[..end_byte].to_owned(), true)
    }
}

pub(super) fn sanitize_worktree_text(
    raw: &str,
    max_chars: usize,
    max_lines: usize,
    keep_tail: bool,
) -> (String, bool) {
    let pat = patterns();
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let no_osc = pat.ansi_osc.replace_all(&normalized, "");
    let no_csi = pat.ansi_csi.replace_all(&no_osc, "");
    let no_ctrl = pat.control.replace_all(&no_csi, "");

    let mut clean = redact_log_text(&no_ctrl);
    clean = pat
        .pem_key
        .replace_all(&clean, "<redacted-private-key>")
        .into_owned();
    clean = pat
        .git_extraheader
        .replace_all(&clean, "${1}<redacted>")
        .into_owned();
    clean = pat
        .auth_header
        .replace_all(&clean, "${1}<redacted>")
        .into_owned();
    clean = pat
        .extra_token
        .replace_all(&clean, "<redacted>")
        .into_owned();
    clean = pat
        .env_secret
        .replace_all(&clean, "${1}${2}<redacted>")
        .into_owned();
    clean = pat
        .flag_secret
        .replace_all(&clean, "${1}<redacted>")
        .into_owned();
    clean = pat
        .query_secret
        .replace_all(&clean, "${1}<redacted>")
        .into_owned();
    clean = pat
        .cookie_header
        .replace_all(&clean, "${1}<redacted>")
        .into_owned();
    clean = pat
        .generic_url_pass
        .replace_all(&clean, "${1}<redacted>${3}")
        .into_owned();

    let mut truncated = false;
    let lines: Vec<&str> = clean.split('\n').collect();
    if lines.len() > max_lines {
        clean = if keep_tail {
            lines[lines.len() - max_lines..].join("\n")
        } else {
            lines[..max_lines].join("\n")
        };
        truncated = true;
    }

    let (capped, char_truncated) = slice_u16_safe(&clean, max_chars, keep_tail);
    (capped, truncated || char_truncated)
}

pub(super) fn sanitize_label(raw: &str, max_chars: usize) -> String {
    let (clean, _) = sanitize_worktree_text(raw, max_chars, 1, false);
    clean.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Last `count` lines of trimmed output, matching `lastLines` in `manager.ts`.
pub(super) fn last_lines(text: &str, count: usize) -> String {
    let trimmed = text.trim_end();
    if trimmed.is_empty() || count == 0 {
        return String::new();
    }
    let normalized = trimmed.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    if lines.len() <= count {
        normalized
    } else {
        lines[lines.len() - count..].join("\n")
    }
}
