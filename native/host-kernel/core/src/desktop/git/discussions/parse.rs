//! Pure URL, validation, timestamp, Git diff, and forge payload parsers for
//! PR/MR discussions and changed-file lists.

use serde_json::{Map, Value, json};
use std::collections::HashMap;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

pub(super) const MAX_URL_CHARS: usize = 2_048;
pub(super) const MAX_DISCUSSION_THREAD_ID_CHARS: usize = 128;
pub(super) const MAX_DISCUSSION_REPLY_BODY_CHARS: usize = 65_536;
pub(super) const MAX_DISCUSSION_COMMENT_BODY_CHARS: usize = 32_768;
pub(super) const MAX_DISCUSSION_THREADS: usize = 100;
pub(super) const MAX_DISCUSSION_COMMENTS_PER_THREAD: usize = 50;
pub(super) const MAX_DISCUSSIONS_BUDGET: isize = 1_536 * 1024;
pub(super) const MAX_PR_FILES: usize = 500;
pub(super) const LIST_BUDGET: isize = 512 * 1024;

const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;
const MAX_PATH_CHARS: usize = 4_096;
const MAX_GITLAB_PATH_SEGMENTS: usize = 21;
const MAX_REF_NAME_CHARS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PrTarget {
    GitHub {
        owner: String,
        repo: String,
        number: u64,
        url: String,
    },
    GitLab {
        origin: String,
        host_port: String,
        full_path: String,
        number: u64,
        url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PrHeadMeta {
    pub(super) base_ref: Option<String>,
    pub(super) head_ref: Option<String>,
    pub(super) head_oid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChangedFile {
    pub(super) path: String,
    pub(super) old_path: Option<String>,
    pub(super) status: &'static str,
    pub(super) insertions: Option<u64>,
    pub(super) deletions: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl<'a> {
    scheme: &'a str,
    host: &'a str,
    port: Option<u16>,
    path: &'a str,
    has_query_or_hash: bool,
}

pub(super) fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}

pub(super) fn is_github_login(s: &str) -> bool {
    let base = s.strip_suffix("[bot]").unwrap_or(s);
    let b = base.as_bytes();
    (1..=100).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

pub(super) fn is_repository_name(name: &str) -> bool {
    let b = name.as_bytes();
    name != "."
        && name != ".."
        && (1..=100).contains(&b.len())
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_' || b[0] == b'.')
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

pub(super) fn is_valid_thread_id(value: &str) -> bool {
    let len = utf16_len(value);
    (1..=MAX_DISCUSSION_THREAD_ID_CHARS).contains(&len)
        && !value.starts_with('-')
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'/' | b'=' | b'-'))
}

pub(super) fn is_valid_gitlab_discussion_id(value: &str) -> bool {
    let len = value.len();
    (1..=MAX_DISCUSSION_THREAD_ID_CHARS).contains(&len)
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(super) fn is_valid_reply_body(value: &str) -> bool {
    utf16_len(value) <= MAX_DISCUSSION_REPLY_BODY_CHARS
        && !value.contains('\0')
        && !value.trim().is_empty()
}

pub(super) fn is_safe_git_ref_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_REF_NAME_CHARS
        && !value.starts_with('-')
        && !value.starts_with('/')
        && !value.ends_with('/')
        && !value.ends_with('.')
        && !value.contains("..")
        && !value.contains("//")
        && !value.contains("@{")
        && !value.bytes().any(|b| {
            b <= 0x20 || b == 0x7f || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
        })
}

fn parse_http_url(raw: &str, allow_http: bool) -> Option<ParsedUrl<'_>> {
    if raw.is_empty()
        || utf16_len(raw) > MAX_URL_CHARS
        || raw.contains('\\')
        || raw.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return None;
    }
    let (scheme, rest) = raw.split_once("://")?;
    let is_https = scheme.eq_ignore_ascii_case("https");
    let is_http = allow_http && scheme.eq_ignore_ascii_case("http");
    if !is_https && !is_http {
        return None;
    }
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let tail = &rest[auth_end..];
    let (path, has_query_or_hash) = match tail.find(['?', '#']) {
        Some(idx) => (&tail[..idx], true),
        None => (tail, false),
    };
    let (host, port) = parse_authority(authority)?;
    Some(ParsedUrl {
        scheme,
        host,
        port,
        path,
        has_query_or_hash,
    })
}

fn parse_authority(authority: &str) -> Option<(&str, Option<u16>)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &authority[..=close + 1];
        let ipv6_inner = &rest[..close];
        if ipv6_inner.is_empty()
            || !ipv6_inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return None;
        }
        let after = &rest[close + 1..];
        let port = if after.is_empty() {
            None
        } else {
            let port_str = after.strip_prefix(':')?;
            Some(parse_port(port_str)?)
        };
        return Some((host, port));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(parse_port(p)?)),
        None => (authority, None),
    };
    if !is_valid_hostname(host) {
        return None;
    }
    Some((host, port))
}

fn parse_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || raw.len() > 5 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = raw.parse::<u16>().ok()?;
    (port >= 1).then_some(port)
}

