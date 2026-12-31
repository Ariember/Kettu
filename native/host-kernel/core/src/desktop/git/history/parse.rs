//! Machine-readable Git output parsers for commit history, refs, details,
//! co-author trailers, incoming logs, and pane path validation.

use std::collections::{HashMap, HashSet};

use super::filter::unquote_git_path;

const MAX_SAFE_JS_INTEGER: f64 = 9_007_199_254_740_991.0;
const MAX_PATH_U16: usize = 4_096;
const MAX_SEGMENT_U16: usize = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CoAuthor {
    pub(super) name: String,
    pub(super) email: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CommitHeader {
    pub(super) oid: String,
    pub(super) author_name: String,
    pub(super) author_email: String,
    pub(super) co_authors: Vec<CoAuthor>,
    pub(super) time: i64,
    pub(super) subject: String,
    pub(super) body: String,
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
pub(super) struct GraphLogEntry {
    pub(super) oid: String,
    pub(super) parents: Vec<String>,
    pub(super) author_name: String,
    pub(super) author_email: String,
    pub(super) co_authors: Vec<CoAuthor>,
    pub(super) time: i64,
    pub(super) commit_time: i64,
    pub(super) subject: String,
    pub(super) insertions: Option<u64>,
    pub(super) deletions: Option<u64>,
    pub(super) changed_paths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum GraphRefKind {
    Head = 0,
    Local = 1,
    Remote = 2,
    Tag = 3,
}

impl GraphRefKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Head => "head",
            Self::Local => "local",
            Self::Remote => "remote",
            Self::Tag => "tag",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GraphRef {
    pub(super) name: String,
    pub(super) kind: GraphRefKind,
    pub(super) current: bool,
    pub(super) covered_by_local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedGraphRefs {
    pub(super) refs_by_oid: HashMap<String, Vec<GraphRef>>,
    pub(super) known_refs: HashSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct IncomingLogEntry {
    pub(super) oid: String,
    pub(super) subject: String,
    pub(super) time: i64,
    pub(super) author_name: String,
    pub(super) author_email: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AuthorBatchEntry {
    pub(super) oid: String,
    pub(super) author_name: String,
    pub(super) author_email: String,
}

pub(super) fn is_js_whitespace(ch: char) -> bool {
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

pub(super) fn trim_js(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

pub(super) fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.bytes()
        .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}

pub(super) fn parse_git_timestamp(raw: &str) -> i64 {
    let trimmed = trim_js(raw);
    if trimmed.is_empty() {
        return 0;
    }
    if let Ok(value) = trimmed.parse::<i64>() {
        return value;
    }
    match trimmed.parse::<f64>() {
        Ok(value)
            if value.is_finite()
                && (-MAX_SAFE_JS_INTEGER..=MAX_SAFE_JS_INTEGER).contains(&value) =>
        {
            value as i64
        }
        _ => 0,
    }
}

pub(super) fn parse_parent_oids<O: Fn(&str) -> bool>(raw: &str, is_oid: &O) -> Vec<String> {
    let trimmed = trim_js(raw);
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed
        .split(is_js_whitespace)
        .filter(|oid| is_oid(oid))
        .map(str::to_owned)
        .collect()
}

pub(super) fn parse_oid_lines<O: Fn(&str) -> bool>(output: &str, is_oid: &O) -> HashSet<String> {
    output
        .split('\n')
        .filter_map(|line| {
            let trimmed = trim_js(line);
            is_oid(trimmed).then(|| trimmed.to_owned())
        })
        .collect()
}

fn is_folded_continuation(line: &str) -> bool {
    let mut chars = line.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first != ' ' && first != '\t' {
        return false;
    }
    chars
        .find(|&c| c != ' ' && c != '\t')
        .is_some_and(|c| !is_js_whitespace(c))
}

fn strip_co_authored_by_prefix(trimmed: &str) -> Option<&str> {
    const PREFIX: &str = "co-authored-by";
    if trimmed.len() <= PREFIX.len() || !trimmed.is_char_boundary(PREFIX.len()) {
        return None;
    }
    if !trimmed[..PREFIX.len()].eq_ignore_ascii_case(PREFIX) {
        return None;
    }
    let after = trimmed[PREFIX.len()..].trim_start_matches(is_js_whitespace);
    let value = after
        .strip_prefix(':')?
        .trim_start_matches(is_js_whitespace);
    (!value.is_empty()).then_some(value)
}

fn is_trailer_line(trimmed: &str) -> bool {
    if strip_co_authored_by_prefix(trimmed).is_some() {
        return true;
    }
    let bytes = trimmed.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    // Check `(cherry picked from commit <hex>)` (case-insensitive).
    const CHERRY_PREFIX: &str = "(cherry picked from commit ";
    if trimmed.len() > CHERRY_PREFIX.len() + 1
        && trimmed.is_char_boundary(CHERRY_PREFIX.len())
        && trimmed[..CHERRY_PREFIX.len()].eq_ignore_ascii_case(CHERRY_PREFIX)
        && let Some(hex) = trimmed[CHERRY_PREFIX.len()..].strip_suffix(')')
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return true;
    }
    // Standard trailer token: `[A-Za-z][A-Za-z0-9-]*`.
    if !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let mut i = 1usize;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
        i += 1;
    }
    let rest = &trimmed[i..];
    let after_ws = rest.trim_start_matches(is_js_whitespace);
    if let Some(after_colon) = after_ws.strip_prefix(':') {
        let val = after_colon.trim_start_matches(is_js_whitespace);
        return !val.is_empty();
    }
    if rest.len() > after_ws.len()
        && let Some(after_hash) = after_ws.strip_prefix('#')
    {
        return after_hash
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_digit);
    }
    false
}

fn parse_co_author_trailer(line: &str) -> Option<CoAuthor> {
    let payload = strip_co_authored_by_prefix(trim_js(line))?;
    let trimmed = trim_js(payload);
    let without_gt = trimmed.strip_suffix('>')?;
    let lt = without_gt.rfind('<')?;
    let email = trim_js(&without_gt[lt + 1..]);
    if email.is_empty() || email.contains(['<', '>']) || email.chars().any(is_js_whitespace) {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return None;
    }
    let mut name = trim_js(&without_gt[..lt]);
    if name.len() >= 2 && name.starts_with('"') && name.ends_with('"') {
        name = trim_js(&name[1..name.len() - 1]);
    }
    if name.is_empty() {
        return None;
    }
    Some(CoAuthor {
        name: name.to_owned(),
        email: email.to_owned(),
    })
}

/// Extracts `Co-authored-by: Name <email>` trailers from the trailing trailer
/// block in order, omitting the commit author's own e-mail and duplicates, and
/// returns the message body with those trailer lines removed.
pub(super) fn parse_commit_co_authors(
    raw_body: &str,
    author_email: &str,
) -> (String, Vec<CoAuthor>) {
    let normalized = raw_body.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();

    let Some(para_end) = lines.iter().rposition(|line| !trim_js(line).is_empty()) else {
        return (String::new(), Vec::new());
    };

    let mut para_start = para_end;
    while para_start > 0 && !trim_js(lines[para_start - 1]).is_empty() {
        para_start -= 1;
    }

    let mut trailer_start = para_end + 1;
    let mut idx = para_end;
    loop {
        let mut head = idx;
        while head > para_start && is_folded_continuation(lines[head]) {
            head -= 1;
        }
        let trimmed = trim_js(lines[head]);
        if is_trailer_line(trimmed) {
            trailer_start = head;
            if head == 0 {
                break;
            }
            idx = head - 1;
            continue;
        }
        break;
    }

    if trailer_start > para_end {
        return (trim_js(&normalized).to_owned(), Vec::new());
    }

    let mut seen_emails = HashSet::new();
    let normalized_author = trim_js(author_email).to_lowercase();
    if !normalized_author.is_empty() {
        seen_emails.insert(normalized_author);
    }

    let mut co_authors = Vec::new();
    let mut stripped = HashSet::new();
    for (i, &line) in lines
        .iter()
        .enumerate()
        .take(para_end + 1)
        .skip(trailer_start)
    {
        let Some(parsed) = parse_co_author_trailer(line) else {
            continue;
        };
        stripped.insert(i);
        let key = parsed.email.to_lowercase();
        if seen_emails.insert(key) {
            co_authors.push(parsed);
        }
    }

    if stripped.is_empty() {
        return (trim_js(&normalized).to_owned(), Vec::new());
    }

    let kept: Vec<&str> = lines
        .into_iter()
        .enumerate()
        .filter_map(|(i, line)| (!stripped.contains(&i)).then_some(line))
        .collect();
    (trim_js(&kept.join("\n")).to_owned(), co_authors)
}

pub(super) fn parse_commit_header<O: Fn(&str) -> bool>(
    output: &str,
    is_oid: &O,
) -> Option<CommitHeader> {
    let mut parts = output.splitn(6, '\0');
    let raw_oid = parts.next()?;
    let oid = trim_js(raw_oid);
    if oid.is_empty() || !is_oid(oid) {
        return None;
    }
    let _parents_raw = parts.next().unwrap_or("");
    let author_name = parts.next().unwrap_or("");
    let author_email = trim_js(parts.next().unwrap_or(""));
    let time_raw = parts.next().unwrap_or("");
    let message_raw = parts.next().unwrap_or("");

    let normalized = message_raw.replace("\r\n", "\n").replace('\r', "\n");
    let message = trim_js(&normalized);
    let (subject, raw_body) = match message.find('\n') {
        Some(idx) => (trim_js(&message[..idx]), &message[idx + 1..]),
        None => (message, ""),
    };
    let (body, co_authors) = parse_commit_co_authors(raw_body, author_email);

    Some(CommitHeader {
        oid: oid.to_owned(),
        author_name: author_name.to_owned(),
        author_email: author_email.to_owned(),
        co_authors,
        time: parse_git_timestamp(time_raw),
        subject: subject.to_owned(),
        body,
    })
}

fn is_status_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    !bytes.is_empty() && bytes[0].is_ascii_uppercase() && bytes[1..].iter().all(u8::is_ascii_digit)
}

fn status_of_letter(letter: u8) -> &'static str {
    match letter {
        b'A' => "added",
        b'D' => "deleted",
        b'R' => "renamed",
        b'C' => "copied",
        b'T' => "typechange",
        b'U' => "conflicted",
        _ => "modified",
    }
}

pub(super) fn parse_name_status_with_numstat(output: &str, numstat: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut iter = output.split('\0');
    while let Some(record) = iter.next() {
        let code = trim_js(record);
        if !is_status_code(code) {
            continue;
        }
        let status = status_of_letter(code.as_bytes()[0]);
        if status == "renamed" || status == "copied" {
            let old_path = iter.next();
            let path = iter.next();
            if let (Some(old_path), Some(path)) = (old_path, path)
                && !old_path.is_empty()
                && !path.is_empty()
            {
                files.push(ChangedFile {
                    path: path.to_owned(),
                    old_path: Some(old_path.to_owned()),
                    status,
                    insertions: None,
                    deletions: None,
                });
            }
        } else if let Some(path) = iter.next()
            && !path.is_empty()
        {
            files.push(ChangedFile {
                path: path.to_owned(),
                old_path: None,
                status,
                insertions: None,
                deletions: None,
            });
        }
    }

    if !numstat.is_empty() && !files.is_empty() {
        let counts = crate::git::parse_numstat_map(numstat);
        for file in &mut files {
            if file.status == "untracked" {
                continue;
            }
            if let Some(&(insertions, deletions)) = counts.get(file.path.as_str()) {
                file.insertions = insertions;
                file.deletions = deletions;
            }
        }
    }

    files
}

/// Validates a repository-relative path structurally, mirroring `validPath` in
/// `native/desktop/preview/live-git.ts` and `workingPath` in `working.ts`.
pub(super) fn valid_pane_path_structural(value: &str) -> bool {
    if value.is_empty()
        || utf16_len(value) > MAX_PATH_U16
        || value.contains('\\')
        || value.starts_with(':')
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return false;
    }
    value.split('/').all(|part| {
        if part.is_empty()
            || utf16_len(part) > MAX_SEGMENT_U16
            || part.ends_with('.')
            || part.ends_with(' ')
        {
            return false;
        }
        let stem = part
            .split_once('.')
            .map_or(part, |(name, _)| name.trim_end_matches(' '))
            .to_ascii_lowercase();
        let is_device = matches!(
            stem.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
        ) || stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|n| {
                let mut chars = n.chars();
                matches!(
                    (chars.next(), chars.next()),
                    (Some('0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'), None)
                )
            });
        let bytes = part.as_bytes();
        let is_git = part.eq_ignore_ascii_case(".git")
            || (bytes.len() > 4
                && bytes[..4].eq_ignore_ascii_case(b"git~")
                && bytes[4..].iter().all(u8::is_ascii_digit));
        !is_device && !is_git
    })
}

