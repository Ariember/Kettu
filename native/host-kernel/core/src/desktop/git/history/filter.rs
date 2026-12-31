//! Validation, normalization, and option-safe Git CLI argument construction
//! for paginated and filtered repository commit history (`graph`).
//!
//! Mirrors `src/shared/git.ts`, `src/shared/git-graph-filter.ts`,
//! `src/agent-host/git/graph-filter.ts`, and `native/desktop/preview/live-git.ts`.

use serde_json::{Map, Value};
use std::collections::HashSet;

use super::INVALID_REQUEST;
use super::parse::{trim_js, utf16_len};

pub(super) const GIT_GRAPH_DEFAULT_LIMIT: usize = 80;
pub(super) const GIT_GRAPH_MAX_LIMIT: usize = 200;
pub(super) const GIT_GRAPH_MAX_SKIP: usize = 100_000;
pub(super) const GIT_GRAPH_FILTER_MAX_ITEMS: usize = 8;
pub(super) const GIT_GRAPH_FILTER_MAX_VALUE_LENGTH: usize = 256;
pub(super) const GIT_GRAPH_FILTER_MIN_TIMESTAMP_MS: i64 = 0;
pub(super) const GIT_GRAPH_FILTER_MAX_TIMESTAMP_MS: i64 = 8_640_000_000_000_000;
const MAX_REF_NAME_LENGTH: usize = 250;
const MAX_REQUEST_ID_LENGTH: usize = 128;
const TRAILER_CO_AUTHOR_PREFIX: &str = "^[[:space:]]*Co-authored-by:.*";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GraphOptions {
    pub(super) limit: usize,
    pub(super) skip: usize,
    pub(super) head: bool,
    pub(super) git_ref: Option<String>,
    pub(super) stats: bool,
    pub(super) filter: Option<NormalizedFilter>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NormalizedFilter {
    pub(super) messages: Vec<String>,
    pub(super) authors: Vec<String>,
    pub(super) paths: Vec<String>,
    pub(super) text: Option<String>,
    pub(super) since: Option<i64>,
    pub(super) until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AuthorQueryClause {
    pub(super) primary_author: Option<String>,
    pub(super) co_authors: Vec<String>,
}

pub(super) struct LogArgsOptions<'a> {
    pub(super) rev_args: &'a [&'a str],
    pub(super) skip: usize,
    pub(super) max_count: usize,
    pub(super) stats: bool,
    pub(super) filter: Option<&'a NormalizedFilter>,
    pub(super) author_clause: Option<&'a AuthorQueryClause>,
    pub(super) include_changed_paths: bool,
    pub(super) include_commit_time: bool,
}

pub(super) fn parse_graph_options(data: &Value) -> Result<GraphOptions, &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;

    let limit = match obj.get("limit") {
        Some(Value::Null) => GIT_GRAPH_DEFAULT_LIMIT,
        Some(val) => {
            let n = json_exact_i64(val).ok_or(INVALID_REQUEST)?;
            if n < 1 || n > GIT_GRAPH_MAX_LIMIT as i64 {
                return Err(INVALID_REQUEST);
            }
            n as usize
        }
        None => return Err(INVALID_REQUEST),
    };

    let skip = match obj.get("skip") {
        Some(Value::Null) => 0,
        Some(val) => {
            let n = json_exact_i64(val).ok_or(INVALID_REQUEST)?;
            if n < 0 || n > GIT_GRAPH_MAX_SKIP as i64 {
                return Err(INVALID_REQUEST);
            }
            n as usize
        }
        None => return Err(INVALID_REQUEST),
    };

    let raw_head = match obj.get("head") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(INVALID_REQUEST),
    };

    let git_ref = match obj.get("ref") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if !is_valid_graph_ref(s) {
                return Err(INVALID_REQUEST);
            }
            Some(s.clone())
        }
        Some(_) => return Err(INVALID_REQUEST),
    };

    let stats = match obj.get("stats") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(INVALID_REQUEST),
    };

    match obj.get("requestId") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if utf16_len(s) <= MAX_REQUEST_ID_LENGTH => {}
        Some(_) => return Err(INVALID_REQUEST),
    }

    let filter = match obj.get("filter") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => normalize_filter(map)?,
        Some(_) => return Err(INVALID_REQUEST),
    };

    Ok(GraphOptions {
        limit,
        skip,
        head: if git_ref.is_some() { false } else { raw_head },
        git_ref,
        stats,
        filter,
    })
}