fn is_valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn canonical_origin_and_host_port(parsed: &ParsedUrl<'_>) -> (String, String) {
    let scheme = if parsed.scheme.eq_ignore_ascii_case("http") {
        "http"
    } else {
        "https"
    };
    let host = parsed.host.to_ascii_lowercase();
    let explicit_port = parsed
        .port
        .filter(|&p| !((scheme == "https" && p == 443) || (scheme == "http" && p == 80)));
    match explicit_port {
        Some(p) => (format!("{scheme}://{host}:{p}"), format!("{host}:{p}")),
        None => (format!("{scheme}://{host}"), host),
    }
}

fn parse_positive_u64_str(raw: &str) -> Option<u64> {
    if raw.is_empty() || raw.starts_with('0') || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = raw.parse::<u64>().ok()?;
    (1..=MAX_SAFE_INT).contains(&n).then_some(n)
}

fn positive_int(value: Option<&Value>) -> Option<u64> {
    match value? {
        Value::Number(n) => {
            let v = n.as_u64()?;
            (1..=MAX_SAFE_INT).contains(&v).then_some(v)
        }
        Value::String(s) => parse_positive_u64_str(s.trim()),
        _ => None,
    }
}

fn is_valid_gitlab_segment(segment: &str) -> bool {
    let b = segment.as_bytes();
    !segment.is_empty()
        && !matches!(segment, "." | ".." | "-")
        && !segment.ends_with('.')
        && (b[0].is_ascii_alphanumeric() || b[0] == b'_')
        && b[1..]
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'+' | b'-'))
}

pub(super) fn parse_pr_url(raw: &str) -> Option<PrTarget> {
    if let Some(gh) = parse_github_pr_url(raw) {
        return Some(gh);
    }
    parse_gitlab_mr_url(raw)
}

pub(super) fn parse_github_pr_url(raw: &str) -> Option<PrTarget> {
    let rest = raw.strip_prefix("https://github.com/")?;
    if utf16_len(raw) > MAX_URL_CHARS
        || rest.contains(['?', '#', '@', '\\'])
        || rest.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return None;
    }
    let mut parts = rest.split('/');
    let (Some(owner), Some(repo), Some("pull"), Some(num_str), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return None;
    };
    if !is_github_login(owner) || !is_repository_name(repo) {
        return None;
    }
    let number = parse_positive_u64_str(num_str)?;
    Some(PrTarget::GitHub {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        number,
        url: raw.to_owned(),
    })
}

pub(super) fn parse_gitlab_mr_url(raw: &str) -> Option<PrTarget> {
    let parsed = parse_http_url(raw, true)?;
    if parsed.has_query_or_hash {
        return None;
    }
    let lower_host = parsed.host.to_ascii_lowercase();
    if lower_host == "github.com" || lower_host.ends_with(".github.com") {
        return None;
    }
    let trimmed = parsed.path.strip_prefix('/')?;
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed);
    let (project_raw, num_str) =
        if let Some((proj, rest)) = trimmed.rsplit_once("/-/merge_requests/") {
            (proj, rest)
        } else if let Some((proj, rest)) = trimmed.rsplit_once("/merge_requests/") {
            (proj, rest)
        } else {
            return None;
        };
    if num_str.contains('/') {
        return None;
    }
    let number = parse_positive_u64_str(num_str)?;
    let segments: Vec<&str> = project_raw.split('/').collect();
    if !(2..=MAX_GITLAB_PATH_SEGMENTS).contains(&segments.len())
        || !segments.iter().all(|s| is_valid_gitlab_segment(s))
    {
        return None;
    }
    let (origin, host_port) = canonical_origin_and_host_port(&parsed);
    Some(PrTarget::GitLab {
        origin,
        host_port,
        full_path: segments.join("/"),
        number,
        url: raw.to_owned(),
    })
}

pub(super) fn parse_gitlab_web_url(raw: &str) -> Option<(String, String)> {
    let parsed = parse_http_url(raw, true)?;
    if parsed.has_query_or_hash {
        return None;
    }
    let trimmed = parsed.path.strip_prefix('/')?;
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed);
    let segments: Vec<&str> = trimmed.split('/').collect();
    if !(2..=MAX_GITLAB_PATH_SEGMENTS).contains(&segments.len())
        || !segments.iter().all(|s| is_valid_gitlab_segment(s))
    {
        return None;
    }
    let (origin, _) = canonical_origin_and_host_port(&parsed);
    Some((origin, segments.join("/")))
}

pub(super) fn parse_github_web_url(raw: &str) -> Option<(String, String)> {
    let rest = raw.strip_prefix("https://github.com/")?;
    if rest.contains(['?', '#', '@', '\\']) || rest.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let trimmed = rest.strip_suffix('/').unwrap_or(rest);
    let (owner, repo) = trimmed.split_once('/')?;
    if repo.contains('/') || !is_github_login(owner) || !is_repository_name(repo) {
        return None;
    }
    Some((owner.to_owned(), repo.to_owned()))
}