fn strip_edge_newlines(raw: &str) -> &str {
    let mut s = raw;
    loop {
        if let Some(rest) = s.strip_prefix("\r\n") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('\n') {
            s = rest;
        } else {
            break;
        }
    }
    loop {
        if let Some(rest) = s.strip_suffix("\r\n") {
            s = rest;
        } else if let Some(rest) = s.strip_suffix('\n') {
            s = rest;
        } else {
            break;
        }
    }
    s
}

fn parse_shortstat_counts(section: &str) -> Option<(u64, u64)> {
    let trimmed = trim_js(section);
    if trimmed.is_empty() {
        return None;
    }
    let mut insertions = 0u64;
    let mut deletions = 0u64;
    let mut matched = false;
    for part in trimmed.split(',') {
        let mut tokens = part.split_ascii_whitespace();
        let (Some(num), Some(label)) = (tokens.next(), tokens.next()) else {
            continue;
        };
        let Ok(n) = num.parse::<u64>() else {
            continue;
        };
        if label.starts_with("insertion") {
            insertions = n;
            matched = true;
        } else if label.starts_with("deletion") {
            deletions = n;
            matched = true;
        }
    }
    matched.then_some((insertions, deletions))
}

fn parse_numstat_section(section: &str, include_stats: bool) -> (Vec<String>, Option<(u64, u64)>) {
    let mut paths = Vec::new();
    let mut insertions = 0u64;
    let mut deletions = 0u64;
    let mut saw_numeric = false;

    for raw_line in section.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let Some((ins_str, rest)) = line.split_once('\t') else {
            continue;
        };
        let Some((del_str, raw_path)) = rest.split_once('\t') else {
            continue;
        };
        if !raw_path.is_empty() {
            paths.push(unquote_git_path(raw_path));
        }
        if include_stats
            && ins_str != "-"
            && del_str != "-"
            && let (Ok(ins), Ok(del)) = (ins_str.parse::<u64>(), del_str.parse::<u64>())
        {
            insertions = insertions.saturating_add(ins);
            deletions = deletions.saturating_add(del);
            saw_numeric = true;
        }
    }

    let stats = (include_stats && saw_numeric).then_some((insertions, deletions));
    (paths, stats)
}

