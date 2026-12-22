//! Git porcelain v2 status and diff numstat parsers for the native host kernel.

use std::collections::{HashMap, HashSet};

use napi::{Env, Task, bindgen_prelude::AsyncTask};
use napi_derive::napi;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub struct StatusTask {
    output: String,
    fingerprint_limit: Option<usize>,
}

// The fingerprint contains nearly all the original porcelain records. Returning
// the strings directly avoids escaping, parsing and copying the whole listing.
#[napi]
pub fn parse_status(output: String, fingerprint_limit: Option<u32>) -> AsyncTask<StatusTask> {
    AsyncTask::new(StatusTask {
        output,
        fingerprint_limit: fingerprint_limit.map(|n| n as usize),
    })
}

impl Task for StatusTask {
    type Output = StatusSnapshotOutput;
    type JsValue = StatusSnapshotOutput;

    fn compute(&mut self) -> napi::Result<Self::Output> {
        Ok(parse_status_snapshot(&self.output, self.fingerprint_limit))
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> napi::Result<Self::JsValue> {
        Ok(output)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParseChangesInput {
    output: String,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    numstat: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[napi(object, object_from_js = false, use_nullable = true)]
pub struct PorcelainStatus {
    pub oid: Option<String>,
    pub branch: Option<String>,
    pub detached: bool,
    pub upstream: Option<String>,
    pub ahead: Option<i64>,
    pub behind: i64,
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
    pub conflicted: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[napi(object, object_from_js = false)]
pub struct StatusSnapshotOutput {
    pub status: PorcelainStatus,
    pub changed_count: u32,
    pub records_blob: String,
    pub tracked_stat_paths: Vec<String>,
    pub tracked_tail_blob: String,
    pub untracked_stat_paths: Vec<String>,
    pub untracked_tail_blob: String,
    pub folders: Vec<String>,
    pub untracked_paths: Vec<String>,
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
struct ChangesOutput {
    files: Vec<ChangedFile>,
    submodules: Vec<String>,
    staged_deleted_with_untracked: Vec<String>,
    staged_deleted_untracked_candidates: Vec<(String, Vec<String>)>,
    needs_unicode_fold: bool,
    staged_deleted_paths: Vec<String>,
    untracked_paths: Vec<String>,
}

struct OrderedSet {
    seen: HashSet<String>,
    items: Vec<String>,
}

impl OrderedSet {
    fn new() -> Self {
        Self {
            seen: HashSet::new(),
            items: Vec::new(),
        }
    }

    fn insert(&mut self, value: &str) {
        if !self.seen.contains(value) {
            let owned = value.to_owned();
            self.seen.insert(owned.clone());
            self.items.push(owned);
        }
    }

    fn contains(&self, value: &str) -> bool {
        self.seen.contains(value)
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

pub fn run(op: &str, input: Value) -> Result<Value, String> {
    match op {
        "git.parseChanges" => {
            let req: ParseChangesInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {op} input: {err}"))?;
            let out = parse_changes_snapshot(&req.output, req.limit, req.numstat.as_deref());
            serde_json::to_value(out)
                .map_err(|err| format!("failed to serialize {op} output: {err}"))
        }
        _ => Err(format!("unknown git operation: {op}")),
    }
}

fn char_at(s: &str, index: usize) -> Option<char> {
    let bytes = s.as_bytes();
    if index < bytes.len() && bytes[..=index].is_ascii() {
        return Some(bytes[index] as char);
    }
    s.chars().nth(index)
}

fn slice_after_chars(s: &str, skip: usize) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= skip && bytes[..skip].is_ascii() {
        return &s[skip..];
    }
    match s.char_indices().nth(skip) {
        Some((idx, _)) => &s[idx..],
        None => "",
    }
}

fn fields_after(record: &str, count: usize) -> Option<&str> {
    let bytes = record.as_bytes();
    let mut at = 0;
    for _ in 0..count {
        let rel = bytes[at..].iter().position(|&b| b == b' ')?;
        at += rel + 1;
    }
    let tail = &record[at..];
    if tail.is_empty() { None } else { Some(tail) }
}

fn parse_branch_ab(value: &str) -> Option<(i64, i64)> {
    let rest = value.strip_prefix('+')?;
    let (ahead_str, behind_part) = rest.split_once(" -")?;
    if ahead_str.is_empty() || behind_part.is_empty() {
        return None;
    }
    if !ahead_str.bytes().all(|b| b.is_ascii_digit())
        || !behind_part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let ahead = ahead_str.parse::<i64>().ok()?;
    let behind = behind_part.parse::<i64>().ok()?;
    Some((ahead, behind))
}

fn parse_header(record: &str, status: &mut PorcelainStatus) {
    let Some((name, value)) = record[2..].split_once(' ') else {
        return;
    };
    match name {
        "branch.oid" => {
            status.oid = if value == "(initial)" {
                None
            } else {
                Some(value.to_owned())
            };
        }
        "branch.head" => {
            status.detached = value == "(detached)";
            status.branch = if status.detached {
                None
            } else {
                Some(value.to_owned())
            };
        }
        "branch.upstream" => {
            status.upstream = Some(value.to_owned());
        }
        "branch.ab" => {
            if let Some((ahead, behind)) = parse_branch_ab(value) {
                status.ahead = Some(ahead);
                status.behind = behind;
            }
        }
        _ => {}
    }
}

fn parse_status_snapshot(output: &str, fingerprint_limit: Option<usize>) -> StatusSnapshotOutput {
    let mut snapshot = StatusSnapshotOutput::default();
    let mut untracked = Vec::new();
    let mut iter = output.split('\0');
    while let Some(record) = iter.next() {
        let Some(&kind) = record.as_bytes().first() else {
            continue;
        };
        let status = &mut snapshot.status;
        let fields = match kind {
            b'#' if record.starts_with("# ") => {
                parse_header(record, status);
                continue;
            }
            b'?' => {
                status.untracked += 1;
                let path = slice_after_chars(record, 2);
                if !path.is_empty() {
                    snapshot.changed_count += 1;
                    if fingerprint_limit.is_some() {
                        if path.ends_with('/') {
                            snapshot.folders.push(path.to_owned());
                        } else {
                            untracked.push(path);
                        }
                    }
                }
                continue;
            }
            b'1' | b'2' => {
                status.staged += u32::from(char_at(record, 2) != Some('.'));
                status.unstaged += u32::from(char_at(record, 3) != Some('.'));
                if kind == b'2' { 9 } else { 8 }
            }
            b'u' => {
                status.conflicted += 1;
                10
            }
            _ => continue,
        };
        // A rename always consumes its original path, including in summary mode.
        let orig = (kind == b'2').then(|| iter.next().unwrap_or(""));
        let path = fields_after(record, fields);
        snapshot.changed_count += u32::from(path.is_some());
        let Some(limit) = fingerprint_limit else {
            continue;
        };
        for part in [Some(record), orig].into_iter().flatten() {
            snapshot.records_blob.push_str(part);
            snapshot.records_blob.push('\0');
        }
        if let Some(path) = path {
            if snapshot.tracked_stat_paths.len() < limit {
                snapshot.tracked_stat_paths.push(path.to_owned());
            } else {
                snapshot.tracked_tail_blob.push_str(path);
                snapshot.tracked_tail_blob.push_str("\0\0");
            }
        }
    }
    if snapshot.folders.is_empty() {
        let remaining = fingerprint_limit
            .unwrap_or_default()
            .saturating_sub(snapshot.tracked_stat_paths.len());
        for (index, path) in untracked.into_iter().enumerate() {
            if index < remaining {
                snapshot.untracked_stat_paths.push(path.to_owned());
            } else {
                snapshot.untracked_tail_blob.push_str(path);
                snapshot.untracked_tail_blob.push_str("\0\0");
            }
        }
    } else {
        snapshot.untracked_paths = untracked.into_iter().map(str::to_owned).collect();
    }
    snapshot
}

fn is_numstat_token(token: &str) -> bool {
    token == "-" || (!token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()))
}

pub(crate) fn parse_numstat_map(output: &str) -> HashMap<&str, (Option<u64>, Option<u64>)> {
    let mut counts = HashMap::new();
    let mut iter = output.split('\0');
    while let Some(record) = iter.next() {
        let rest = record.strip_prefix('\n').unwrap_or(record);
        let Some((ins_str, rest)) = rest.split_once('\t') else {
            continue;
        };
        let Some((del_str, raw_path)) = rest.split_once('\t') else {
            continue;
        };
        if !is_numstat_token(ins_str) || !is_numstat_token(del_str) {
            continue;
        }
        let path = if raw_path.is_empty() {
            let _old = iter.next();
            iter.next().unwrap_or("")
        } else {
            raw_path
        };
        if path.is_empty() {
            continue;
        }
        let binary = ins_str == "-" || del_str == "-";
        let pair = if binary {
            (None, None)
        } else {
            match (ins_str.parse::<u64>(), del_str.parse::<u64>()) {
                (Ok(ins), Ok(del)) => (Some(ins), Some(del)),
                _ => continue,
            }
        };
        counts.insert(path, pair);
    }
    counts
}

fn parse_changes_snapshot(
    output: &str,
    limit: Option<usize>,
    numstat: Option<&str>,
) -> ChangesOutput {
    let mut files = Vec::new();
    let mut submodules = OrderedSet::new();
    let mut staged_deleted = OrderedSet::new();
    let mut untracked = OrderedSet::new();

    let mut iter = output.split('\0');
    while let Some(record) = iter.next() {
        let Some(&first) = record.as_bytes().first() else {
            continue;
        };
        let submodule = char_at(record, 5) == Some('S');
        match first {
            b'1' => {
                let path = fields_after(record, 8);
                let x = char_at(record, 2);
                let y = char_at(record, 3);
                let file_status = if x == Some('A') || y == Some('A') {
                    "added"
                } else if x == Some('D') || y == Some('D') {
                    "deleted"
                } else if x == Some('T') || y == Some('T') {
                    "typechange"
                } else {
                    "modified"
                };
                if let Some(path) = path {
                    if limit.is_none_or(|max| files.len() < max) {
                        files.push(ChangedFile {
                            path: path.to_owned(),
                            old_path: None,
                            status: file_status,
                            insertions: None,
                            deletions: None,
                        });
                    }
                    if submodule {
                        submodules.insert(path);
                    } else if x == Some('D') && y == Some('.') {
                        staged_deleted.insert(path);
                    }
                }
            }
            b'2' => {
                let path = fields_after(record, 9);
                let old_path = iter.next().map(str::to_owned);
                let x = char_at(record, 2);
                let y = char_at(record, 3);
                let file_status = if x == Some('C') || y == Some('C') {
                    "copied"
                } else {
                    "renamed"
                };
                if let Some(path) = path {
                    if limit.is_none_or(|max| files.len() < max) {
                        files.push(ChangedFile {
                            path: path.to_owned(),
                            old_path,
                            status: file_status,
                            insertions: None,
                            deletions: None,
                        });
                    }
                    if submodule {
                        submodules.insert(path);
                    }
                }
            }
            b'u' => {
                if let Some(path) = fields_after(record, 10) {
                    if limit.is_none_or(|max| files.len() < max) {
                        files.push(ChangedFile {
                            path: path.to_owned(),
                            old_path: None,
                            status: "conflicted",
                            insertions: None,
                            deletions: None,
                        });
                    }
                    if submodule {
                        submodules.insert(path);
                    }
                }
            }
            b'?' => {
                let path = slice_after_chars(record, 2);
                if !path.is_empty() {
                    if limit.is_none_or(|max| files.len() < max) {
                        files.push(ChangedFile {
                            path: path.to_owned(),
                            old_path: None,
                            status: "untracked",
                            insertions: None,
                            deletions: None,
                        });
                    }
                    if !path.ends_with('/') {
                        untracked.insert(path);
                    }
                }
            }
            _ => {}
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

    let mut staged_deleted_with_untracked = Vec::new();
    let mut staged_deleted_untracked_candidates = Vec::new();
    let mut needs_unicode_fold = false;
    let mut staged_deleted_paths = Vec::new();
    let mut untracked_paths = Vec::new();

    if !staged_deleted.is_empty() && !untracked.is_empty() {
        for path in &staged_deleted.items {
            if untracked.contains(path) {
                staged_deleted_with_untracked.push(path.clone());
            }
        }

        let all_ascii = staged_deleted.items.iter().all(|p| p.is_ascii())
            && untracked.items.iter().all(|p| p.is_ascii());
        if all_ascii {
            let mut by_folded: HashMap<String, Vec<String>> = HashMap::new();
            for path in &untracked.items {
                by_folded
                    .entry(path.to_ascii_lowercase())
                    .or_default()
                    .push(path.clone());
            }
            for path in &staged_deleted.items {
                if let Some(candidates) = by_folded.get(&path.to_ascii_lowercase()) {
                    staged_deleted_untracked_candidates.push((path.clone(), candidates.clone()));
                }
            }
        } else {
            // Defer non-ASCII Unicode NFD + case folding to V8 so behavior stays bit-identical
            // with `String.prototype.normalize('NFD').toLowerCase()` without extra Rust crates.
            needs_unicode_fold = true;
            staged_deleted_paths = staged_deleted.items;
            untracked_paths = untracked.items;
        }
    }

    ChangesOutput {
        files,
        submodules: submodules.items,
        staged_deleted_with_untracked,
        staged_deleted_untracked_candidates,
        needs_unicode_fold,
        staged_deleted_paths,
        untracked_paths,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const H1: &str = "1111111111111111111111111111111111111111";
    const H2: &str = "2222222222222222222222222222222222222222";
    const ZERO: &str = "0000000000000000000000000000000000000000";

    #[test]
    fn parses_headers_counts_entries_renames_conflicts_and_untracked() {
        let output = [
            format!("# branch.oid {H1}"),
            "# branch.head feat/rust-git".to_owned(),
            "# branch.upstream origin/feat/rust-git".to_owned(),
            "# branch.ab +4 -2".to_owned(),
            format!("1 MM N... 100644 100644 100644 {H1} {H2} src/with spaces.ts"),
            format!("2 R. N... 100644 100644 100644 {H1} {H2} R100 src/new name.ts"),
            "src/old name.ts".to_owned(),
            format!("u UU N... 100644 100644 100644 100644 {H1} {H2} {H1} src/conflict.ts"),
            "? untracked file.txt".to_owned(),
            "? nested/dir/".to_owned(),
            "! ignored.log".to_owned(),
            String::new(),
        ]
        .join("\0");

        let snap = parse_status_snapshot(&output, Some(1000));
        assert_eq!(snap.status.oid.as_deref(), Some(H1));
        assert_eq!(snap.status.branch.as_deref(), Some("feat/rust-git"));
        assert!(!snap.status.detached);
        assert_eq!(
            snap.status.upstream.as_deref(),
            Some("origin/feat/rust-git")
        );
        assert_eq!(snap.status.ahead, Some(4));
        assert_eq!(snap.status.behind, 2);
        assert_eq!(snap.status.staged, 2);
        assert_eq!(snap.status.unstaged, 1);
        assert_eq!(snap.status.conflicted, 1);
        assert_eq!(snap.status.untracked, 2);
        assert_eq!(snap.changed_count, 5);
        assert_eq!(
            snap.tracked_stat_paths,
            vec!["src/with spaces.ts", "src/new name.ts", "src/conflict.ts"]
        );
        assert_eq!(snap.folders, vec!["nested/dir/"]);
        assert_eq!(snap.untracked_paths, vec!["untracked file.txt"]);
        assert!(snap.untracked_stat_paths.is_empty());
        assert!(snap.tracked_tail_blob.is_empty());
        assert!(snap.records_blob.contains("src/old name.ts\0"));
    }

    #[test]
    fn parses_unborn_and_detached_headers() {
        let unborn = "# branch.oid (initial)\0# branch.head main\0";
        let s1 = parse_status_snapshot(unborn, None).status;
        assert_eq!(s1.oid, None);
        assert_eq!(s1.branch.as_deref(), Some("main"));
        assert!(!s1.detached);
        assert_eq!(s1.ahead, None);
        assert_eq!(s1.behind, 0);

        let detached = format!("# branch.oid {H1}\0# branch.head (detached)\0");
        let s2 = parse_status_snapshot(&detached, None).status;
        assert_eq!(s2.oid.as_deref(), Some(H1));
        assert_eq!(s2.branch, None);
        assert!(s2.detached);
    }

    #[test]
    fn splits_fingerprint_stat_paths_and_tail_blobs_deterministically() {
        let mut parts = vec![
            format!("# branch.oid {H1}"),
            "# branch.head main".to_owned(),
        ];
        for i in 0..5 {
            parts.push(format!("1 .M N... 100644 100644 100644 0 0 t{i}.ts"));
        }
        for i in 0..3 {
            parts.push(format!("? u{i}.txt"));
        }
        parts.push(String::new());
        let output = parts.join("\0");

        let snap = parse_status_snapshot(&output, Some(3));
        assert_eq!(snap.changed_count, 8);
        assert_eq!(snap.tracked_stat_paths, vec!["t0.ts", "t1.ts", "t2.ts"]);
        assert_eq!(snap.tracked_tail_blob, "t3.ts\0\0t4.ts\0\0");
        assert!(snap.untracked_stat_paths.is_empty());
        assert_eq!(snap.untracked_tail_blob, "u0.txt\0\0u1.txt\0\0u2.txt\0\0");

        let snap2 = parse_status_snapshot(&output, Some(6));
        assert_eq!(
            snap2.tracked_stat_paths,
            vec!["t0.ts", "t1.ts", "t2.ts", "t3.ts", "t4.ts"]
        );
        assert!(snap2.tracked_tail_blob.is_empty());
        assert_eq!(snap2.untracked_stat_paths, vec!["u0.txt"]);
        assert_eq!(snap2.untracked_tail_blob, "u1.txt\0\0u2.txt\0\0");
    }

    #[test]
    fn parses_changes_with_limit_numstat_submodules_and_ascii_deleted_candidates() {
        let output = [
            format!("1 A. N... 000000 100644 100644 {ZERO} {H1} added.ts"),
            format!("2 C. N... 100644 100644 100644 {H1} {H2} C100 copy.ts"),
            "orig.ts".to_owned(),
            format!("1 D. N... 100644 000000 000000 {H1} {ZERO} Exact.txt"),
            format!("1 D. S... 160000 000000 000000 {H1} {ZERO} SubMod"),
            format!("1 .T N... 100644 100644 120000 {H1} {H1} sym.link"),
            "? Exact.txt".to_owned(),
            "? exact.txt".to_owned(),
            "? submod".to_owned(),
            "? dir/".to_owned(),
            String::new(),
        ]
        .join("\0");

        let numstat = [
            "10\t2\tadded.ts",
            "5\t0\t",
            "orig.ts",
            "copy.ts",
            "-\t-\tsym.link",
            "99\t99\tExact.txt",
            "",
        ]
        .join("\0");

        let res = parse_changes_snapshot(&output, Some(4), Some(&numstat));
        assert_eq!(res.files.len(), 4);
        assert_eq!(res.files[0].status, "added");
        assert_eq!(res.files[0].insertions, Some(10));
        assert_eq!(res.files[0].deletions, Some(2));
        assert_eq!(res.files[1].status, "copied");
        assert_eq!(res.files[1].old_path.as_deref(), Some("orig.ts"));
        assert_eq!(res.files[1].insertions, Some(5));
        assert_eq!(res.files[1].deletions, Some(0));
        assert_eq!(res.files[2].status, "deleted");
        assert_eq!(res.files[2].insertions, Some(99));
        assert_eq!(res.files[3].path, "SubMod");

        // Submodules and staged-deleted candidate indices still cover the full untruncated output.
        assert_eq!(res.submodules, vec!["SubMod"]);
        assert!(!res.needs_unicode_fold);
        assert_eq!(res.staged_deleted_with_untracked, vec!["Exact.txt"]);
        assert_eq!(
            res.staged_deleted_untracked_candidates,
            vec![(
                "Exact.txt".to_owned(),
                vec!["Exact.txt".to_owned(), "exact.txt".to_owned()]
            )]
        );
    }

    #[test]
    fn signals_unicode_fold_when_non_ascii_staged_deleted_and_untracked_coexist() {
        let output = [
            format!("1 D. N... 100644 000000 000000 {H1} {ZERO} caf\u{00e9}.txt"),
            "? cafe\u{0301}.txt".to_owned(),
            String::new(),
        ]
        .join("\0");

        let res = parse_changes_snapshot(&output, None, None);
        assert!(res.needs_unicode_fold);
        assert!(res.staged_deleted_with_untracked.is_empty());
        assert_eq!(res.staged_deleted_paths, vec!["caf\u{00e9}.txt"]);
        assert_eq!(res.untracked_paths, vec!["cafe\u{0301}.txt"]);
    }

    #[test]
    fn run_dispatches_known_ops_and_rejects_unknown_ops() {
        let snapshot = |output, limit| {
            let task = StatusTask {
                output,
                fingerprint_limit: Some(limit),
            }
            .compute()
            .unwrap();
            serde_json::to_value(task).unwrap()
        };
        let value = snapshot(format!("# branch.oid {H1}\0# branch.head main\0"), 100);
        assert_eq!(value["status"]["branch"], "main");
        assert_eq!(value["changedCount"], 0);

        let entries = snapshot(
            format!(
                "2 R. N... 100644 100644 100644 {H1} {H2} R100 new.ts\0old.ts\0? u.txt\0? d/\0"
            ),
            1,
        );
        assert_eq!(entries["trackedStatPaths"], json!(["new.ts"]));
        assert_eq!(entries["untrackedPaths"], json!(["u.txt"]));
        assert_eq!(entries["folders"], json!(["d/"]));
        assert_eq!(
            entries["recordsBlob"],
            format!("2 R. N... 100644 100644 100644 {H1} {H2} R100 new.ts\0old.ts\0")
        );
        assert_eq!(entries["changedCount"], 3);
        let summary =
            parse_status_snapshot("2 R. N... 1 1 1 0 0 R100 new.ts\0? old.ts\0? file\0", None);
        assert_eq!(summary.changed_count, 2);
        assert_eq!(summary.status.untracked, 1);
        assert!(summary.records_blob.is_empty());

        let err = run("git.unknownOp", json!({})).expect_err("unknown op should fail");
        assert!(err.contains("unknown git operation"));
    }

    #[test]
    fn keeps_tracked_before_untracked_and_handles_edge_records() {
        let output = [
            "? early.txt".to_owned(),
            "1 .M N... 100644 100644 100644 0 0 tracked.ts".to_owned(),
            "? ".to_owned(),
            "1".to_owned(),
            String::new(),
        ]
        .join("\0");

        let snap = parse_status_snapshot(&output, Some(1));
        assert_eq!(snap.status.staged, 1);
        assert_eq!(snap.status.unstaged, 2);
        assert_eq!(snap.status.untracked, 2);
        assert_eq!(snap.changed_count, 2);
        assert_eq!(snap.tracked_stat_paths, vec!["tracked.ts"]);
        assert!(snap.untracked_stat_paths.is_empty());
        assert_eq!(snap.untracked_tail_blob, "early.txt\0\0");
    }
}