pub(super) fn encode_gitlab_project_path(full_path: &str) -> String {
    let mut out = String::with_capacity(full_path.len() + 8);
    for b in full_path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

pub(super) fn same_github_pr_url(actual: &str, expected: &str) -> bool {
    let norm = |url: &str| match parse_github_pr_url(url.trim()) {
        Some(PrTarget::GitHub {
            owner,
            repo,
            number,
            ..
        }) => format!(
            "https://github.com/{}/{}/pull/{number}",
            owner.to_ascii_lowercase(),
            repo.to_ascii_lowercase()
        ),
        _ => url.trim().to_ascii_lowercase(),
    };
    norm(actual) == norm(expected)
}

pub(super) fn same_gitlab_mr_url(actual: &str, expected: &str) -> bool {
    let norm = |url: &str| match parse_gitlab_mr_url(url.trim()) {
        Some(PrTarget::GitLab {
            origin,
            full_path,
            number,
            ..
        }) => format!(
            "{}/{}/-/merge_requests/{number}",
            origin.to_ascii_lowercase(),
            full_path.to_ascii_lowercase()
        ),
        _ => url.trim().trim_end_matches('/').to_ascii_lowercase(),
    };
    norm(actual) == norm(expected)
}

fn safe_http_url(
    raw: Option<&Value>,
    allow_http: bool,
    redact: &dyn Fn(&str) -> String,
) -> Option<String> {
    let trimmed = raw?.as_str()?.trim();
    parse_http_url(trimmed, allow_http)?;
    (redact(trimmed) == trimmed).then(|| trimmed.to_owned())
}

fn safe_github_avatar_url(raw: Option<&Value>, redact: &dyn Fn(&str) -> String) -> Option<String> {
    let url = safe_http_url(raw, false, redact)?;
    let parsed = parse_http_url(&url, false)?;
    let host = parsed.host.to_ascii_lowercase();
    (host == "avatars.githubusercontent.com" || host.ends_with(".githubusercontent.com"))
        .then_some(url)
}

fn safe_github_comment_url(raw: Option<&Value>, redact: &dyn Fn(&str) -> String) -> Option<String> {
    let url = safe_http_url(raw, false, redact)?;
    let parsed = parse_http_url(&url, false)?;
    parsed
        .host
        .eq_ignore_ascii_case("github.com")
        .then_some(url)
}

pub(super) fn sanitize_diff_path(
    raw: Option<&Value>,
    redact: &dyn Fn(&str) -> String,
) -> Option<String> {
    sanitize_diff_path_str(raw?.as_str()?, redact)
}

fn sanitize_diff_path_str(raw: &str, redact: &dyn Fn(&str) -> String) -> Option<String> {
    let value = raw.trim().replace('\\', "/");
    is_valid_relative_path(&value, redact).then_some(value)
}

pub(super) fn is_valid_relative_path(value: &str, redact: &dyn Fn(&str) -> String) -> bool {
    if value.is_empty()
        || utf16_len(value) > MAX_PATH_CHARS
        || value.contains('\\')
        || value.starts_with('/')
        || value.starts_with(':')
        || value.chars().any(char::is_control)
    {
        return false;
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    if value
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return false;
    }
    redact(value) == value
}

pub(super) fn clip_comment_body(raw: Option<&Value>, redact: &dyn Fn(&str) -> String) -> String {
    let source = raw.and_then(Value::as_str).unwrap_or("");
    let cleaned = source.replace('\0', "");
    let trimmed = cleaned.trim_end();
    let redacted = redact(trimmed);
    if utf16_len(&redacted) <= MAX_DISCUSSION_COMMENT_BODY_CHARS {
        return redacted;
    }
    let limit = MAX_DISCUSSION_COMMENT_BODY_CHARS - 1;
    let mut used = 0usize;
    let mut end = 0usize;
    for (idx, ch) in redacted.char_indices() {
        let ch_u16 = ch.len_utf16();
        if used + ch_u16 > limit {
            break;
        }
        used += ch_u16;
        end = idx + ch.len_utf8();
    }
    let mut out = String::with_capacity(end + 3);
    out.push_str(&redacted[..end]);
    out.push('\u{2026}');
    out
}

/// Parses RFC 3339 / ISO 8601 timestamps into Unix epoch milliseconds (> 0).
pub(super) fn parse_iso_timestamp_ms(raw: Option<&Value>) -> Option<i64> {
    let s = raw?.as_str()?.trim();
    let b = s.as_bytes();
    if !b.is_ascii()
        || b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
    {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year = parse_ascii_int::<i32>(&s[0..4])?;
    let month_num = parse_ascii_int::<u8>(&s[5..7])?;
    let day = parse_ascii_int::<u8>(&s[8..10])?;
    let hour = parse_ascii_int::<u8>(&s[11..13])?;
    let minute = parse_ascii_int::<u8>(&s[14..16])?;
    let second = parse_ascii_int::<u8>(&s[17..19])?;

    let mut pos = 19usize;
    let mut millis = 0u16;
    if b.get(pos) == Some(&b'.') {
        pos += 1;
        let frac_start = pos;
        while pos < b.len() && b[pos].is_ascii_digit() {
            pos += 1;
        }
        let frac_len = pos - frac_start;
        if frac_len == 0 || frac_len > 9 {
            return None;
        }
        let mut scale = 100u16;
        for &digit in &b[frac_start..frac_start + frac_len.min(3)] {
            millis += u16::from(digit - b'0') * scale;
            scale /= 10;
        }
    }

    let tz = &s[pos..];
    let offset = parse_utc_offset(tz)?;
    let month = Month::try_from(month_num).ok()?;
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let time = Time::from_hms_milli(hour, minute, second, millis).ok()?;
    let dt: OffsetDateTime = PrimitiveDateTime::new(date, time).assume_offset(offset);
    let ms = dt
        .unix_timestamp()
        .checked_mul(1_000)?
        .checked_add(i64::from(dt.millisecond()))?;
    (ms > 0).then_some(ms)
}

fn parse_ascii_int<T: std::str::FromStr>(s: &str) -> Option<T> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<T>().ok()
}

fn parse_utc_offset(tz: &str) -> Option<UtcOffset> {
    if tz == "Z" || tz == "z" {
        return Some(UtcOffset::UTC);
    }
    let sign = match tz.as_bytes().first()? {
        b'+' => 1i8,
        b'-' => -1i8,
        _ => return None,
    };
    let rest = &tz[1..];
    if !rest.is_ascii() {
        return None;
    }
    let (h_str, m_str) = match rest.len() {
        5 if rest.as_bytes()[2] == b':' => (&rest[0..2], &rest[3..5]),
        4 => (&rest[0..2], &rest[2..4]),
        _ => return None,
    };
    let hours = parse_ascii_int::<i8>(h_str)?;
    let minutes = parse_ascii_int::<i8>(m_str)?;
    UtcOffset::from_hms(sign * hours, sign * minutes, 0).ok()
}

// ---------------------------------------------------------------------------
// GitHub GraphQL and REST mappers
// ---------------------------------------------------------------------------

fn map_github_author(raw: Option<&Value>, redact: &dyn Fn(&str) -> String) -> Option<Value> {
    let obj = raw?.as_object()?;
    let raw_login = obj.get("login").and_then(Value::as_str)?.trim();
    if raw_login.is_empty() {
        return None;
    }
    let bot = obj.get("__typename").and_then(Value::as_str) == Some("Bot")
        || obj.get("is_bot").and_then(Value::as_bool) == Some(true);
    let full_login = if bot && !raw_login.ends_with("[bot]") {
        format!("{raw_login}[bot]")
    } else {
        raw_login.to_owned()
    };
    let login = redact(&full_login);
    if login.trim().is_empty() {
        return None;
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(redact);
    let avatar_url = safe_github_avatar_url(obj.get("avatarUrl"), redact);
    let mut out = Map::new();
    out.insert("login".into(), Value::String(login));
    out.insert("name".into(), name.map_or(Value::Null, Value::String));
    out.insert("bot".into(), Value::Bool(bot));
    if let Some(url) = avatar_url {
        out.insert("avatarUrl".into(), Value::String(url));
    }
    Some(Value::Object(out))
}

fn map_github_comment(raw: &Value, redact: &dyn Fn(&str) -> String) -> Option<Value> {
    let obj = raw.as_object()?;
    let id = obj.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() || !is_valid_thread_id(id) {
        return None;
    }
    let author = map_github_author(obj.get("author"), redact);
    let body = clip_comment_body(obj.get("body"), redact);
    let created_at = parse_iso_timestamp_ms(obj.get("createdAt")).unwrap_or(0);
    let updated_at = parse_iso_timestamp_ms(obj.get("updatedAt"));
    let url = safe_github_comment_url(obj.get("url"), redact);

    let mut out = Map::new();
    out.insert("id".into(), Value::String(id.to_owned()));
    out.insert("author".into(), author.unwrap_or(Value::Null));
    out.insert("body".into(), Value::String(body));
    out.insert("createdAt".into(), json!(created_at));
    if let Some(updated) = updated_at {
        out.insert("updatedAt".into(), json!(updated));
    }
    out.insert("url".into(), url.map_or(Value::Null, Value::String));
    Some(Value::Object(out))
}

pub(super) fn map_github_discussions(
    raw: &Value,
    expected_url: &str,
    redact: &dyn Fn(&str) -> String,
) -> Result<Value, &'static str> {
    let root = raw.as_object().ok_or("request_failed")?;
    let pr = root
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("repository"))
        .and_then(Value::as_object)
        .and_then(|r| r.get("pullRequest"))
        .and_then(Value::as_object)
        .ok_or("request_failed")?;

    if let Some(returned_url) = pr
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !same_github_pr_url(returned_url, expected_url)
    {
        return Err("request_failed");
    }

    let review_threads = pr.get("reviewThreads").and_then(Value::as_object);
    let has_next_page = review_threads
        .and_then(|rt| rt.get("pageInfo"))
        .and_then(Value::as_object)
        .and_then(|pi| pi.get("hasNextPage"))
        .and_then(Value::as_bool)
        == Some(true);
    let raw_nodes = review_threads
        .and_then(|rt| rt.get("nodes"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut truncated = has_next_page || raw_nodes.len() > MAX_DISCUSSION_THREADS;
    let mut budget = MAX_DISCUSSIONS_BUDGET;
    let mut threads = Vec::new();

    for node in raw_nodes.iter().take(MAX_DISCUSSION_THREADS) {
        let Some(obj) = node.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if !is_valid_thread_id(id) {
            continue;
        }
        let raw_comments = obj
            .get("comments")
            .and_then(Value::as_object)
            .and_then(|c| c.get("nodes"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let comments: Vec<Value> = raw_comments
            .iter()
            .take(MAX_DISCUSSION_COMMENTS_PER_THREAD)
            .filter_map(|c| map_github_comment(c, redact))
            .collect();
        if comments.is_empty() {
            continue;
        }

        let line = positive_int(obj.get("line"));
        let start_line =
            line.and_then(|l| positive_int(obj.get("startLine")).filter(|&start| start < l));
        let original_line = positive_int(obj.get("originalLine"));
        let original_start_line = original_line
            .and_then(|l| positive_int(obj.get("originalStartLine")).filter(|&start| start < l));
        let side = if obj
            .get("diffSide")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("LEFT"))
        {
            "LEFT"
        } else {
            "RIGHT"
        };
        let path = sanitize_diff_path(obj.get("path"), redact);
        let thread_cost = estimate_thread_budget(id, path.as_deref(), &comments);
        budget -= thread_cost;
        if budget < 0 && !threads.is_empty() {
            truncated = true;
            break;
        }

        threads.push(json!({
            "id": id,
            "path": path,
            "line": line,
            "startLine": start_line,
            "originalLine": original_line,
            "originalStartLine": original_start_line,
            "side": side,
            "resolved": obj.get("isResolved").and_then(Value::as_bool) == Some(true),
            "outdated": obj.get("isOutdated").and_then(Value::as_bool) == Some(true),
            "canReply": obj.get("viewerCanReply").and_then(Value::as_bool) != Some(false),
            "canResolve": obj.get("viewerCanResolve").and_then(Value::as_bool) != Some(false),
            "canUnresolve": obj.get("viewerCanUnresolve").and_then(Value::as_bool) != Some(false),
            "comments": comments,
        }));
    }

    let mut out = Map::new();
    out.insert("provider".into(), Value::String("github".into()));
    out.insert("url".into(), Value::String(expected_url.to_owned()));
    out.insert("threads".into(), Value::Array(threads));
    if truncated {
        out.insert("truncated".into(), Value::Bool(true));
    }
    Ok(Value::Object(out))
}

pub(super) fn map_github_reply_result(
    raw: &Value,
    redact: &dyn Fn(&str) -> String,
) -> Result<Value, &'static str> {
    let comment = raw
        .as_object()
        .and_then(|r| r.get("data"))
        .and_then(Value::as_object)
        .and_then(|d| d.get("addPullRequestReviewThreadReply"))
        .and_then(Value::as_object)
        .and_then(|reply| reply.get("comment"))
        .ok_or("request_failed")?;
    map_github_comment(comment, redact).ok_or("request_failed")
}

pub(super) fn map_github_resolve_result(
    raw: &Value,
    resolved: bool,
) -> Result<Value, &'static str> {
    let key = if resolved {
        "resolveReviewThread"
    } else {
        "unresolveReviewThread"
    };
    let thread = raw
        .as_object()
        .and_then(|r| r.get("data"))
        .and_then(Value::as_object)
        .and_then(|d| d.get(key))
        .and_then(Value::as_object)
        .and_then(|p| p.get("thread"))
        .and_then(Value::as_object)
        .ok_or("request_failed")?;
    let id = thread
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_valid_thread_id(s))
        .ok_or("request_failed")?;
    let is_resolved = thread
        .get("isResolved")
        .and_then(Value::as_bool)
        .ok_or("request_failed")?;
    Ok(json!({ "id": id, "resolved": is_resolved }))
}