fn json_exact_i64(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    if let Some(u) = value.as_u64() {
        return i64::try_from(u).ok();
    }
    None
}

fn normalize_filter(map: &Map<String, Value>) -> Result<Option<NormalizedFilter>, &'static str> {
    for key in map.keys() {
        if !matches!(
            key.as_str(),
            "messages" | "authors" | "paths" | "text" | "since" | "until"
        ) {
            return Err(INVALID_REQUEST);
        }
    }

    let messages = normalize_string_array(map.get("messages"))?;
    let authors = normalize_string_array(map.get("authors"))?;
    let paths = normalize_string_array(map.get("paths"))?;

    let text = match map.get("text") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if !is_valid_filter_value(s, true) {
                return Err(INVALID_REQUEST);
            }
            Some(s.clone())
        }
        Some(_) => return Err(INVALID_REQUEST),
    };

    let since = normalize_timestamp(map.get("since"))?;
    let until = normalize_timestamp(map.get("until"))?;

    if messages.is_empty()
        && authors.is_empty()
        && paths.is_empty()
        && text.is_none()
        && since.is_none()
        && until.is_none()
    {
        return Ok(None);
    }

    Ok(Some(NormalizedFilter {
        messages,
        authors,
        paths,
        text,
        since,
        until,
    }))
}

fn normalize_string_array(raw: Option<&Value>) -> Result<Vec<String>, &'static str> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let arr = val.as_array().ok_or(INVALID_REQUEST)?;
    if arr.len() > GIT_GRAPH_FILTER_MAX_ITEMS {
        return Err(INVALID_REQUEST);
    }
    let mut seen = HashSet::with_capacity(arr.len());
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or(INVALID_REQUEST)?;
        if !is_valid_filter_value(s, false) {
            return Err(INVALID_REQUEST);
        }
        let trimmed = trim_js(s);
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

fn normalize_timestamp(raw: Option<&Value>) -> Result<Option<i64>, &'static str> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let ts = json_exact_i64(val).ok_or(INVALID_REQUEST)?;
    if !(GIT_GRAPH_FILTER_MIN_TIMESTAMP_MS..=GIT_GRAPH_FILTER_MAX_TIMESTAMP_MS).contains(&ts) {
        return Err(INVALID_REQUEST);
    }
    Ok(Some(ts))
}

pub(super) fn is_valid_filter_value(value: &str, allow_tab: bool) -> bool {
    let len = utf16_len(value);
    if len == 0 || len > GIT_GRAPH_FILTER_MAX_VALUE_LENGTH || trim_js(value).is_empty() {
        return false;
    }
    !value.chars().any(|ch| {
        let code = ch as u32;
        if allow_tab && code == 0x09 {
            return false;
        }
        code <= 0x1F || code == 0x7F
    })
}