pub(super) fn parse_graph_log<O: Fn(&str) -> bool>(
    output: &str,
    include_commit_time: bool,
    include_changed_paths: bool,
    include_stats: bool,
    zero_empty_shortstat: bool,
    is_oid: &O,
) -> Vec<GraphLogEntry> {
    let mut entries = Vec::new();
    for raw_record in output.split('\x1e') {
        let record = strip_edge_newlines(raw_record);
        if record.is_empty() {
            continue;
        }
        let (meta_part, stat_part) = match record.rfind('\x1f') {
            Some(sep) => (&record[..sep], Some(&record[sep + 1..])),
            None => (record, None),
        };
        let fields: Vec<&str> = meta_part.split('\0').collect();
        let Some(raw_oid) = fields.first() else {
            continue;
        };
        let oid = trim_js(raw_oid);
        if oid.is_empty() || !is_oid(oid) {
            continue;
        }
        let parents_raw = fields.get(1).copied().unwrap_or("");
        let author_name = fields.get(2).copied().unwrap_or("");
        let author_email = trim_js(fields.get(3).copied().unwrap_or(""));
        let Some(&time_raw) = fields.get(4) else {
            continue;
        };
        let time = parse_git_timestamp(time_raw);

        let (commit_time, subject_idx) = if include_commit_time {
            let ct = fields
                .get(5)
                .map(|raw| parse_git_timestamp(raw))
                .filter(|&v| v != 0)
                .unwrap_or(time);
            (ct, 6usize)
        } else {
            (time, 5usize)
        };
        let subject_raw = fields.get(subject_idx).copied().unwrap_or("");
        let subject = subject_raw.strip_suffix('\r').unwrap_or(subject_raw);
        let raw_body = if fields.len() > subject_idx + 1 {
            fields[subject_idx + 1..].join("\0")
        } else {
            String::new()
        };
        let co_authors = if raw_body.is_empty() {
            Vec::new()
        } else {
            parse_commit_co_authors(&raw_body, author_email).1
        };

        let mut insertions = None;
        let mut deletions = None;
        let mut changed_paths = None;

        if let Some(stat) = stat_part {
            if include_changed_paths {
                let (paths, stats) = parse_numstat_section(stat, include_stats);
                changed_paths = Some(paths);
                if let Some((ins, del)) = stats {
                    insertions = Some(ins);
                    deletions = Some(del);
                }
            } else if include_stats {
                if let Some((ins, del)) = parse_shortstat_counts(stat) {
                    insertions = Some(ins);
                    deletions = Some(del);
                } else if zero_empty_shortstat {
                    insertions = Some(0);
                    deletions = Some(0);
                }
            }
        }

        entries.push(GraphLogEntry {
            oid: oid.to_owned(),
            parents: parse_parent_oids(parents_raw, is_oid),
            author_name: author_name.to_owned(),
            author_email: author_email.to_owned(),
            co_authors,
            time,
            commit_time,
            subject: subject.to_owned(),
            insertions,
            deletions,
            changed_paths,
        });
    }
    entries
}