pub(super) fn map_github_pr_meta(
    raw: &Value,
    expected_url: &str,
    is_oid: &dyn Fn(&str) -> bool,
) -> Result<PrHeadMeta, &'static str> {
    let pr = raw
        .as_object()
        .and_then(|r| r.get("data"))
        .and_then(Value::as_object)
        .and_then(|d| d.get("repository"))
        .and_then(Value::as_object)
        .and_then(|r| r.get("pullRequest"))
        .and_then(Value::as_object)
        .ok_or("request_failed")?;
    if let Some(returned_url) = pr
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !same_github_pr_url(returned_url, expected_url)
    {
        return Err("request_failed");
    }
    let base_ref = pr
        .get("baseRefName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_safe_git_ref_component(s))
        .map(str::to_owned);
    let head_ref = pr
        .get("headRefName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let head_oid = pr
        .get("headRefOid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_oid(s))
        .map(str::to_owned);
    Ok(PrHeadMeta {
        base_ref,
        head_ref,
        head_oid,
    })
}

pub(super) fn map_github_api_files(
    raw: &Value,
    head_oid: Option<&str>,
    redact: &dyn Fn(&str) -> String,
) -> Value {
    let Some(items) = raw.as_array() else {
        return json!({ "baseOid": Value::Null, "headOid": head_oid, "files": [] });
    };
    let mut parsed = Vec::with_capacity(items.len().min(MAX_PR_FILES));
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(path) = obj
            .get("filename")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let old_path = obj
            .get("previous_filename")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let status = match obj
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "added" => "added",
            "removed" | "deleted" => "deleted",
            "renamed" => "renamed",
            "copied" => "copied",
            _ => "modified",
        };
        let insertions = obj.get("additions").and_then(Value::as_u64);
        let deletions = obj.get("deletions").and_then(Value::as_u64);
        parsed.push(ChangedFile {
            path: path.to_owned(),
            old_path,
            status,
            insertions,
            deletions,
        });
    }
    project_pr_files(None, head_oid, parsed, redact)
}

