//! Redaction, UTF-16 clamping, validation, anchor computation, outline text
//! extraction, and canonical GitHub reference helpers for desktop thread insights.

use std::sync::OnceLock;

use memchr::memmem;
use regex::Regex;

use crate::desktop::history::{
    is_js_whitespace, message_anchor as history_anchor, trim_js, utf16_len,
};
use crate::desktop::search::redact_tool_text;

pub(crate) const MAX_HANDLE_CHARS: usize = 64;
pub(crate) const MAX_ENTRY_ID_CHARS: usize = 200;
pub(crate) const MAX_LANGUAGE_CHARS: usize = 35;
pub(crate) const THOUGHT_TRANSLATE_MAX_CHARS: usize = 60_000;
pub(crate) const OUTLINE_TEXT_UNITS: usize = 500;
const OUTLINE_FIRST_LINE_CHARS: usize = 120;
const MAX_SAFE_INT_U64: u64 = 9_007_199_254_740_991;

struct Patterns {
    language_tag: Regex,
    ahead_block: Regex,
    ahead_tag: Regex,
    header_tag: Regex,
    header_bot_routine: Regex,
    header_external_trigger: Regex,
    header_webhook_request: Regex,
    header_webhook: Regex,
    header_bot_work: Regex,
    header_bot_work_rules: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        language_tag: Regex::new(r"^[A-Za-z]{2,8}(?:-[A-Za-z0-9]{1,8})*$").unwrap(),
        ahead_block: Regex::new(
            r"(?s)^\s*<(?:kettu-guide>.*?</kettu-guide>|diagram-note>.*?</diagram-note>|kettu-memory>.*?</kettu-memory>|kettu-bot-memory(?:\s+[^<>]*)?>.*?</kettu-bot-memory>|kettu-role(?:\s+[^<>]*)?>.*?</kettu-role>|kettu-workspace>.*?</kettu-workspace>|kettu-bot-context>.*?</kettu-bot-context>|kettu-bot-mention>.*?</kettu-bot-mention>|kettu-plan>.*?</kettu-plan>|kettu-mcp>.*?</kettu-mcp>|kettu-tools>.*?</kettu-tools>)(?:[ \t]*\r?\n)*",
        )
        .unwrap(),
        ahead_tag: Regex::new(
            r"^\s*(?:<diagram-note>|<kettu-(?:guide|memory|workspace|bot-context|bot-mention|plan|tools)>|<kettu-(?:bot-memory|role)(?:[\s>]|$))",
        )
        .unwrap(),
        header_tag: Regex::new(
            r"^\s*<kettu-(?:(?:bot-routine|external-trigger|webhook-request|webhook)(?:\s|$)|bot-work(?:-rules)?(?:>|$))",
        )
        .unwrap(),
        header_bot_routine: Regex::new(r"(?s)^\s*<kettu-bot-routine\s.*?</kettu-bot-routine>\s*")
            .unwrap(),
        header_external_trigger: Regex::new(
            r"(?s)^\s*<kettu-external-trigger\s.*?</kettu-external-trigger>\s*",
        )
        .unwrap(),
        header_webhook_request: Regex::new(
            r"(?s)^\s*<kettu-webhook-request\s.*?</kettu-webhook-request>\s*",
        )
        .unwrap(),
        header_webhook: Regex::new(r"(?s)^\s*<kettu-webhook\s.*?</kettu-webhook>\s*").unwrap(),
        header_bot_work: Regex::new(r"(?s)^\s*<kettu-bot-work>.*?</kettu-bot-work>\s*").unwrap(),
        header_bot_work_rules: Regex::new(
            r"(?s)^\s*<kettu-bot-work-rules>.*?</kettu-bot-work-rules>\s*",
        )
        .unwrap(),
    })
}

pub(crate) fn message_anchor(session_id: &str, entry_id: &str) -> String {
    history_anchor(session_id, entry_id)
}

pub(crate) fn parse_handle(value: &str) -> Result<&str, &'static str> {
    if value.is_empty()
        || utf16_len(value) > MAX_HANDLE_CHARS
        || value.chars().any(char::is_control)
    {
        return Err("invalid_request");
    }
    Ok(value)
}

pub(crate) fn parse_entry_id(value: &str) -> Result<&str, &'static str> {
    if value.is_empty()
        || utf16_len(value) > MAX_ENTRY_ID_CHARS
        || trim_js(value).is_empty()
        || value.chars().any(char::is_control)
    {
        return Err("invalid_entry");
    }
    Ok(value)
}