pub(super) fn is_valid_ref_segment_name(name: &str) -> bool {
    let len = utf16_len(name);
    if len == 0 || len > MAX_REF_NAME_LENGTH || name == "@" || name == "HEAD" {
        return false;
    }
    if name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.contains("..")
        || name.contains("@{")
        || name.contains("//")
    {
        return false;
    }
    if name
        .chars()
        .any(|c| c <= ' ' || c == '\x7f' || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
    {
        return false;
    }
    name.split('/')
        .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

pub(super) fn is_valid_graph_ref(git_ref: &str) -> bool {
    if let Some(rest) = git_ref.strip_prefix("refs/heads/") {
        return is_valid_ref_segment_name(rest);
    }
    if let Some(rest) = git_ref.strip_prefix("refs/remotes/") {
        return rest.contains('/') && is_valid_ref_segment_name(rest);
    }
    if let Some(rest) = git_ref.strip_prefix("refs/tags/") {
        return is_valid_ref_segment_name(rest);
    }
    false
}

pub(super) fn escape_posix_ere(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(
            ch,
            '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Escapes Git fnmatch pathspec wildcards using bracket classes so path
/// substring filters stay literal on Windows (where `\` is normalized to `/`).
pub(super) fn escape_pathspec_wildcards(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '*' | '?' | '[') {
            out.push('[');
            out.push(ch);
            out.push(']');
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn build_pathspec_arg(raw_path: &str) -> String {
    format!(":(icase)*{}*", escape_pathspec_wildcards(raw_path))
}

pub(super) fn build_author_query_clauses(authors: &[String]) -> Vec<AuthorQueryClause> {
    if authors.is_empty() {
        return vec![AuthorQueryClause {
            primary_author: None,
            co_authors: Vec::new(),
        }];
    }
    let mut clauses = Vec::with_capacity(authors.len() + 1);
    for (idx, primary) in authors.iter().enumerate() {
        let co_authors = authors
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != idx)
            .map(|(_, a)| a.clone())
            .collect();
        clauses.push(AuthorQueryClause {
            primary_author: Some(primary.clone()),
            co_authors,
        });
    }
    clauses.push(AuthorQueryClause {
        primary_author: None,
        co_authors: authors.to_vec(),
    });
    clauses
}

pub(super) fn pick_primary_path(paths: &[String]) -> Option<&str> {
    let mut best: Option<&str> = None;
    for path in paths {
        if best.is_none_or(|b| path.len() > b.len()) {
            best = Some(path.as_str());
        }
    }
    best
}

/// Formats a Unix millisecond timestamp in UTC as ISO 8601 matching JS `Date.prototype.toISOString()`.
pub(super) fn format_iso8601_utc_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1_000);
    let millis = ms.rem_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let rem_secs = secs.rem_euclid(86_400);
    let hour = rem_secs / 3_600;
    let minute = (rem_secs % 3_600) / 60;
    let second = rem_secs % 60;

    // Howard Hinnant's civil-from-days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    if (0..=9_999).contains(&year) {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    } else if year >= 0 {
        format!("+{year:06}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    } else {
        let abs_y = year.unsigned_abs();
        format!("-{abs_y:06}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    }
}

pub(super) fn build_branch_graph_log_args(options: &LogArgsOptions<'_>) -> Vec<String> {
    let mut args = Vec::with_capacity(24);
    args.push("log".to_owned());
    args.extend(options.rev_args.iter().map(|s| (*s).to_owned()));

    if options.filter.is_none() {
        args.push("--date-order".to_owned());
    }

    args.push("--no-show-signature".to_owned());
    args.push("--encoding=UTF-8".to_owned());
    args.push(format!("--skip={}", options.skip));
    args.push(format!("--max-count={}", options.max_count));

    let empty_clause = AuthorQueryClause {
        primary_author: None,
        co_authors: Vec::new(),
    };
    let clause = options.author_clause.unwrap_or(&empty_clause);

    if let Some(filter) = options.filter {
        let uses_ere = !clause.co_authors.is_empty();
        let has_author_or_message = clause.primary_author.is_some()
            || !clause.co_authors.is_empty()
            || !filter.messages.is_empty();

        if has_author_or_message {
            args.push("--regexp-ignore-case".to_owned());
            args.push(if uses_ere {
                "--extended-regexp".to_owned()
            } else {
                "--fixed-strings".to_owned()
            });
            let grep_count = clause.co_authors.len() + filter.messages.len();
            if grep_count > 1 || (grep_count > 0 && clause.primary_author.is_some()) {
                args.push("--all-match".to_owned());
            }
            if let Some(primary) = clause.primary_author.as_deref() {
                let pattern = if uses_ere {
                    escape_posix_ere(primary)
                } else {
                    primary.to_owned()
                };
                args.push(format!("--author={pattern}"));
            }
            for co_author in &clause.co_authors {
                args.push(format!(
                    "--grep={TRAILER_CO_AUTHOR_PREFIX}{}",
                    escape_posix_ere(co_author)
                ));
            }
            for message in &filter.messages {
                let pattern = if uses_ere {
                    escape_posix_ere(message)
                } else {
                    message.clone()
                };
                args.push(format!("--grep={pattern}"));
            }
        }

        if let Some(text) = filter.text.as_deref() {
            // Single combined `-S<value>` prevents values starting with `-` from acting as flags.
            args.push(format!("-S{text}"));
        }

        if let Some(since) = filter.since {
            args.push(format!("--since={}", format_iso8601_utc_ms(since)));
        }
        if let Some(until) = filter.until {
            args.push(format!("--until={}", format_iso8601_utc_ms(until)));
        }
    }

    let time_fields = if options.include_commit_time {
        "%at%x00%ct"
    } else {
        "%at"
    };
    let record_fields = format!("%H%x00%P%x00%an%x00%ae%x00{time_fields}%x00%s%x00%b");

    if options.include_changed_paths {
        args.push("--diff-merges=first-parent".to_owned());
        args.push("--full-diff".to_owned());
        args.push("--numstat".to_owned());
        args.push(format!("--format=%x1e{record_fields}%x1f"));
    } else if options.stats {
        args.push("--diff-merges=first-parent".to_owned());
        args.push("--shortstat".to_owned());
        args.push(format!("--format=%x1e{record_fields}%x1f"));
    } else {
        args.push(format!("--format={record_fields}%x1e"));
    }

    args.push("--".to_owned());

    if let Some(filter) = options.filter
        && !filter.paths.is_empty()
    {
        let primary = if options.include_changed_paths {
            pick_primary_path(&filter.paths)
        } else {
            filter.paths.first().map(String::as_str)
        };
        if let Some(path) = primary {
            args.push(build_pathspec_arg(path));
        }
    }

    args
}

/// Decodes a Git C-quoted path (including `\NNN` UTF-8 octal byte escapes so
/// non-ASCII paths match even without `core.quotepath=false`).
pub(super) fn unquote_git_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' || bytes[bytes.len() - 1] != b'"' {
        return raw.to_owned();
    }
    let inner = &bytes[1..bytes.len() - 1];
    let mut out = Vec::with_capacity(inner.len());
    let mut i = 0usize;
    while i < inner.len() {
        let b = inner[i];
        if b != b'\\' || i + 1 >= inner.len() {
            out.push(b);
            i += 1;
            continue;
        }
        i += 1;
        let next = inner[i];
        if (b'0'..=b'3').contains(&next)
            && i + 2 < inner.len()
            && (b'0'..=b'7').contains(&inner[i + 1])
            && (b'0'..=b'7').contains(&inner[i + 2])
        {
            let val = ((next - b'0') << 6) | ((inner[i + 1] - b'0') << 3) | (inner[i + 2] - b'0');
            out.push(val);
            i += 3;
            continue;
        }
        match next {
            b'\\' | b'"' => out.push(next),
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0b),
            other => out.push(other),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn commit_matches_all_paths(
    changed_paths: &[String],
    required_paths: &[String],
) -> bool {
    if required_paths.len() <= 1 {
        return true;
    }
    let lowered: Vec<String> = changed_paths.iter().map(|p| p.to_lowercase()).collect();
    for needle in required_paths {
        let q = needle.to_lowercase();
        if !lowered.iter().any(|p| p.contains(&q)) {
            return false;
        }
    }
    true
}