// ---------------------------------------------------------------------------
// GitLab REST mappers
// ---------------------------------------------------------------------------

fn map_gitlab_author(raw: Option<&Value>, redact: &dyn Fn(&str) -> String) -> Option<Value> {
    let obj = raw?.as_object()?;
    let raw_login = obj
        .get("username")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            obj.get("login")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })?;
    let login = redact(raw_login);
    if login.trim().is_empty() {
        return None;
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(redact);
    let avatar_url = safe_http_url(obj.get("avatar_url"), true, redact);
    let mut out = Map::new();
    out.insert("login".into(), Value::String(login));
    out.insert("name".into(), name.map_or(Value::Null, Value::String));
    out.insert(
        "bot".into(),
        Value::Bool(obj.get("bot").and_then(Value::as_bool) == Some(true)),
    );
    if let Some(url) = avatar_url {
        out.insert("avatarUrl".into(), Value::String(url));
    }
    Some(Value::Object(out))
}

pub(super) fn map_gitlab_note(
    raw: &Value,
    mr_url: &str,
    redact: &dyn Fn(&str) -> String,
) -> Option<Value> {
    map_gitlab_note_obj(raw.as_object()?, mr_url, redact)
}

fn map_gitlab_note_obj(
    obj: &Map<String, Value>,
    mr_url: &str,
    redact: &dyn Fn(&str) -> String,
) -> Option<Value> {
    let numeric_id = positive_int(obj.get("id"));
    let id = match numeric_id {
        Some(n) => n.to_string(),
        None => {
            let s = obj.get("id").and_then(Value::as_str)?.trim();
            if !is_valid_thread_id(s) {
                return None;
            }
            s.to_owned()
        }
    };
    let clean_mr_url = mr_url.trim_end_matches('/');
    let url = numeric_id.and_then(|n| {
        parse_http_url(clean_mr_url, true)?;
        let candidate = format!("{clean_mr_url}#note_{n}");
        (redact(&candidate) == candidate).then_some(candidate)
    });
    let author = map_gitlab_author(obj.get("author"), redact);
    let body = clip_comment_body(obj.get("body"), redact);
    let created_at = parse_iso_timestamp_ms(obj.get("created_at")).unwrap_or(0);
    let updated_at = parse_iso_timestamp_ms(obj.get("updated_at"));

    let mut out = Map::new();
    out.insert("id".into(), Value::String(id));
    out.insert("author".into(), author.unwrap_or(Value::Null));
    out.insert("body".into(), Value::String(body));
    out.insert("createdAt".into(), json!(created_at));
    if let Some(updated) = updated_at {
        out.insert("updatedAt".into(), json!(updated));
    }
    out.insert("url".into(), url.map_or(Value::Null, Value::String));
    Some(Value::Object(out))
}