pub(crate) fn parse_session_id(value: &str) -> Option<&str> {
    if !value.is_empty()
        && utf16_len(value) <= 256
        && !trim_js(value).is_empty()
        && !value.chars().any(char::is_control)
    {
        Some(value)
    } else {
        None
    }
}

pub(crate) fn parse_anchor(value: &str) -> Result<&str, &'static str> {
    if value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(value)
    } else {
        Err("invalid_entry")
    }
}

pub(crate) fn parse_language(value: &str) -> Result<&str, &'static str> {
    if value.is_empty()
        || value.len() > MAX_LANGUAGE_CHARS
        || !patterns().language_tag.is_match(value)
    {
        return Err("invalid_request");
    }
    Ok(value)
}

pub(crate) fn slice_utf16(text: &str, max_units: usize) -> &str {
    if max_units == 0 {
        return "";
    }
    if text.len() <= max_units {
        return text;
    }
    let mut units = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        let ch_units = ch.len_utf16();
        if units + ch_units > max_units {
            return &text[..byte_idx];
        }
        units += ch_units;
    }
    text
}

pub(crate) fn clamp_string(raw: &str, max_units: usize) -> (String, bool) {
    if utf16_len(raw) <= max_units {
        return (raw.to_owned(), false);
    }
    if max_units == 0 {
        return (String::new(), true);
    }
    let prefix = slice_utf16(raw, max_units - 1);
    let mut out = String::with_capacity(prefix.len() + 3);
    out.push_str(prefix);
    out.push('\u{2026}');
    (out, true)
}

#[inline]
fn is_bidi_control(ch: char) -> bool {
    ('\u{202A}'..='\u{202E}').contains(&ch) || ('\u{2066}'..='\u{2069}').contains(&ch)
}

/// Redacts secrets and home paths, collapses whitespace/control/bidi runs to a single space,
/// trims, and clamps to `max_units` UTF-16 code units.
pub(crate) fn safe_line(value: &str, max_units: usize) -> String {
    let redacted = redact_tool_text(value);
    let mut cleaned = String::with_capacity(redacted.len());
    let mut in_space = false;
    let mut wrote = false;
    for ch in redacted.chars() {
        if is_js_whitespace(ch) || ch.is_control() || is_bidi_control(ch) {
            if wrote {
                in_space = true;
            }
        } else {
            if in_space {
                cleaned.push(' ');
                in_space = false;
            }
            cleaned.push(ch);
            wrote = true;
        }
    }
    if cleaned.is_empty() {
        return String::new();
    }
    clamp_string(&cleaned, max_units).0
}

/// Redacts secrets and home paths, normalizes line endings to `\n`, removes control and bidi
/// chars other than `\n` and `\t`, and clamps to `max_units` UTF-16 code units.
pub(crate) fn safe_block(value: &str, max_units: usize) -> (String, bool) {
    let redacted = redact_tool_text(value);
    let mut cleaned = String::with_capacity(redacted.len());
    let mut chars = redacted.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            cleaned.push('\n');
            continue;
        }
        if ch == '\n' || ch == '\t' {
            cleaned.push(ch);
            continue;
        }
        if ch.is_control() || is_bidi_control(ch) {
            continue;
        }
        cleaned.push(ch);
    }
    clamp_string(&cleaned, max_units)
}

/// Strips one or more leading `<kettu-bot-context>...</kettu-bot-context>` blocks,
/// matching `stripLegacyBotContext` in `src/shared/thread.ts`.
pub(crate) fn strip_legacy_bot_context(text: &str) -> &str {
    if !text.contains("<kettu-bot-context>") {
        return text;
    }
    let mut rest = text;
    loop {
        let trimmed_start = rest.trim_start_matches(is_js_whitespace);
        let Some(after_open) = trimmed_start.strip_prefix("<kettu-bot-context>") else {
            break;
        };
        let Some(close_idx) = after_open.find("</kettu-bot-context>") else {
            break;
        };
        let mut after = &after_open[close_idx + "</kettu-bot-context>".len()..];
        let mut cursor = after;
        let mut matched_newline = false;
        loop {
            let spaces = cursor
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            let after_spaces = &cursor[spaces..];
            if let Some(next) = after_spaces.strip_prefix("\r\n") {
                cursor = next;
                matched_newline = true;
            } else if let Some(next) = after_spaces.strip_prefix('\n') {
                cursor = next;
                matched_newline = true;
            } else {
                break;
            }
        }
        if matched_newline {
            after = cursor;
        } else {
            let spaces = after
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            after = &after[spaces..];
        }
        if after.len() == rest.len() {
            break;
        }
        rest = after;
    }
    if rest.len() != text.len() && trim_js(rest).is_empty() {
        return "";
    }
    rest
}