fn split_nul_newline(input: &str) -> Vec<&str> {
    let bytes = input.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\0' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                parts.push(&input[start..i]);
                i += 2;
                start = i;
                continue;
            }
            if i + 2 < bytes.len() && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                parts.push(&input[start..i]);
                i += 3;
                start = i;
                continue;
            }
        }
        i += 1;
    }
    parts.push(&input[start..]);
    parts
}

fn match_remote_name<'a>(remote_ref_rest: &'a str, sorted_remotes: &[&'a str]) -> &'a str {
    for &remote in sorted_remotes {
        if let Some(after) = remote_ref_rest.strip_prefix(remote)
            && after.starts_with('/')
        {
            return remote;
        }
    }
    match remote_ref_rest.split_once('/') {
        Some((prefix, _)) if !prefix.is_empty() => prefix,
        _ => remote_ref_rest,
    }
}

pub(super) fn parse_branch_graph_refs<O: Fn(&str) -> bool>(
    output: &str,
    current_branch: Option<&str>,
    detached_head_oid: Option<&str>,
    remotes: &[String],
    is_oid: &O,
) -> ParsedGraphRefs {
    struct ParsedRemoteRef<'a> {
        full_ref: &'a str,
        name: &'a str,
        remote: &'a str,
        branch: &'a str,
        target_oid: &'a str,
    }

    let mut refs_by_oid: HashMap<String, Vec<GraphRef>> = HashMap::new();
    let mut known_refs: HashSet<String> = HashSet::new();
    let mut sorted_remotes: Vec<&str> = remotes.iter().map(String::as_str).collect();
    sorted_remotes.sort_by_key(|r| std::cmp::Reverse(r.len()));

    let mut local_by_name: HashMap<&str, &str> = HashMap::new();
    let mut covered_remote_refs: HashSet<&str> = HashSet::new();
    let mut upstream_by_remote_ref: HashMap<&str, &str> = HashMap::new();
    let mut parsed_remotes: Vec<ParsedRemoteRef<'_>> = Vec::new();

    for raw_record in split_nul_newline(output) {
        let mut record = raw_record;
        while let Some(rest) = record
            .strip_prefix("\r\n")
            .or_else(|| record.strip_prefix('\n'))
        {
            record = rest;
        }
        if record.is_empty() {
            continue;
        }
        let mut parts = record.split('\0');
        let refname = parts.next().unwrap_or("");
        let oid = parts.next().unwrap_or("");
        let peeled_oid = parts.next().unwrap_or("");
        let symref = parts.next().unwrap_or("");
        let upstream = parts.next().unwrap_or("");
        let track_short = parts.next().unwrap_or("");

        if !symref.is_empty() {
            continue;
        }
        let target_oid = trim_js(if !peeled_oid.is_empty() {
            peeled_oid
        } else {
            oid
        });
        if !is_oid(target_oid) {
            continue;
        }

        if let Some(name) = refname.strip_prefix("refs/heads/") {
            known_refs.insert(refname.to_owned());
            local_by_name.insert(name, target_oid);
            refs_by_oid
                .entry(target_oid.to_owned())
                .or_default()
                .push(GraphRef {
                    name: name.to_owned(),
                    kind: GraphRefKind::Local,
                    current: current_branch == Some(name),
                    covered_by_local: false,
                });
            if upstream.starts_with("refs/remotes/") {
                if track_short == "=" || track_short == ">" {
                    covered_remote_refs.insert(upstream);
                } else {
                    upstream_by_remote_ref.insert(upstream, target_oid);
                }
            }
        } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
            known_refs.insert(refname.to_owned());
            let remote = match_remote_name(name, &sorted_remotes);
            let branch = name
                .strip_prefix(remote)
                .and_then(|rest| rest.strip_prefix('/'))
                .unwrap_or(name);
            parsed_remotes.push(ParsedRemoteRef {
                full_ref: refname,
                name,
                remote,
                branch,
                target_oid,
            });
        } else if let Some(name) = refname.strip_prefix("refs/tags/") {
            known_refs.insert(refname.to_owned());
            refs_by_oid
                .entry(target_oid.to_owned())
                .or_default()
                .push(GraphRef {
                    name: name.to_owned(),
                    kind: GraphRefKind::Tag,
                    current: false,
                    covered_by_local: false,
                });
        }
    }

    let remote_count = if !remotes.is_empty() {
        remotes.len()
    } else {
        let unique: HashSet<&str> = parsed_remotes.iter().map(|e| e.remote).collect();
        unique.len()
    };

    for entry in parsed_remotes {
        let covered = covered_remote_refs.contains(entry.full_ref)
            || upstream_by_remote_ref.get(entry.full_ref) == Some(&entry.target_oid)
            || (remote_count <= 1 && local_by_name.get(entry.branch) == Some(&entry.target_oid));
        refs_by_oid
            .entry(entry.target_oid.to_owned())
            .or_default()
            .push(GraphRef {
                name: entry.name.to_owned(),
                kind: GraphRefKind::Remote,
                current: false,
                covered_by_local: covered,
            });
    }

    if let Some(detached_oid) = detached_head_oid
        && is_oid(detached_oid)
    {
        refs_by_oid
            .entry(detached_oid.to_owned())
            .or_default()
            .push(GraphRef {
                name: "HEAD".to_owned(),
                kind: GraphRefKind::Head,
                current: true,
                covered_by_local: false,
            });
    }

    for list in refs_by_oid.values_mut() {
        list.sort_by(|a, b| {
            b.current
                .cmp(&a.current)
                .then_with(|| a.kind.cmp(&b.kind))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
    }

    ParsedGraphRefs {
        refs_by_oid,
        known_refs,
    }
}

/// Extracts configured remote names from `git config -z --list` output in
/// first-seen order (matches `git remote` without requiring a new allowlist verb).
pub(super) fn parse_config_remotes(output: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut remotes = Vec::new();
    for record in output.split('\0') {
        if record.is_empty() {
            continue;
        }
        let key = record.split_once('\n').map_or(record, |(k, _)| k);
        let Some(rest) = key.strip_prefix("remote.") else {
            continue;
        };
        let Some((name, subkey)) = rest.rsplit_once('.') else {
            continue;
        };
        if name.is_empty()
            || !matches!(
                subkey,
                "url" | "pushurl" | "fetch" | "push" | "mirror" | "vcs"
            )
        {
            continue;
        }
        if seen.insert(name.to_owned()) {
            remotes.push(name.to_owned());
        }
    }
    remotes
}

pub(super) fn parse_incoming_log<O: Fn(&str) -> bool>(
    output: &str,
    is_oid: &O,
) -> Vec<IncomingLogEntry> {
    let mut entries = Vec::new();
    for line in output.split('\n') {
        let mut parts = line.split('\0');
        let (Some(raw_oid), Some(subject_raw), Some(time_raw)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let oid = trim_js(raw_oid);
        if oid.is_empty() || !is_oid(oid) {
            continue;
        }
        let subject = subject_raw.strip_suffix('\r').unwrap_or(subject_raw);
        let author_raw = parts.next().unwrap_or("");
        let author = author_raw.strip_suffix('\r').unwrap_or(author_raw);
        let email_raw = parts.next().unwrap_or("");
        let email = trim_js(email_raw.strip_suffix('\r').unwrap_or(email_raw));
        entries.push(IncomingLogEntry {
            oid: oid.to_owned(),
            subject: subject.to_owned(),
            time: parse_git_timestamp(time_raw),
            author_name: author.to_owned(),
            author_email: email.to_owned(),
        });
    }
    entries
}

pub(super) fn parse_author_batch<O: Fn(&str) -> bool>(
    output: &str,
    is_oid: &O,
) -> Vec<AuthorBatchEntry> {
    let mut entries = Vec::new();
    for raw_record in output.split('\x1e') {
        let record = strip_edge_newlines(raw_record);
        if record.is_empty() {
            continue;
        }
        let mut parts = record.split('\0');
        let Some(raw_oid) = parts.next() else {
            continue;
        };
        let oid = trim_js(raw_oid);
        if oid.is_empty() || !is_oid(oid) {
            continue;
        }
        let author_raw = parts.next().unwrap_or("");
        let author = author_raw.strip_suffix('\r').unwrap_or(author_raw);
        let email_raw = parts.next().unwrap_or("");
        let email = trim_js(email_raw.strip_suffix('\r').unwrap_or(email_raw));
        entries.push(AuthorBatchEntry {
            oid: oid.to_owned(),
            author_name: author.to_owned(),
            author_email: email.to_owned(),
        });
    }
    entries
}