pub(super) fn map_gitlab_discussions(
    raw: &Value,
    mr_url: &str,
    redact: &dyn Fn(&str) -> String,
) -> Result<Value, &'static str> {
    let items = raw.as_array().ok_or("request_failed")?;
    let mut truncated = items.len() >= MAX_DISCUSSION_THREADS;
    let mut budget = MAX_DISCUSSIONS_BUDGET;
    let mut threads = Vec::new();

    for item in items.iter().take(MAX_DISCUSSION_THREADS) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if !is_valid_gitlab_discussion_id(id) {
            continue;
        }
        let user_notes: Vec<&Map<String, Value>> = obj
            .get("notes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .filter(|note| note.get("system").and_then(Value::as_bool) != Some(true))
            .collect();
        if user_notes.is_empty() {
            continue;
        }

        let has_signal = user_notes.iter().any(|note| {
            note.get("resolvable").and_then(Value::as_bool) == Some(true)
                || matches!(
                    note.get("type").and_then(Value::as_str),
                    Some("DiffNote" | "DiscussionNote")
                )
                || note.get("position").is_some_and(Value::is_object)
        });
        if !has_signal {
            continue;
        }

        let comments: Vec<Value> = user_notes
            .iter()
            .take(MAX_DISCUSSION_COMMENTS_PER_THREAD)
            .filter_map(|note| map_gitlab_note_obj(note, mr_url, redact))
            .collect();
        if comments.is_empty() {
            continue;
        }

        let positioned = user_notes
            .iter()
            .copied()
            .find(|note| note.get("position").is_some_and(Value::is_object));
        let pos = positioned.and_then(|note| note.get("position").and_then(Value::as_object));
        let new_line = pos.and_then(|p| positive_int(p.get("new_line")));
        let old_line = pos.and_then(|p| positive_int(p.get("old_line")));
        let side = if new_line.is_some() {
            "RIGHT"
        } else if old_line.is_some() {
            "LEFT"
        } else {
            "RIGHT"
        };
        let line = new_line.or(old_line);
        let diff_path = pos.and_then(|p| {
            let primary = if side == "LEFT" {
                p.get("old_path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| p.get("new_path").and_then(Value::as_str))
            } else {
                p.get("new_path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| p.get("old_path").and_then(Value::as_str))
            };
            sanitize_diff_path_str(primary?, redact)
        });
        let raw_start = pos
            .and_then(|p| p.get("line_range").and_then(Value::as_object))
            .and_then(|lr| lr.get("start").and_then(Value::as_object))
            .and_then(|start| {
                if side == "LEFT" {
                    positive_int(start.get("old_line"))
                } else {
                    positive_int(start.get("new_line"))
                }
            });
        let start_line = line.and_then(|l| raw_start.filter(|&s| s < l));
        let outdated = positioned.and_then(|note| note.get("outdated").and_then(Value::as_bool))
            == Some(true)
            || (pos.is_some() && new_line.is_none() && old_line.is_none());

        let resolvable: Vec<&Map<String, Value>> = user_notes
            .iter()
            .copied()
            .filter(|note| note.get("resolvable").and_then(Value::as_bool) == Some(true))
            .collect();
        let can_toggle = !resolvable.is_empty();
        let resolved = can_toggle
            && resolvable
                .iter()
                .all(|note| note.get("resolved").and_then(Value::as_bool) == Some(true));

        let thread_cost = estimate_thread_budget(id, diff_path.as_deref(), &comments);
        budget -= thread_cost;
        if budget < 0 && !threads.is_empty() {
            truncated = true;
            break;
        }

        threads.push(json!({
            "id": id,
            "path": diff_path,
            "line": line,
            "startLine": start_line,
            "originalLine": line,
            "originalStartLine": start_line,
            "side": side,
            "resolved": resolved,
            "outdated": outdated,
            "canReply": true,
            "canResolve": can_toggle,
            "canUnresolve": can_toggle,
            "comments": comments,
        }));
    }

    let mut out = Map::new();
    out.insert("provider".into(), Value::String("gitlab".into()));
    out.insert("url".into(), Value::String(mr_url.to_owned()));
    out.insert("threads".into(), Value::Array(threads));
    if truncated {
        out.insert("truncated".into(), Value::Bool(true));
    }
    Ok(Value::Object(out))
}

pub(super) fn map_gitlab_resolve_result(
    raw: &Value,
    thread_id: &str,
    expected_resolved: bool,
) -> Result<Value, &'static str> {
    let obj = raw.as_object().ok_or("request_failed")?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_valid_gitlab_discussion_id(s))
        .unwrap_or(thread_id);
    let resolvable: Vec<&Map<String, Value>> = obj
        .get("notes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|note| {
            note.get("system").and_then(Value::as_bool) != Some(true)
                && note.get("resolvable").and_then(Value::as_bool) == Some(true)
        })
        .collect();
    let resolved = if !resolvable.is_empty() {
        resolvable
            .iter()
            .all(|note| note.get("resolved").and_then(Value::as_bool) == Some(true))
    } else {
        obj.get("resolved")
            .and_then(Value::as_bool)
            .unwrap_or(expected_resolved)
    };
    Ok(json!({ "id": id, "resolved": resolved }))
}