/// First non-empty line trimmed and capped to 120 Unicode scalar values, matching `firstLine`
/// in `src/shared/outline.ts`.
pub(crate) fn first_line(text: &str) -> String {
    let Some(line) = text.split('\n').find(|part| !trim_js(part).is_empty()) else {
        return String::new();
    };
    trim_js(line)
        .chars()
        .take(OUTLINE_FIRST_LINE_CHARS)
        .collect()
}

fn without_ahead(text: &str) -> &str {
    if !text.contains("<kettu-") && !text.contains("<diagram-note>") {
        return text;
    }
    let re = &patterns().ahead_block;
    let mut rest = text;
    while let Some(m) = re.find(rest) {
        if m.end() == 0 {
            break;
        }
        rest = &rest[m.end()..];
    }
    if rest.len() != text.len() && trim_js(rest).is_empty() {
        return "";
    }
    rest
}

fn strip_prompt_headers(text: &str) -> &str {
    let p = patterns();
    let mut rest = text;
    while p.header_tag.is_match(rest) {
        let next = [
            &p.header_bot_routine,
            &p.header_external_trigger,
            &p.header_webhook_request,
            &p.header_webhook,
            &p.header_bot_work,
            &p.header_bot_work_rules,
        ]
        .iter()
        .find_map(|re| {
            re.find(rest)
                .filter(|m| m.end() > 0)
                .map(|m| &rest[m.end()..])
        });
        match next {
            Some(tail) if tail.len() != rest.len() => rest = tail,
            _ => break,
        }
    }
    rest
}

/// Strips leading Kettu preamble/header blocks from stored outline titles, matching
/// `titleWithoutAhead` in `src/agent-host/session-updates.ts`.
pub(crate) fn title_without_ahead(title: &str) -> String {
    let p = patterns();
    let mut text = title;
    while p.ahead_tag.is_match(text) || p.header_tag.is_match(text) {
        let rest = strip_prompt_headers(without_ahead(text));
        if rest.len() == text.len() {
            return String::new();
        }
        text = rest;
    }
    if text.len() == title.len() {
        title.to_owned()
    } else {
        trim_js(text).to_owned()
    }
}

fn is_github_url_body_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'_' | b'-'
                | b'.'
                | b'/'
                | b'?'
                | b'#'
                | b'='
                | b'&'
                | b'%'
                | b'~'
                | b'+'
                | b':'
                | b'@'
                | b'!'
                | b'$'
                | b'*'
                | b','
                | b';'
        )
}

fn is_schemeless_prev_forbidden(b: u8) -> bool {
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
                | b'-'
        )
}

