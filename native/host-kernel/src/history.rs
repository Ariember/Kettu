//! Git history, ref, commit header, diff summary, and tag parsers for the native host kernel.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serde_json::Value;

use crate::git::parse_numstat_map;
use crate::js_text::{is_js_whitespace, trim_js};

const MAX_SAFE_JS_INTEGER: f64 = 9_007_199_254_740_991.0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct LogLine {
    oid: String,
    subject: String,
    time: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthoredLogLine {
    oid: String,
    subject: String,
    time: i64,
    author: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommitHeader {
    oid: String,
    parents: Vec<String>,
    author_name: String,
    author_email: String,
    time: i64,
    subject: String,
    body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChangedFile {
    path: String,
    old_path: Option<String>,
    status: &'static str,
    insertions: Option<u64>,
    deletions: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphLogEntry {
    oid: String,
    parents: Vec<String>,
    author_name: String,
    author_email: String,
    time: i64,
    subject: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum BranchGraphRefKind {
    Head,
    Local,
    Remote,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct BranchGraphRef {
    name: String,
    kind: BranchGraphRefKind,
    current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestCommit {
    subject: String,
    body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PushTag {
    name: String,
    oid: String,
    annotated: bool,
}

pub fn run(method: &str, input: Value) -> Result<Value, String> {
    let output = input["output"].as_str().ok_or("Missing Git output")?;
    let parsed = match method {
        "history.parseLog" => serde_json::to_value(parse_log(output)),
        "history.parseAuthoredLog" => serde_json::to_value(parse_authored_log(output)),
        "history.parseOidLines" => serde_json::to_value(parse_oid_lines(output)),
        "history.parseCommitHeader" => serde_json::to_value(parse_commit_header(output)),
        "history.parseNameStatusWithNumstat" => serde_json::to_value(
            parse_name_status_with_numstat(output, input["numstat"].as_str()),
        ),
        "history.parseBranchGraphLog" => serde_json::to_value(parse_branch_graph_log(output)),
        "history.parseBranchGraphRefs" => serde_json::to_value(parse_branch_graph_refs(
            output,
            input["currentBranch"].as_str(),
            input["detachedHeadOid"].as_str(),
        )),
        "history.parsePullRequestCommits" => {
            serde_json::to_value(parse_pull_request_commits(output))
        }
        "history.parseLocalTags" => serde_json::to_value(parse_local_tags(output)),
        "history.parseRemoteTagNames" => serde_json::to_value(parse_remote_tag_names(output)),
        _ => return Err("unknown history operation".into()),
    };
    parsed.map_err(|_| "Could not encode Git history".into())
}

fn is_oid(s: &str) -> bool {
    let len = s.len();
    (40..=64).contains(&len)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// Mirrors `Number(raw) || 0` for Unix timestamps emitted by git (`%at` / `%ct`).
fn parse_git_timestamp(raw: &str) -> i64 {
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

fn parse_parent_oids(raw: &str) -> Vec<String> {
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

fn parse_log(output: &str) -> Vec<LogLine> {
    let mut lines = Vec::new();
    for line in output.split('\n') {
        let mut parts = line.split('\0');
        let Some(oid) = parts.next() else {
            continue;
        };
        let Some(subject) = parts.next() else {
            continue;
        };
        let Some(time) = parts.next() else {
            continue;
        };
        if oid.is_empty() {
            continue;
        }
        lines.push(LogLine {
            oid: oid.to_owned(),
            subject: subject.strip_suffix('\r').unwrap_or(subject).to_owned(),
            time: parse_git_timestamp(time),
        });
    }
    lines
}

fn parse_authored_log(output: &str) -> Vec<AuthoredLogLine> {
    let mut lines = Vec::new();
    for line in output.split('\n') {
        let mut parts = line.split('\0');
        let Some(oid) = parts.next() else {
            continue;
        };
        let Some(subject) = parts.next() else {
            continue;
        };
        let Some(time) = parts.next() else {
            continue;
        };
        if oid.is_empty() {
            continue;
        }
        let author = parts.next().unwrap_or("");
        lines.push(AuthoredLogLine {
            oid: oid.to_owned(),
            subject: subject.strip_suffix('\r').unwrap_or(subject).to_owned(),
            time: parse_git_timestamp(time),
            author: author.strip_suffix('\r').unwrap_or(author).to_owned(),
        });
    }
    lines
}

fn parse_oid_lines(output: &str) -> Vec<String> {
    output
        .split('\n')
        .filter_map(|line| {
            let trimmed = trim_js(line);
            is_oid(trimmed).then(|| trimmed.to_owned())
        })
        .collect()
}

fn parse_commit_header(output: &str) -> Option<CommitHeader> {
    let mut parts = output.splitn(6, '\0');
    let raw_oid = parts.next()?;
    if raw_oid.is_empty() {
        return None;
    }
    let oid = trim_js(raw_oid);
    if !is_oid(oid) {
        return None;
    }
    let parents_raw = parts.next().unwrap_or("");
    let author_name = parts.next().unwrap_or("");
    let author_email = parts.next().unwrap_or("");
    let time_raw = parts.next().unwrap_or("");
    let message_raw = parts.next().unwrap_or("");

    let normalized = message_raw.replace("\r\n", "\n");
    let message = trim_js(&normalized);
    let (subject, body) = match message.find('\n') {
        Some(idx) => (trim_js(&message[..idx]), trim_js(&message[idx + 1..])),
        None => (message, ""),
    };

    Some(CommitHeader {
        oid: oid.to_owned(),
        parents: parse_parent_oids(parents_raw),
        author_name: author_name.to_owned(),
        author_email: author_email.to_owned(),
        time: parse_git_timestamp(time_raw),
        subject: subject.to_owned(),
        body: body.to_owned(),
    })
}

fn is_status_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_uppercase()
        && bytes[1..].iter().all(|b| b.is_ascii_digit())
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

fn parse_name_status_with_numstat(output: &str, numstat: Option<&str>) -> Vec<ChangedFile> {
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

    if let Some(numstat_output) = numstat
        && !numstat_output.is_empty()
        && !files.is_empty()
    {
        let counts = parse_numstat_map(numstat_output);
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

// Mirrors JS `.replace(/^\r?\n+|\r?\n+$/g, '')`.
fn strip_edge_newlines(raw: &str) -> &str {
    let mut s = if let Some(rest) = raw.strip_prefix("\r\n") {
        rest.trim_start_matches('\n')
    } else {
        raw.trim_start_matches('\n')
    };
    let without_trailing_lf = s.trim_end_matches('\n');
    if without_trailing_lf.len() < s.len() {
        s = without_trailing_lf
            .strip_suffix('\r')
            .unwrap_or(without_trailing_lf);
    }
    s
}

fn parse_branch_graph_log(output: &str) -> Vec<GraphLogEntry> {
    let mut entries = Vec::new();
    for raw_record in output.split('\x1e') {
        let record = strip_edge_newlines(raw_record);
        if record.is_empty() {
            continue;
        }
        let mut parts = record.splitn(6, '\0');
        let Some(raw_oid) = parts.next() else {
            continue;
        };
        let Some(parents_raw) = parts.next() else {
            continue;
        };
        let Some(author_name) = parts.next() else {
            continue;
        };
        let Some(author_email) = parts.next() else {
            continue;
        };
        let Some(time_raw) = parts.next() else {
            continue;
        };
        if raw_oid.is_empty() {
            continue;
        }
        let oid = trim_js(raw_oid);
        if !is_oid(oid) {
            continue;
        }
        let subject_raw = parts.next().unwrap_or("");
        entries.push(GraphLogEntry {
            oid: oid.to_owned(),
            parents: parse_parent_oids(parents_raw),
            author_name: author_name.to_owned(),
            author_email: trim_js(author_email).to_owned(),
            time: parse_git_timestamp(time_raw),
            subject: subject_raw
                .strip_suffix('\r')
                .unwrap_or(subject_raw)
                .to_owned(),
        });
    }
    entries
}

// Mirrors JS `output.split(/\0\r?\n/)`.
fn split_nul_newline(input: &str) -> Vec<&str> {
    let bytes = input.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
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

fn push_graph_ref(
    index_by_oid: &mut HashMap<String, usize>,
    entries: &mut Vec<(String, Vec<BranchGraphRef>)>,
    oid: &str,
    item: BranchGraphRef,
) {
    if let Some(&idx) = index_by_oid.get(oid) {
        entries[idx].1.push(item);
    } else {
        let idx = entries.len();
        let owned = oid.to_owned();
        index_by_oid.insert(owned.clone(), idx);
        entries.push((owned, vec![item]));
    }
}

fn parse_branch_graph_refs(
    output: &str,
    current_branch: Option<&str>,
    detached_head_oid: Option<&str>,
) -> Vec<(String, Vec<BranchGraphRef>)> {
    let mut index_by_oid: HashMap<String, usize> = HashMap::new();
    let mut entries: Vec<(String, Vec<BranchGraphRef>)> = Vec::new();

    for raw_record in split_nul_newline(output) {
        let record = if let Some(rest) = raw_record.strip_prefix("\r\n") {
            rest.trim_start_matches('\n')
        } else {
            raw_record.trim_start_matches('\n')
        };
        if record.is_empty() {
            continue;
        }
        let mut parts = record.split('\0');
        let refname = parts.next().unwrap_or("");
        let oid = parts.next().unwrap_or("");
        let peeled_oid = parts.next().unwrap_or("");
        let symref = parts.next().unwrap_or("");
        if !symref.is_empty() {
            continue;
        }
        let target_raw = if !peeled_oid.is_empty() {
            peeled_oid
        } else {
            oid
        };
        let target_oid = trim_js(target_raw);
        if !is_oid(target_oid) {
            continue;
        }

        if let Some(name) = refname.strip_prefix("refs/heads/") {
            push_graph_ref(
                &mut index_by_oid,
                &mut entries,
                target_oid,
                BranchGraphRef {
                    name: name.to_owned(),
                    kind: BranchGraphRefKind::Local,
                    current: current_branch.is_some_and(|branch| branch == name),
                },
            );
        } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
            push_graph_ref(
                &mut index_by_oid,
                &mut entries,
                target_oid,
                BranchGraphRef {
                    name: name.to_owned(),
                    kind: BranchGraphRefKind::Remote,
                    current: false,
                },
            );
        } else if let Some(name) = refname.strip_prefix("refs/tags/") {
            push_graph_ref(
                &mut index_by_oid,
                &mut entries,
                target_oid,
                BranchGraphRef {
                    name: name.to_owned(),
                    kind: BranchGraphRefKind::Tag,
                    current: false,
                },
            );
        }
    }

    if let Some(detached_oid) = detached_head_oid
        && is_oid(detached_oid)
    {
        push_graph_ref(
            &mut index_by_oid,
            &mut entries,
            detached_oid,
            BranchGraphRef {
                name: "HEAD".to_owned(),
                kind: BranchGraphRefKind::Head,
                current: true,
            },
        );
    }

    // Keep source order. The host sorts each group once with its ICU locale.
    entries
}

fn parse_pull_request_commits(output: &str) -> Vec<PullRequestCommit> {
    let mut commits = Vec::new();
    for record in output.split('\x1e') {
        let mut parts = record.split('\x1f');
        let subject = trim_js(parts.next().unwrap_or(""));
        if subject.is_empty() {
            continue;
        }
        let body = trim_js(parts.next().unwrap_or(""));
        commits.push(PullRequestCommit {
            subject: subject.to_owned(),
            body: body.to_owned(),
        });
    }
    commits
}

// The caller validates the names using the shared tag policy before use.
fn parse_local_tags(output: &str) -> Vec<PushTag> {
    let mut tags = Vec::new();
    for raw_line in output.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\0');
        let refname = parts.next().unwrap_or("");
        let object_type = parts.next().unwrap_or("");
        let object_name = parts.next().unwrap_or("");
        let peeled_oid = parts.next().unwrap_or("");
        let peeled_type = parts.next().unwrap_or("");
        let Some(name) = refname.strip_prefix("refs/tags/") else {
            continue;
        };
        if object_type == "commit" && is_oid(object_name) {
            tags.push(PushTag {
                name: name.to_owned(),
                oid: object_name.to_owned(),
                annotated: false,
            });
        } else if object_type == "tag" && peeled_type == "commit" && is_oid(peeled_oid) {
            tags.push(PushTag {
                name: name.to_owned(),
                oid: peeled_oid.to_owned(),
                annotated: true,
            });
        }
    }
    tags
}

fn parse_remote_tag_names(output: &str) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut names = Vec::new();
    for raw_line in output.split('\n') {
        let line = trim_js(raw_line);
        if line.is_empty() {
            continue;
        }
        let Some((_, rhs)) = line.split_once('\t') else {
            continue;
        };
        let mut ref_part = trim_js(rhs);
        if let Some(stripped) = ref_part.strip_suffix("^{}") {
            ref_part = stripped;
        }
        if let Some(name) = ref_part.strip_prefix("refs/tags/")
            && seen.insert(name)
        {
            names.push(name.to_owned());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const OID_1: &str = "1111111111111111111111111111111111111111";
    const OID_2: &str = "2222222222222222222222222222222222222222";
    const OID_3: &str = "3333333333333333333333333333333333333333";
    const SHA256_OID: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

    #[test]
    fn parses_log_and_authored_log_with_crlf_and_edge_timestamps() {
        let log_out = format!(
            "{OID_1}\0feat: one\r\x001700000001\r\n{OID_2}\0fix: two\0-42\n{OID_3}\0bad time\0not-a-num\n\0missing oid\x00123\nincomplete\0only-two\n"
        );
        let parsed = parse_log(&log_out);
        assert_eq!(
            parsed,
            vec![
                LogLine {
                    oid: OID_1.to_owned(),
                    subject: "feat: one".to_owned(),
                    time: 1_700_000_001,
                },
                LogLine {
                    oid: OID_2.to_owned(),
                    subject: "fix: two".to_owned(),
                    time: -42,
                },
                LogLine {
                    oid: OID_3.to_owned(),
                    subject: "bad time".to_owned(),
                    time: 0,
                },
            ]
        );

        let authored_out =
            format!("{OID_1}\0first\r\x001700000001\0Alice\r\n{OID_2}\0no-author\x001700000002\n");
        let authored = parse_authored_log(&authored_out);
        assert_eq!(
            authored,
            vec![
                AuthoredLogLine {
                    oid: OID_1.to_owned(),
                    subject: "first".to_owned(),
                    time: 1_700_000_001,
                    author: "Alice".to_owned(),
                },
                AuthoredLogLine {
                    oid: OID_2.to_owned(),
                    subject: "no-author".to_owned(),
                    time: 1_700_000_002,
                    author: String::new(),
                },
            ]
        );
    }

    #[test]
    fn parses_oid_lines_accepting_sha1_sha256_and_rejecting_invalid() {
        let upper = SHA256_OID.to_ascii_uppercase();
        let output = format!("{OID_1}\n  {SHA256_OID}\r\nshort123\n{upper}\nnot-hex\n\n");
        assert_eq!(
            parse_oid_lines(&output),
            vec![OID_1.to_owned(), SHA256_OID.to_owned()]
        );
    }

    #[test]
    fn parses_commit_header_including_merge_crlf_and_embedded_nuls() {
        let output = format!(
            "{OID_1}\0{OID_2} invalid {SHA256_OID}\0Ada Lovelace\0ada@example.com\x001700000100\0Merge branch\r\n\r\nFirst line\r\nWith\0nul\r\n"
        );
        let header = parse_commit_header(&output).expect("valid commit header");
        assert_eq!(header.oid, OID_1);
        assert_eq!(header.parents, vec![OID_2, SHA256_OID]);
        assert_eq!(header.author_name, "Ada Lovelace");
        assert_eq!(header.author_email, "ada@example.com");
        assert_eq!(header.time, 1_700_000_100);
        assert_eq!(header.subject, "Merge branch");
        assert_eq!(header.body, "First line\nWith\0nul");

        assert!(parse_commit_header("not-an-oid\0\0a\0b\x001\0msg").is_none());
        assert!(parse_commit_header("").is_none());
    }

    #[test]
    fn parses_name_status_and_merges_numstat_including_renames_and_binaries() {
        let names = "\nA\0added file.ts\0R100\0old name.ts\0new name.ts\0C090\0src.ts\0copy.ts\0D\0gone.ts\0T\0link.ts\0U\0conflict.ts\0M\0unmatched.ts\0";
        let numstat = "\n12\t0\tadded file.ts\x003\t1\t\0old name.ts\0new name.ts\0-\t-\tlink.ts\x000\t5\tgone.ts\0";
        let files = parse_name_status_with_numstat(names, Some(numstat));
        assert_eq!(
            files,
            vec![
                ChangedFile {
                    path: "added file.ts".to_owned(),
                    old_path: None,
                    status: "added",
                    insertions: Some(12),
                    deletions: Some(0),
                },
                ChangedFile {
                    path: "new name.ts".to_owned(),
                    old_path: Some("old name.ts".to_owned()),
                    status: "renamed",
                    insertions: Some(3),
                    deletions: Some(1),
                },
                ChangedFile {
                    path: "copy.ts".to_owned(),
                    old_path: Some("src.ts".to_owned()),
                    status: "copied",
                    insertions: None,
                    deletions: None,
                },
                ChangedFile {
                    path: "gone.ts".to_owned(),
                    old_path: None,
                    status: "deleted",
                    insertions: Some(0),
                    deletions: Some(5),
                },
                ChangedFile {
                    path: "link.ts".to_owned(),
                    old_path: None,
                    status: "typechange",
                    insertions: None,
                    deletions: None,
                },
                ChangedFile {
                    path: "conflict.ts".to_owned(),
                    old_path: None,
                    status: "conflicted",
                    insertions: None,
                    deletions: None,
                },
                ChangedFile {
                    path: "unmatched.ts".to_owned(),
                    old_path: None,
                    status: "modified",
                    insertions: None,
                    deletions: None,
                },
            ]
        );
    }

    #[test]
    fn parses_branch_graph_log_with_record_separators_and_nul_subjects() {
        let output = format!(
            "{OID_1}\0{OID_2} {OID_3}\0Alice\0 alice@example.com \x001700000010\0Merge\0part\r\x1e\r\n{OID_2}\0\0Bob\0bob@example.com\0bad\0Root\x1e\nbad-oid\0\0x\0y\x001\0skip\x1e\n"
        );
        let entries = parse_branch_graph_log(&output);
        assert_eq!(
            entries,
            vec![
                GraphLogEntry {
                    oid: OID_1.to_owned(),
                    parents: vec![OID_2.to_owned(), OID_3.to_owned()],
                    author_name: "Alice".to_owned(),
                    author_email: "alice@example.com".to_owned(),
                    time: 1_700_000_010,
                    subject: "Merge\0part".to_owned(),
                },
                GraphLogEntry {
                    oid: OID_2.to_owned(),
                    parents: Vec::new(),
                    author_name: "Bob".to_owned(),
                    author_email: "bob@example.com".to_owned(),
                    time: 0,
                    subject: "Root".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn parses_branch_graph_refs_preserving_oid_order_peeled_tags_and_detached_head() {
        let raw = [
            format!("refs/tags/v1.0.0\0{OID_3}\0{OID_1}\0\0"),
            format!("refs/remotes/origin/HEAD\0{OID_1}\0\0refs/remotes/origin/main\0"),
            format!("refs/remotes/origin/main\0{OID_1}\0\0\0"),
            format!("refs/heads/main\0{OID_1}\0\0\0"),
            format!("refs/heads/feature\0{OID_1}\0\0\0"),
            format!("refs/tags/light\0{OID_2}\0\0\0"),
            format!("refs/stash\0{OID_2}\0\0\0"),
            String::new(),
        ]
        .join("\r\n");

        let grouped = parse_branch_graph_refs(&raw, Some("main"), None);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].0, OID_1);
        let refs = &grouped[0].1;
        let names: Vec<_> = refs.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["v1.0.0", "origin/main", "main", "feature"]);
        assert_eq!(refs[0].kind, BranchGraphRefKind::Tag);
        assert_eq!(refs[1].kind, BranchGraphRefKind::Remote);
        assert_eq!(refs[2].kind, BranchGraphRefKind::Local);
        assert!(refs[2].current && !refs[3].current);
        assert_eq!(grouped[1].0, OID_2);
        assert_eq!(
            grouped[1].1,
            vec![BranchGraphRef {
                name: "light".to_owned(),
                kind: BranchGraphRefKind::Tag,
                current: false,
            }]
        );

        let detached = parse_branch_graph_refs(&raw, None, Some(OID_3));
        assert_eq!(detached.last().map(|(oid, _)| oid.as_str()), Some(OID_3));
        assert_eq!(
            detached.last().unwrap().1,
            vec![BranchGraphRef {
                name: "HEAD".to_owned(),
                kind: BranchGraphRefKind::Head,
                current: true,
            }]
        );
    }

    #[test]
    fn parses_pull_request_commits_and_tags() {
        let pr_log =
            "  First commit \x1f  Line 1\nLine 2  \x1e\n  \x1f ignored body \x1eSecond\x1f\x1e";
        assert_eq!(
            parse_pull_request_commits(pr_log),
            vec![
                PullRequestCommit {
                    subject: "First commit".to_owned(),
                    body: "Line 1\nLine 2".to_owned(),
                },
                PullRequestCommit {
                    subject: "Second".to_owned(),
                    body: String::new(),
                },
            ]
        );

        let local_tags = [
            format!("refs/tags/v1.0.0\0commit\0{OID_1}\0\0"),
            format!("refs/tags/v1.1.0\0tag\0{OID_3}\0{OID_2}\0commit"),
            format!("refs/tags/blob-tag\0tag\0{OID_3}\0{OID_2}\0blob"),
            format!("refs/heads/main\0commit\0{OID_1}\0\0"),
        ]
        .join("\r\n");
        assert_eq!(
            parse_local_tags(&local_tags),
            vec![
                PushTag {
                    name: "v1.0.0".to_owned(),
                    oid: OID_1.to_owned(),
                    annotated: false,
                },
                PushTag {
                    name: "v1.1.0".to_owned(),
                    oid: OID_2.to_owned(),
                    annotated: true,
                },
            ]
        );

        let remote_tags = format!(
            "{OID_1}\trefs/tags/v1.0.0\n{OID_2}\trefs/tags/v1.0.0^{{}}\r\n{OID_3}\trefs/tags/release/v2\n{OID_1}\trefs/heads/main\n"
        );
        assert_eq!(
            parse_remote_tag_names(&remote_tags),
            vec!["v1.0.0".to_owned(), "release/v2".to_owned()]
        );
    }

    #[test]
    fn run_dispatches_all_history_ops_and_rejects_unknown() {
        let log = run(
            "history.parseLog",
            json!({ "output": format!("{OID_1}\0hello\x00100\n") }),
        )
        .unwrap();
        assert_eq!(log[0]["oid"], OID_1);
        assert_eq!(log[0]["time"], 100);

        let header = run("history.parseCommitHeader", json!({ "output": "" })).unwrap();
        assert!(header.is_null());

        let err =
            run("history.unknownOp", json!({"output": ""})).expect_err("unknown op should fail");
        assert!(err.contains("unknown history operation"));
    }
}