pub(super) fn map_gitlab_mr_meta(
    raw: &Value,
    expected_url: &str,
    is_oid: &dyn Fn(&str) -> bool,
) -> Result<PrHeadMeta, &'static str> {
    let obj = raw.as_object().ok_or("request_failed")?;
    if let Some(web_url) = obj
        .get("web_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !same_gitlab_mr_url(web_url, expected_url)
    {
        return Err("request_failed");
    }
    let base_ref = obj
        .get("target_branch")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_safe_git_ref_component(s))
        .map(str::to_owned);
    let head_ref = obj
        .get("source_branch")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let head_oid = obj
        .get("diff_refs")
        .and_then(Value::as_object)
        .and_then(|dr| dr.get("head_sha"))
        .and_then(Value::as_str)
        .or_else(|| obj.get("sha").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| is_oid(s))
        .map(str::to_owned);
    Ok(PrHeadMeta {
        base_ref,
        head_ref,
        head_oid,
    })
}

pub(super) fn map_gitlab_api_files(
    raw: &Value,
    head_oid: Option<&str>,
    redact: &dyn Fn(&str) -> String,
) -> Value {
    let Some(items) = raw.as_array() else {
        return json!({ "baseOid": Value::Null, "headOid": head_oid, "files": [] });
    };
    let mut parsed = Vec::with_capacity(items.len().min(MAX_PR_FILES));
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let path = obj
            .get("new_path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                obj.get("old_path")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            });
        let Some(path) = path else {
            continue;
        };
        let renamed = obj.get("renamed_file").and_then(Value::as_bool) == Some(true);
        let old_path = if renamed {
            obj.get("old_path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            None
        };
        let status = if obj.get("new_file").and_then(Value::as_bool) == Some(true) {
            "added"
        } else if obj.get("deleted_file").and_then(Value::as_bool) == Some(true) {
            "deleted"
        } else if renamed {
            "renamed"
        } else {
            "modified"
        };
        parsed.push(ChangedFile {
            path: path.to_owned(),
            old_path,
            status,
            insertions: None,
            deletions: None,
        });
    }
    project_pr_files(None, head_oid, parsed, redact)
}

// ---------------------------------------------------------------------------
// Git diff `--name-status -z` + `--numstat -z` parsing and projection
// ---------------------------------------------------------------------------

pub(super) fn parse_name_status_z(output: &str) -> Vec<ChangedFile> {
    let records: Vec<&str> = output.split('\0').collect();
    let mut files = Vec::new();
    let mut i = 0usize;
    while i < records.len() {
        let code = records[i].trim();
        let bytes = code.as_bytes();
        let valid_code = !bytes.is_empty()
            && bytes[0].is_ascii_uppercase()
            && bytes[1..].iter().all(u8::is_ascii_digit);
        if !valid_code {
            i += 1;
            continue;
        }
        let status = match bytes[0] {
            b'A' => "added",
            b'D' => "deleted",
            b'R' => "renamed",
            b'C' => "copied",
            b'T' => "typechange",
            b'U' => "conflicted",
            _ => "modified",
        };
        if matches!(status, "renamed" | "copied") {
            let old_path = records.get(i + 1).copied().unwrap_or("");
            let path = records.get(i + 2).copied().unwrap_or("");
            i += 3;
            if !old_path.is_empty() && !path.is_empty() {
                files.push(ChangedFile {
                    path: path.to_owned(),
                    old_path: Some(old_path.to_owned()),
                    status,
                    insertions: None,
                    deletions: None,
                });
            }
        } else {
            let path = records.get(i + 1).copied().unwrap_or("");
            i += 2;
            if !path.is_empty() {
                files.push(ChangedFile {
                    path: path.to_owned(),
                    old_path: None,
                    status,
                    insertions: None,
                    deletions: None,
                });
            }
        }
    }
    files
}

pub(super) fn parse_numstat_z(output: &str) -> HashMap<String, (Option<u64>, Option<u64>)> {
    let records: Vec<&str> = output.split('\0').collect();
    let mut counts = HashMap::new();
    let mut i = 0usize;
    while i < records.len() {
        let rec = records[i].strip_prefix('\n').unwrap_or(records[i]);
        let mut parts = rec.splitn(3, '\t');
        let (Some(ins_raw), Some(del_raw), Some(path_raw)) =
            (parts.next(), parts.next(), parts.next())
        else {
            i += 1;
            continue;
        };
        let is_count =
            |s: &str| s == "-" || (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        if !is_count(ins_raw) || !is_count(del_raw) {
            i += 1;
            continue;
        }
        let path = if path_raw.is_empty() {
            let next = records.get(i + 2).copied().unwrap_or("");
            i += 3;
            next
        } else {
            i += 1;
            path_raw
        };
        if path.is_empty() {
            continue;
        }
        let pair = if ins_raw == "-" || del_raw == "-" {
            (None, None)
        } else {
            (ins_raw.parse::<u64>().ok(), del_raw.parse::<u64>().ok())
        };
        counts.insert(path.to_owned(), pair);
    }
    counts
}

pub(super) fn with_line_counts(
    mut files: Vec<ChangedFile>,
    counts: &HashMap<String, (Option<u64>, Option<u64>)>,
) -> Vec<ChangedFile> {
    for file in &mut files {
        if let Some(&(ins, del)) = counts.get(&file.path) {
            file.insertions = ins;
            file.deletions = del;
        }
    }
    files
}

pub(super) fn project_pr_files(
    base_oid: Option<&str>,
    head_oid: Option<&str>,
    files: Vec<ChangedFile>,
    redact: &dyn Fn(&str) -> String,
) -> Value {
    let mut out = Vec::with_capacity(files.len().min(MAX_PR_FILES));
    let mut budget = LIST_BUDGET;
    for file in files {
        if out.len() >= MAX_PR_FILES {
            break;
        }
        if !is_valid_relative_path(&file.path, redact)
            || file
                .old_path
                .as_deref()
                .is_some_and(|old| !is_valid_relative_path(old, redact))
        {
            continue;
        }
        let cost =
            (utf16_len(&file.path) + file.old_path.as_deref().map_or(0, utf16_len) + 100) as isize;
        budget -= cost;
        if budget < 0 {
            break;
        }
        out.push(json!({
            "path": file.path,
            "oldPath": file.old_path,
            "status": file.status,
            "insertions": file.insertions,
            "deletions": file.deletions,
        }));
    }
    json!({
        "baseOid": base_oid,
        "headOid": head_oid,
        "files": out,
    })
}

fn estimate_thread_budget(id: &str, path: Option<&str>, comments: &[Value]) -> isize {
    let mut total = utf16_len(id) + path.map_or(0, utf16_len) + 192;
    for comment in comments {
        total += 160;
        if let Some(body) = comment.get("body").and_then(Value::as_str) {
            total += body.len();
        }
        if let Some(url) = comment.get("url").and_then(Value::as_str) {
            total += url.len();
        }
    }
    total as isize
}