fn is_github_login(owner: &str) -> bool {
    let base = owner.strip_suffix("[bot]").unwrap_or(owner);
    let bytes = base.as_bytes();
    if bytes.is_empty() || bytes.len() > 100 || !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_repository_name(repo: &str) -> bool {
    if repo == "." || repo == ".." {
        return false;
    }
    let bytes = repo.as_bytes();
    if bytes.is_empty() || bytes.len() > 100 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_' || bytes[0] == b'.';
    first_ok
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

fn normalize_url_path_segments(raw_path: &str) -> Vec<&str> {
    let mut segs: Vec<&str> = Vec::new();
    for seg in raw_path.split('/') {
        match seg {
            "." => {}
            ".." => {
                segs.pop();
            }
            other => segs.push(other),
        }
    }
    segs
}

fn parse_github_reference(href: &str) -> Option<(String, String, &'static str, u64)> {
    let rest = href.strip_prefix("https://")?;
    let slash_idx = rest.find('/')?;
    let authority = &rest[..slash_idx];
    if authority.contains('@') || authority.contains(':') {
        return None;
    }
    if !authority.eq_ignore_ascii_case("github.com")
        && !authority.eq_ignore_ascii_case("www.github.com")
    {
        return None;
    }
    let path_and_more = &rest[slash_idx + 1..];
    let path_end = path_and_more
        .find(['?', '#'])
        .unwrap_or(path_and_more.len());
    let raw_path = &path_and_more[..path_end];
    let segments = normalize_url_path_segments(raw_path);
    if segments.len() < 4 {
        return None;
    }
    let owner = segments[0];
    let repo = segments[1];
    let kind = match segments[2] {
        "pull" => "pull",
        "issues" => "issues",
        "stacks" => "stacks",
        _ => return None,
    };
    let number_str = segments[3];
    if number_str.is_empty() || !number_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: u64 = number_str.parse().ok()?;
    if !(1..=MAX_SAFE_INT_U64).contains(&number) {
        return None;
    }
    if !is_github_login(owner) || !is_repository_name(repo) {
        return None;
    }
    Some((owner.to_owned(), repo.to_owned(), kind, number))
}

fn github_reference_from_https(href: &str) -> Option<String> {
    let (owner, repo, kind, number) = parse_github_reference(href)?;
    Some(format!("https://github.com/{owner}/{repo}/{kind}/{number}"))
}

pub(crate) fn github_reference_key(url: &str) -> Option<String> {
    let (owner, repo, kind, number) = parse_github_reference(url)?;
    let scope = if kind == "stacks" { "stack:" } else { "" };
    Some(format!("{scope}{owner}/{repo}#{number}").to_ascii_lowercase())
}

fn trim_trailing_link_punct(raw: &str) -> &str {
    raw.trim_end_matches(['.', ',', ';', ':', '!', '?'])
}

/// Extracts canonical GitHub PR/issue/stack URLs in document order,
/// matching `githubLinks(markdown)` in `src/agent-host/threads/db.ts`.
pub(crate) fn github_links(markdown: &str) -> Vec<String> {
    if memmem::find(markdown.as_bytes(), b"github.com/").is_none() {
        return Vec::new();
    }
    let bytes = markdown.as_bytes();
    let mut links: Vec<(usize, String)> = Vec::new();

    // 1) Explicit https://(www.)?github.com/... links
    let mut pos = 0usize;
    while let Some(rel) = markdown[pos..].find("https://") {
        let start = pos + rel;
        let after_scheme = &markdown[start + "https://".len()..];
        let host_len = if after_scheme.starts_with("github.com/") {
            "github.com/".len()
        } else if after_scheme.starts_with("www.github.com/") {
            "www.github.com/".len()
        } else {
            pos = start + "https://".len();
            continue;
        };
        let body_start = start + "https://".len() + host_len;
        let mut end = body_start;
        while end < bytes.len() && is_github_url_body_byte(bytes[end]) {
            end += 1;
        }
        if end > body_start {
            let candidate = trim_trailing_link_punct(&markdown[start..end]);
            if let Some(canonical) = github_reference_from_https(candidate) {
                links.push((start, canonical));
            }
            pos = end;
        } else {
            pos = body_start;
        }
    }

    // 2) Schemeless (www.)?github.com/owner/repo/(issues|pull|stacks)/N... links
    let finder = memmem::Finder::new(b"github.com/");
    let mut search_from = 0usize;
    while let Some(rel) = finder.find(&bytes[search_from..]) {
        let gh_idx = search_from + rel;
        let start = if gh_idx >= 4 && &bytes[gh_idx - 4..gh_idx] == b"www." {
            gh_idx - 4
        } else {
            gh_idx
        };
        if start > 0 && is_schemeless_prev_forbidden(bytes[start - 1]) {
            search_from = gh_idx + "github.com/".len();
            continue;
        }
        let p0 = gh_idx + "github.com/".len();
        let mut p = p0;
        let is_seg = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-');
        while p < bytes.len() && is_seg(bytes[p]) {
            p += 1;
        }
        if p == p0 || p >= bytes.len() || bytes[p] != b'/' {
            search_from = p0;
            continue;
        }
        p += 1;
        let repo_start = p;
        while p < bytes.len() && is_seg(bytes[p]) {
            p += 1;
        }
        if p == repo_start || p >= bytes.len() || bytes[p] != b'/' {
            search_from = p0;
            continue;
        }
        p += 1;
        let after_repo = &markdown[p..];
        let kind_len = if after_repo.starts_with("issues/") {
            "issues/".len()
        } else if after_repo.starts_with("pull/") {
            "pull/".len()
        } else if after_repo.starts_with("stacks/") {
            "stacks/".len()
        } else {
            search_from = p0;
            continue;
        };
        p += kind_len;
        let num_start = p;
        while p < bytes.len() && bytes[p].is_ascii_digit() {
            p += 1;
        }
        if p == num_start {
            search_from = p0;
            continue;
        }
        let mut end = p;
        if end < bytes.len() && matches!(bytes[end], b'/' | b'?' | b'#') {
            end += 1;
            while end < bytes.len() && is_github_url_body_byte(bytes[end]) {
                end += 1;
            }
        }
        if end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
        {
            search_from = end;
            continue;
        }
        let written = trim_trailing_link_punct(&markdown[start..end]);
        let full = format!("https://{written}");
        if let Some(canonical) = github_reference_from_https(&full) {
            links.push((start, canonical));
        }
        search_from = end;
    }

    links.sort_by_key(|(at, _)| *at);
    links.into_iter().map(|(_, url)| url).collect()
}
