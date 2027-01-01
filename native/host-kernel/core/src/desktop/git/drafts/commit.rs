//! `commitMessage` context construction (`CommitContext`).
//!
//! Mirrors `live-git.ts` (`case 'commitMessage'`), `service.ts` (`commitContext`),
//! `operations.ts` (`resolveChangeTargets`, `assertRenameOldPathsSafe`),
//! `details.ts` (`readChanges` with `lineCounts: true`), and `commit-context.ts`
//! (`readCommitContext`).

use crate::git::{ChangedFile, parse_changes_snapshot, parse_status_snapshot};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::Path;

use super::{
    CanonicalRoot, INVALID_REQUEST, OPERATION_RESTRICTED, REQUEST_FAILED, is_gone_error,
    is_symlink_or_reparse, trim_js, utf16_len, valid_path, validate_repo_root,
    verify_confined_segments,
};

const MAX_PATHS: usize = 1_000;
const DIFF_CHARS: usize = 24_000;
const FILE_DIFF_CHARS: usize = 6_000;
const SUBJECTS: usize = 10;
const UNTRACKED_LINE_COUNT_LIMIT: usize = 500;
const DIFF_SIDE_LIMIT: u64 = 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8_000;
const CHECK_ATTR_CHUNK: usize = 64;
const MAX_RENAME_DIR_DEPTH: usize = 64;
const MAX_RENAME_DIR_ENTRIES: usize = 4_096;

pub(super) fn build<R, S, F, O>(
    root: &Path,
    status: &Value,
    data: &Value,
    run_git: &R,
    safe_text: &S,
    check_fields: &F,
    is_oid: &O,
) -> Result<Value, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
    F: Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>,
    O: Fn(&str) -> bool,
{
    check_fields(data, &["paths"], &[])?;
    let req_paths = parse_requested_paths(data.get("paths"), safe_text)?;

    let st = status.as_object().ok_or(REQUEST_FAILED)?;
    match st.get("kind").and_then(Value::as_str) {
        Some("repo") => {}
        // Non-repo pane has an empty authorized file list, so any non-empty request is invalid.
        Some("empty") => return Err(INVALID_REQUEST),
        _ => return Err(REQUEST_FAILED),
    }
    match st.get("oid") {
        Some(Value::Null) => {}
        Some(Value::String(oid)) if is_oid(oid) => {}
        _ => return Err(REQUEST_FAILED),
    }
    authorize_paths(st, &req_paths)?;

    let canon_root = validate_repo_root(root)?;
    let (files, unborn) = select_live_changes(root, &canon_root, &req_paths, run_git, is_oid)?;

    for file in &files {
        if !valid_path(&file.path, safe_text)
            || file
                .old_path
                .as_deref()
                .is_some_and(|old| !valid_path(old, safe_text))
        {
            return Err(OPERATION_RESTRICTED);
        }
    }

    assert_rename_old_paths_safe(&canon_root, &files)?;
    check_git_attributes(root, &files, run_git)?;

    let (recent, own) = read_commit_subjects(root, unborn, run_git)?;

    let mut parts: Vec<String> = Vec::new();
    let mut used = 0usize;
    let mut shown = 0usize;
    for file in &files {
        if used >= DIFF_CHARS {
            break;
        }
        let raw_diff = if unborn || file.status == "untracked" {
            read_fresh_diff(&canon_root, &file.path)?
        } else {
            read_tracked_diff(root, file, run_git)?
        };
        if raw_diff.is_empty() || used >= DIFF_CHARS {
            continue;
        }
        let piece = clip_diff(&raw_diff, FILE_DIFF_CHARS.min(DIFF_CHARS - used));
        used += utf16_len(&piece);
        parts.push(piece);
        shown += 1;
    }

    let omitted = files.len().saturating_sub(shown);
    Ok(json!({
        "files": files,
        "diff": parts.join("\n"),
        "omitted": omitted,
        "recent": recent,
        "own": own,
    }))
}

fn parse_requested_paths<'a, S: Fn(&str) -> bool>(
    raw: Option<&'a Value>,
    safe_text: &S,
) -> Result<Vec<&'a str>, &'static str> {
    let arr = raw
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= MAX_PATHS)
        .ok_or(INVALID_REQUEST)?;
    let mut seen = HashSet::with_capacity(arr.len());
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let p = item
            .as_str()
            .filter(|s| valid_path(s, safe_text))
            .ok_or(INVALID_REQUEST)?;
        if !seen.insert(p) {
            return Err(INVALID_REQUEST);
        }
        out.push(p);
    }
    Ok(out)
}

fn authorize_paths(
    status: &serde_json::Map<String, Value>,
    req_paths: &[&str],
) -> Result<(), &'static str> {
    let files = status
        .get("files")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    let mut allowed = HashSet::with_capacity(files.len());
    for item in files {
        let obj = item.as_object().ok_or(REQUEST_FAILED)?;
        let path = obj
            .get("path")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        let st = obj
            .get("status")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        if st != "conflicted" {
            allowed.insert(path);
        }
    }
    if req_paths.iter().all(|p| allowed.contains(p)) {
        Ok(())
    } else {
        Err(INVALID_REQUEST)
    }
}

fn select_live_changes<R, O>(
    root: &Path,
    canon_root: &CanonicalRoot,
    req_paths: &[&str],
    run_git: &R,
    is_oid: &O,
) -> Result<(Vec<ChangedFile>, bool), &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    O: Fn(&str) -> bool,
{
    let porcelain = run_git(
        root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ],
    )?;
    let snap = parse_status_snapshot(&porcelain, None);
    if snap.status.oid.as_deref().is_some_and(|oid| !is_oid(oid)) {
        return Err(REQUEST_FAILED);
    }
    let unborn = snap.status.oid.is_none();

    let parsed = if !unborn {
        let numstat = run_git(
            root,
            &[
                "diff",
                "--no-ext-diff",
                "-z",
                "-M",
                "--numstat",
                "HEAD",
                "--",
            ],
        )?;
        parse_changes_snapshot(&porcelain, None, Some(&numstat))
    } else {
        let initial = parse_changes_snapshot(&porcelain, None, None);
        if initial
            .files
            .iter()
            .any(|f| f.status != "untracked" && f.status != "conflicted")
        {
            let staged_numstat = run_git(
                root,
                &[
                    "diff",
                    "--no-ext-diff",
                    "-z",
                    "-M",
                    "--numstat",
                    "--cached",
                    "--",
                ],
            )?;
            parse_changes_snapshot(&porcelain, None, Some(&staged_numstat))
        } else {
            initial
        }
    };

    let submodules: HashSet<&str> = parsed.submodules.iter().map(String::as_str).collect();
    let mut selected = resolve_change_targets(&parsed.files, &submodules, req_paths)?;

    let has_untracked = selected.iter().any(|f| f.status == "untracked");
    if has_untracked && within_untracked_budget(&porcelain, &submodules) {
        for file in &mut selected {
            if file.status == "untracked"
                && !submodules.contains(file.path.as_str())
                && !file.path.ends_with('/')
                && let Some(lines) = count_untracked_lines(canon_root, &file.path)
            {
                file.insertions = Some(lines);
                file.deletions = Some(0);
            }
        }
    }
    Ok((selected, unborn))
}

fn resolve_change_targets(
    changes: &[ChangedFile],
    submodules: &HashSet<&str>,
    targets: &[&str],
) -> Result<Vec<ChangedFile>, &'static str> {
    let mut by_path: HashMap<&str, Vec<usize>> = HashMap::with_capacity(changes.len());
    let mut by_old_path: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, file) in changes.iter().enumerate() {
        by_path.entry(file.path.as_str()).or_default().push(idx);
        if file.status == "renamed"
            && let Some(old_path) = file.old_path.as_deref()
        {
            by_old_path.entry(old_path).or_default().push(idx);
        }
    }

    let mut chosen_indices = HashSet::with_capacity(targets.len());
    let mut out = Vec::with_capacity(targets.len());
    for &target in targets {
        let idx = if let Some(matches) = by_path.get(target) {
            if matches.len() > 1 {
                return Err(REQUEST_FAILED);
            }
            matches[0]
        } else if let Some(matches) = by_old_path.get(target) {
            if matches.len() > 1 {
                return Err(REQUEST_FAILED);
            }
            matches[0]
        } else {
            return Err(REQUEST_FAILED);
        };

        let file = &changes[idx];
        if file.status == "conflicted" {
            return Err(REQUEST_FAILED);
        }
        if (file.status == "untracked" && file.path.ends_with('/'))
            || submodules.contains(file.path.as_str())
        {
            return Err(REQUEST_FAILED);
        }
        if chosen_indices.insert(idx) {
            out.push(file.clone());
        }
    }
    Ok(out)
}

fn within_untracked_budget(porcelain: &str, submodules: &HashSet<&str>) -> bool {
    let mut count = 0usize;
    let mut iter = porcelain.split('\0');
    while let Some(record) = iter.next() {
        if record.starts_with("2 ") {
            if iter.next().is_none() {
                break;
            }
            continue;
        }
        if let Some(path) = record.strip_prefix("? ")
            && !path.is_empty()
            && !path.ends_with('/')
            && !submodules.contains(path)
        {
            count += 1;
            if count > UNTRACKED_LINE_COUNT_LIMIT {
                return false;
            }
        }
    }
    count > 0
}

fn open_confined_regular_file(
    canon_root: &CanonicalRoot,
    rel: &str,
) -> Result<Option<(fs::File, fs::Metadata)>, &'static str> {
    let segments: Vec<&str> = rel.split('/').collect();
    if segments.is_empty()
        || segments
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return Err(OPERATION_RESTRICTED);
    }
    let mut current = canon_root.path.clone();
    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) if is_gone_error(&err) => return Ok(None),
            Err(_) => return Err(REQUEST_FAILED),
        };
        if is_symlink_or_reparse(&meta) {
            return Err(OPERATION_RESTRICTED);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != canon_root.dev {
                return Err(OPERATION_RESTRICTED);
            }
        }
        if idx + 1 < segments.len() {
            if meta.is_dir() {
                continue;
            }
            return if meta.is_file() {
                Ok(None)
            } else {
                Err(OPERATION_RESTRICTED)
            };
        }
        if meta.is_dir() {
            return Err(OPERATION_RESTRICTED);
        }
        if !meta.is_file() {
            return Err(OPERATION_RESTRICTED);
        }

        let canonical = fs::canonicalize(&current).map_err(|_| REQUEST_FAILED)?;
        if !verify_confined_segments(&canon_root.path, &canonical, &segments) {
            return Err(OPERATION_RESTRICTED);
        }

        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.custom_flags(super::FILE_FLAG_OPEN_REPARSE_POINT);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW);
        }
        let file = match opts.open(&canonical) {
            Ok(f) => f,
            Err(err) if is_gone_error(&err) => return Ok(None),
            Err(_) => return Err(REQUEST_FAILED),
        };
        let post = file.metadata().map_err(|_| REQUEST_FAILED)?;
        if is_symlink_or_reparse(&post) || !post.is_file() {
            return Err(OPERATION_RESTRICTED);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if post.dev() != meta.dev() || post.ino() != meta.ino() || post.nlink() > 1 {
                return Err(OPERATION_RESTRICTED);
            }
        }
        return Ok(Some((file, post)));
    }
    Err(REQUEST_FAILED)
}

fn count_untracked_lines(canon_root: &CanonicalRoot, rel: &str) -> Option<u64> {
    let (file, meta) = open_confined_regular_file(canon_root, rel).ok()??;
    if meta.len() > DIFF_SIDE_LIMIT {
        return None;
    }
    if meta.len() == 0 {
        return Some(0);
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    file.take(DIFF_SIDE_LIMIT + 1).read_to_end(&mut buf).ok()?;
    if buf.is_empty() {
        return Some(0);
    }
    if buf.len() as u64 > DIFF_SIDE_LIMIT || buf[..buf.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
        return None;
    }
    let mut lines = buf.iter().filter(|&&b| b == b'\n').count() as u64;
    if buf.last().is_some_and(|&b| b != b'\n') {
        lines += 1;
    }
    Some(lines)
}

fn decode_fresh_text(bytes: &[u8]) -> Option<String> {
    if bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] == 0xfe {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return Some(cow.into_owned());
    }
    if bytes.len() >= 2 && bytes[0] == 0xfe && bytes[1] == 0xff {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return Some(cow.into_owned());
    }
    if bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

fn read_fresh_diff(canon_root: &CanonicalRoot, rel: &str) -> Result<String, &'static str> {
    let Some((file, meta)) = open_confined_regular_file(canon_root, rel)? else {
        // Missing file on disk matches `git diff --no-index /dev/null <path>` failing with empty diff.
        return Ok(String::new());
    };
    if meta.len() == 0 {
        return Ok(String::new());
    }
    let read_limit = meta.len().min(64 * 1024);
    let mut bytes = Vec::with_capacity(read_limit as usize);
    file.take(read_limit)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.is_empty() {
        return Ok(String::new());
    }
    let Some(text) = decode_fresh_text(&bytes) else {
        return Ok(format_binary_fresh_diff(rel));
    };

    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 != 0 {
            "100755"
        } else {
            "100644"
        }
    };
    #[cfg(not(unix))]
    let mode = "100644";

    Ok(format_text_fresh_diff(rel, mode, &text))
}

fn format_binary_fresh_diff(rel: &str) -> String {
    format!("diff --git a/{rel} b/{rel}\nBinary files /dev/null and b/{rel} differ\n")
}

fn format_text_fresh_diff(rel: &str, mode: &str, text: &str) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let count = lines.len();
    let header_range = if count == 1 {
        "@@ -0,0 +1 @@".to_owned()
    } else {
        format!("@@ -0,0 +1,{count} @@")
    };
    let mut out = String::with_capacity(text.len().min(FILE_DIFF_CHARS * 2) + 128);
    out.push_str(&format!(
        "diff --git a/{rel} b/{rel}\nnew file mode {mode}\n--- /dev/null\n+++ b/{rel}\n{header_range}\n"
    ));
    for line in &lines {
        if let Some(stripped) = line.strip_suffix('\n') {
            out.push('+');
            out.push_str(stripped);
            out.push('\n');
        } else {
            out.push('+');
            out.push_str(line);
            out.push_str("\n\\ No newline at end of file\n");
        }
    }
    out
}

fn read_tracked_diff<R>(
    root: &Path,
    file: &ChangedFile,
    run_git: &R,
) -> Result<String, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let mut args = vec![
        "--literal-pathspecs",
        "diff",
        "--no-ext-diff",
        "--no-color",
        "-M",
        "HEAD",
        "--",
    ];
    if file.status == "renamed"
        && let Some(old_path) = file.old_path.as_deref()
    {
        args.push(old_path);
    }
    args.push(file.path.as_str());
    run_git(root, &args)
}

fn check_git_attributes<R>(
    root: &Path,
    files: &[ChangedFile],
    run_git: &R,
) -> Result<(), &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let mut seen = HashSet::with_capacity(files.len());
    let mut paths: Vec<&str> = Vec::with_capacity(files.len());
    for file in files {
        if seen.insert(file.path.as_str()) {
            paths.push(file.path.as_str());
        }
        if file.status == "renamed"
            && let Some(old_path) = file.old_path.as_deref()
            && seen.insert(old_path)
        {
            paths.push(old_path);
        }
    }
    for chunk in paths.chunks(CHECK_ATTR_CHUNK) {
        let mut args = Vec::with_capacity(5 + chunk.len());
        args.extend(["check-attr", "-z", "filter", "working-tree-encoding", "--"]);
        args.extend_from_slice(chunk);
        let raw = run_git(root, &args)?;
        let fields: Vec<&str> = raw
            .strip_suffix('\0')
            .ok_or(REQUEST_FAILED)?
            .split('\0')
            .collect();
        if fields.len() != chunk.len() * 6 {
            return Err(REQUEST_FAILED);
        }
        for (i, &expected_path) in chunk.iter().enumerate() {
            let base = i * 6;
            if fields[base] != expected_path
                || fields[base + 1] != "filter"
                || fields[base + 3] != expected_path
                || fields[base + 4] != "working-tree-encoding"
            {
                return Err(REQUEST_FAILED);
            }
            if !matches!(fields[base + 2], "unspecified" | "unset" | "lfs") {
                return Err(OPERATION_RESTRICTED);
            }
        }
    }
    Ok(())
}

fn read_commit_subjects<R>(
    root: &Path,
    unborn: bool,
    run_git: &R,
) -> Result<(Vec<String>, Vec<String>), &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    if unborn {
        return Ok((Vec::new(), Vec::new()));
    }
    let limit = SUBJECTS.to_string();
    let recent_raw = run_git(
        root,
        &[
            "log",
            "-n",
            &limit,
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%s",
            "--",
        ],
    )?;
    let recent = parse_subject_lines(&recent_raw);

    let config_raw = run_git(root, &["config", "-z", "--list"])?;
    let email = last_config_value(&config_raw, "user.email")
        .map(trim_js)
        .unwrap_or("");
    if email.is_empty() {
        return Ok((recent, Vec::new()));
    }
    if email.chars().any(char::is_control) {
        return Ok((recent, Vec::new()));
    }

    let author_arg = format!("--author={email}");
    let own_raw = run_git(
        root,
        &[
            "log",
            "-n",
            &limit,
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%s",
            "--fixed-strings",
            &author_arg,
            "--",
        ],
    )?;
    let listed: HashSet<&str> = recent.iter().map(String::as_str).collect();
    let own = parse_subject_lines(&own_raw)
        .into_iter()
        .filter(|subject| !listed.contains(subject.as_str()))
        .collect();
    Ok((recent, own))
}

fn parse_subject_lines(output: &str) -> Vec<String> {
    output
        .split('\n')
        .map(trim_js)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn last_config_value<'a>(config_z: &'a str, target_key: &str) -> Option<&'a str> {
    config_z
        .split('\0')
        .filter(|record| !record.is_empty())
        .rev()
        .find_map(|record| {
            let (key, value) = record.split_once('\n').unwrap_or((record, ""));
            (key == target_key).then_some(value)
        })
}

/// Clips a unified diff at the last newline at or before `limit` UTF-16 code units,
/// never splitting a UTF-16 surrogate pair, matching `clip()` in `commit-context.ts`.
fn clip_diff(diff: &str, limit: usize) -> String {
    if utf16_len(diff) <= limit {
        return diff.to_owned();
    }
    let mut u16_pos = 0usize;
    let mut last_nl_byte: Option<usize> = None;
    let mut prefix_end_byte = 0usize;
    for (byte_idx, ch) in diff.char_indices() {
        let ch_u16 = ch.len_utf16();
        if ch == '\n' && u16_pos <= limit {
            last_nl_byte = Some(byte_idx);
        }
        if u16_pos + ch_u16 <= limit {
            prefix_end_byte = byte_idx + ch.len_utf8();
        }
        u16_pos += ch_u16;
        if u16_pos > limit {
            break;
        }
    }
    let kept = match last_nl_byte {
        Some(nl_idx) if nl_idx > 0 => &diff[..nl_idx],
        _ => &diff[..prefix_end_byte],
    };
    format!("{kept}\n[diff cut]\n")
}

// ---------------------------------------------------------------------------
// Rename old-path occupancy check (mirrors `assertRenameOldPathsSafe`)
// ---------------------------------------------------------------------------

struct SelectedPaths<'a> {
    exact: HashSet<&'a str>,
    list: Vec<&'a str>,
    folded_ascii: HashMap<String, Vec<&'a str>>,
    has_non_ascii: bool,
}

impl<'a> SelectedPaths<'a> {
    fn from_files(files: &'a [ChangedFile]) -> Self {
        let mut exact = HashSet::new();
        let mut list = Vec::new();
        let mut folded_ascii: HashMap<String, Vec<&'a str>> = HashMap::new();
        let mut has_non_ascii = false;
        for file in files {
            if file.status == "deleted" {
                continue;
            }
            let p = file.path.as_str();
            if exact.insert(p) {
                list.push(p);
            }
            if p.is_ascii() {
                folded_ascii
                    .entry(p.to_ascii_lowercase())
                    .or_default()
                    .push(p);
            } else {
                has_non_ascii = true;
            }
        }
        Self {
            exact,
            list,
            folded_ascii,
            has_non_ascii,
        }
    }
}

fn assert_rename_old_paths_safe(
    canon_root: &CanonicalRoot,
    files: &[ChangedFile],
) -> Result<(), &'static str> {
    let renamed: Vec<&ChangedFile> = files
        .iter()
        .filter(|f| f.status == "renamed" && f.old_path.is_some())
        .collect();
    if renamed.is_empty() {
        return Ok(());
    }
    let selected = SelectedPaths::from_files(files);
    for file in renamed {
        let old_path = file.old_path.as_deref().ok_or(REQUEST_FAILED)?;
        inspect_target_occupancy(&canon_root.path, old_path, &selected)?;
    }
    Ok(())
}

fn inspect_target_occupancy(
    root: &Path,
    target_path: &str,
    selected: &SelectedPaths<'_>,
) -> Result<(), &'static str> {
    let segments: Vec<&str> = target_path.split('/').collect();
    if segments.is_empty()
        || segments
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return Err(OPERATION_RESTRICTED);
    }
    let mut full = root.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        full.push(seg);
        let meta = match fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(err) if is_gone_error(&err) => break,
            Err(_) => return Err(REQUEST_FAILED),
        };
        let rel = segments[..=idx].join("/");
        if idx + 1 < segments.len() {
            if !meta.is_dir() || is_symlink_or_reparse(&meta) {
                if !is_path_selected(root, &rel, selected)? {
                    return Err(REQUEST_FAILED);
                }
                break;
            }
            continue;
        }
        if meta.is_dir() && !is_symlink_or_reparse(&meta) {
            let mut visited = 0usize;
            if has_unselected_descendant(root, target_path, selected, 0, &mut visited)? {
                return Err(REQUEST_FAILED);
            }
            return Ok(());
        }
        if !is_path_selected(root, target_path, selected)? {
            return Err(REQUEST_FAILED);
        }
    }
    Ok(())
}

fn has_unselected_descendant(
    root: &Path,
    dir_rel: &str,
    selected: &SelectedPaths<'_>,
    depth: usize,
    visited: &mut usize,
) -> Result<bool, &'static str> {
    if depth >= MAX_RENAME_DIR_DEPTH {
        return Err(OPERATION_RESTRICTED);
    }
    let mut dir_path = root.to_path_buf();
    for seg in dir_rel.split('/') {
        dir_path.push(seg);
    }
    let entries: Vec<fs::DirEntry> = fs::read_dir(&dir_path)
        .map_err(|_| REQUEST_FAILED)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| REQUEST_FAILED)?;
    // Empty directories cannot appear in git status, so they are never covered by selected files.
    if entries.is_empty() {
        return Ok(true);
    }
    for entry in entries {
        *visited += 1;
        if *visited > MAX_RENAME_DIR_ENTRIES {
            return Err(OPERATION_RESTRICTED);
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| OPERATION_RESTRICTED)?;
        let child_rel = format!("{dir_rel}/{name}");
        let meta = fs::symlink_metadata(entry.path()).map_err(|_| REQUEST_FAILED)?;
        if meta.is_dir() && !is_symlink_or_reparse(&meta) {
            if has_unselected_descendant(root, &child_rel, selected, depth + 1, visited)? {
                return Ok(true);
            }
        } else if !is_path_selected(root, &child_rel, selected)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_path_selected(
    root: &Path,
    candidate_rel: &str,
    selected: &SelectedPaths<'_>,
) -> Result<bool, &'static str> {
    if selected.exact.contains(candidate_rel) {
        return Ok(true);
    }
    if !candidate_rel.is_ascii() || selected.has_non_ascii {
        for &alias in &selected.list {
            if is_same_directory_entry(root, candidate_rel, alias)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    let Some(aliases) = selected
        .folded_ascii
        .get(&candidate_rel.to_ascii_lowercase())
    else {
        return Ok(false);
    };
    for &alias in aliases {
        if is_same_directory_entry(root, candidate_rel, alias)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_same_directory_entry(root: &Path, rel_a: &str, rel_b: &str) -> Result<bool, &'static str> {
    if rel_a == rel_b {
        return Ok(true);
    }
    let segs_a: Vec<&str> = rel_a.split('/').collect();
    let segs_b: Vec<&str> = rel_b.split('/').collect();
    if segs_a.len() != segs_b.len() {
        return Ok(false);
    }
    let mut dir_a = root.to_path_buf();
    let mut dir_b = root.to_path_buf();
    for (&seg_a, &seg_b) in segs_a.iter().zip(segs_b.iter()) {
        let next_a = dir_a.join(seg_a);
        let next_b = dir_b.join(seg_b);
        if seg_a != seg_b {
            let (Ok(info_a), Ok(info_b)) =
                (fs::symlink_metadata(&next_a), fs::symlink_metadata(&next_b))
            else {
                return Ok(false);
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if info_a.dev() != info_b.dev() || info_a.ino() != info_b.ino() {
                    return Ok(false);
                }
            }
            #[cfg(not(unix))]
            {
                if is_symlink_or_reparse(&info_a) || is_symlink_or_reparse(&info_b) {
                    return Ok(false);
                }
                let (Ok(ca), Ok(cb)) = (fs::canonicalize(&next_a), fs::canonicalize(&next_b))
                else {
                    return Ok(false);
                };
                if ca != cb {
                    return Ok(false);
                }
            }
            let mut has_a = false;
            let mut has_b = false;
            let Ok(iter) = fs::read_dir(&dir_a) else {
                return Ok(false);
            };
            for entry in iter.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    has_a |= name == seg_a;
                    has_b |= name == seg_b;
                }
            }
            if has_a && has_b {
                return Ok(false);
            }
        }
        dir_a = next_a;
        dir_b = next_b;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    const OID: &str = "1111111111111111111111111111111111111111";
    const ZERO: &str = "0000000000000000000000000000000000000000";
    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempRepo {
        dir: PathBuf,
        global_cfg: PathBuf,
    }

    impl TempRepo {
        fn new(label: &str) -> Self {
            let base = std::env::temp_dir().join(format!(
                "kettu-drafts-commit-{label}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let dir = base.join("repo");
            let global_cfg = base.join("gitconfig");
            fs::create_dir_all(&dir).expect("mkdir repo");
            fs::write(&global_cfg, "").expect("write empty global config");
            Self { dir, global_cfg }
        }

        fn init_bare_marker(&self) {
            fs::create_dir_all(self.dir.join(".git")).expect("mkdir .git");
        }

        fn write(&self, rel: &str, content: &[u8]) {
            let full = self.dir.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("mkdir parent");
            }
            fs::write(full, content).expect("write file");
        }

        fn git(&self, args: &[&str]) -> Result<String, &'static str> {
            let out = Command::new("git")
                .arg("-C")
                .arg(&self.dir)
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &self.global_cfg)
                .env("GIT_AUTHOR_NAME", "Test Author")
                .env("GIT_AUTHOR_EMAIL", "me@example.com")
                .env("GIT_COMMITTER_NAME", "Test Author")
                .env("GIT_COMMITTER_EMAIL", "me@example.com")
                .env("LC_ALL", "C")
                .output()
                .map_err(|_| REQUEST_FAILED)?;
            if !out.status.success() {
                return Err(REQUEST_FAILED);
            }
            String::from_utf8(out.stdout).map_err(|_| REQUEST_FAILED)
        }

        fn git_ok(&self, args: &[&str]) -> String {
            self.git(args).expect("git command should succeed")
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            if let Some(parent) = self.dir.parent() {
                let _ = fs::remove_dir_all(parent);
            }
        }
    }

    fn test_fields(data: &Value, required: &[&str], optional: &[&str]) -> Result<(), &'static str> {
        let obj = data.as_object().ok_or(INVALID_REQUEST)?;
        for key in ["action", "project", "version"]
            .into_iter()
            .chain(required.iter().copied())
        {
            if !obj.contains_key(key) {
                return Err(INVALID_REQUEST);
            }
        }
        for key in obj.keys() {
            let k = key.as_str();
            if !matches!(k, "action" | "project" | "version")
                && !required.contains(&k)
                && !optional.contains(&k)
            {
                return Err(INVALID_REQUEST);
            }
        }
        Ok(())
    }

    fn test_is_oid(s: &str) -> bool {
        matches!(s.len(), 40 | 64)
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    fn safe_ok(s: &str) -> bool {
        !s.contains("SECRET")
            && !s
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    }

    fn attr_unspecified(paths: &[&str]) -> String {
        let mut out = String::new();
        for p in paths {
            out.push_str(&format!(
                "{p}\0filter\0unspecified\0{p}\0working-tree-encoding\0unspecified\0"
            ));
        }
        out
    }

    #[test]
    fn clip_diff_respects_newline_and_surrogate_boundaries() {
        assert_eq!(clip_diff("short\n", 10), "short\n");
        assert_eq!(clip_diff("abc\ndef\nghi", 3), "abc\n[diff cut]\n");
        assert_eq!(clip_diff("abc\ndef\nghi", 5), "abc\n[diff cut]\n");
        assert_eq!(clip_diff("\nabcdef", 3), "\nab\n[diff cut]\n");
        assert_eq!(clip_diff("ab\u{1F600}cd", 3), "ab\n[diff cut]\n");
        assert_eq!(clip_diff("ab\u{1F600}\ncd", 4), "ab\u{1F600}\n[diff cut]\n");
    }

    #[test]
    fn enforces_authorization_validation_and_handles_special_encoding() {
        let repo = TempRepo::new("auth");
        repo.init_bare_marker();
        repo.write("ok.txt", b"hello\n");
        repo.write("utf16.txt", &[0xff, 0xfe, b'h', 0, b'i', 0]);
        repo.write("gbk.txt", &[0xc4, 0xe3, 0xba, 0xc3]);

        let status = json!({
            "kind": "repo",
            "workspacePrefix": null,
            "oid": OID,
            "files": [
                { "path": "ok.txt", "oldPath": null, "status": "untracked", "insertions": 1, "deletions": 0 },
                { "path": "utf16.txt", "oldPath": null, "status": "untracked", "insertions": null, "deletions": null },
                { "path": "gbk.txt", "oldPath": null, "status": "untracked", "insertions": null, "deletions": null },
                { "path": "boom.txt", "oldPath": null, "status": "conflicted", "insertions": null, "deletions": null },
            ],
        });

        // Empty, duplicate, unauthorized, or conflicted paths are invalid_request.
        for bad_paths in [
            json!([]),
            json!(["ok.txt", "ok.txt"]),
            json!(["not-in-status.txt"]),
            json!(["boom.txt"]),
        ] {
            let req = json!({
                "action": "commitMessage", "project": "p", "version": 1, "paths": bad_paths,
            });
            assert_eq!(
                build(
                    &repo.dir,
                    &status,
                    &req,
                    &|_, _| Err(REQUEST_FAILED),
                    &safe_ok,
                    &test_fields,
                    &test_is_oid
                ),
                Err(INVALID_REQUEST)
            );
        }

        // UTF-16 BOM and non-UTF-8 fresh files decode natively without failing.
        for enc_path in ["utf16.txt", "gbk.txt"] {
            let req = json!({
                "action": "commitMessage", "project": "p", "version": 1, "paths": [enc_path],
            });
            let porcelain = format!("# branch.oid {OID}\0# branch.head main\0? {enc_path}\0");
            let res = build(
                &repo.dir,
                &status,
                &req,
                &|_, args| match args[0] {
                    "status" => Ok(porcelain.clone()),
                    "diff" => Ok(String::new()),
                    "check-attr" => Ok(attr_unspecified(&[enc_path])),
                    "log" => Ok("init\n".to_owned()),
                    "config" => Ok(String::new()),
                    _ => Err(REQUEST_FAILED),
                },
                &safe_ok,
                &test_fields,
                &test_is_oid,
            )
            .expect("special encoding stays native");
            assert!(
                res["diff"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("diff --git a/{enc_path} b/{enc_path}"))
            );
        }

        // Active custom external filter attribute is restricted.
        let req = json!({
            "action": "commitMessage", "project": "p", "version": 1, "paths": ["ok.txt"],
        });
        let porcelain = format!("# branch.oid {OID}\0# branch.head main\0? ok.txt\0");
        let res = build(
            &repo.dir,
            &status,
            &req,
            &|_, args| match args[0] {
                "status" => Ok(porcelain.clone()),
                "diff" => Ok(String::new()),
                "check-attr" => Ok(
                    "ok.txt\0filter\0custom-smudge\0ok.txt\0working-tree-encoding\0unspecified\0"
                        .to_owned(),
                ),
                _ => Err(REQUEST_FAILED),
            },
            &safe_ok,
            &test_fields,
            &test_is_oid,
        );
        assert_eq!(res, Err(OPERATION_RESTRICTED));
    }

    #[test]
    fn enforces_diff_budget_and_dedupes_own_subjects() {
        let repo = TempRepo::new("budget");
        repo.init_bare_marker();
        let big_line = "x".repeat(5_500);
        let status = json!({
            "kind": "repo",
            "workspacePrefix": null,
            "oid": OID,
            "files": [
                { "path": "a.txt", "oldPath": null, "status": "modified", "insertions": 1, "deletions": 0 },
                { "path": "b.txt", "oldPath": null, "status": "modified", "insertions": 1, "deletions": 0 },
                { "path": "c.txt", "oldPath": null, "status": "modified", "insertions": 1, "deletions": 0 },
                { "path": "d.txt", "oldPath": null, "status": "modified", "insertions": 1, "deletions": 0 },
                { "path": "e.txt", "oldPath": null, "status": "modified", "insertions": 1, "deletions": 0 },
            ],
        });
        let porcelain = [
            format!("# branch.oid {OID}"),
            "# branch.head main".to_owned(),
            format!("1 .M N... 100644 100644 100644 {OID} {ZERO} a.txt"),
            format!("1 .M N... 100644 100644 100644 {OID} {ZERO} b.txt"),
            format!("1 .M N... 100644 100644 100644 {OID} {ZERO} c.txt"),
            format!("1 .M N... 100644 100644 100644 {OID} {ZERO} d.txt"),
            format!("1 .M N... 100644 100644 100644 {OID} {ZERO} e.txt"),
            String::new(),
        ]
        .join("\0");
        let req = json!({
            "action": "commitMessage",
            "project": "p",
            "version": 1,
            "paths": ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"],
        });

        let ctx = build(
            &repo.dir,
            &status,
            &req,
            &|_, args| match args[0] {
                "status" => Ok(porcelain.clone()),
                "diff" if args.contains(&"--numstat") => Ok(
                    "1\t0\ta.txt\x001\t0\tb.txt\x001\t0\tc.txt\x001\t0\td.txt\x001\t0\te.txt\0"
                        .into(),
                ),
                "check-attr" => Ok(attr_unspecified(&[
                    "a.txt", "b.txt", "c.txt", "d.txt", "e.txt",
                ])),
                "--literal-pathspecs" => {
                    let p = *args.last().unwrap();
                    Ok(format!(
                        "diff --git a/{p} b/{p}\n+{big_line}\n+{big_line}\n"
                    ))
                }
                "log" if args.iter().any(|a| a.starts_with("--author=")) => {
                    Ok("feat: shared\nfix: older mine\n".to_owned())
                }
                "log" => Ok("feat: shared\nchore: other\n".to_owned()),
                "config" => Ok("user.email\nme@example.com\0".to_owned()),
                _ => Err(REQUEST_FAILED),
            },
            &safe_ok,
            &test_fields,
            &test_is_oid,
        )
        .expect("commit context");

        assert_eq!(ctx["recent"], json!(["feat: shared", "chore: other"]));
        assert_eq!(ctx["own"], json!(["fix: older mine"]));
        // Each clipped file is ~5538 chars, so 4 fit cleanly and the 5th gets clipped to remaining budget.
        let diff = ctx["diff"].as_str().expect("diff string");
        assert!(diff.contains("[diff cut]"));
        assert!(utf16_len(diff) <= DIFF_CHARS + 128);
        assert_eq!(ctx["files"].as_array().map(Vec::len), Some(5));
    }

    #[test]
    fn real_repo_commit_context_handles_literal_pathspecs_renames_untracked_and_unborn() {
        let repo = TempRepo::new("real");
        repo.git_ok(&["init", "-q", "-b", "main"]);
        repo.git_ok(&["config", "user.email", "me@example.com"]);
        repo.git_ok(&["config", "user.name", "Test Author"]);
        repo.write("[id].ts", b"export const route = 'v1'\n");
        repo.write("i.ts", b"export const iVal = 'v1'\n");
        repo.write("d.ts", b"export const dVal = 'v1'\n");
        repo.write("old.ts", b"export const moved = 1\n");
        repo.git_ok(&["add", "-f", "."]);
        repo.git_ok(&["commit", "-q", "-m", "feat: initial"]);

        repo.write("[id].ts", b"export const route = 'v2-bracketed'\n");
        repo.write("i.ts", b"export const iVal = 'v2-unselected-i'\n");
        repo.write("d.ts", b"export const dVal = 'v2-unselected-d'\n");
        repo.write("fresh.txt", b"line one\nline two\n");
        repo.git_ok(&["mv", "--", "old.ts", "new.ts"]);
        let head = repo.git_ok(&["rev-parse", "HEAD"]).trim().to_owned();

        let status = json!({
            "kind": "repo",
            "workspacePrefix": null,
            "oid": head,
            "files": [
                { "path": "[id].ts", "oldPath": null, "status": "modified", "insertions": 1, "deletions": 1 },
                { "path": "fresh.txt", "oldPath": null, "status": "untracked", "insertions": 2, "deletions": 0 },
                { "path": "new.ts", "oldPath": "old.ts", "status": "renamed", "insertions": 0, "deletions": 0 },
            ],
        });
        let req = json!({
            "action": "commitMessage",
            "project": repo.dir.to_str().unwrap(),
            "version": 1,
            "paths": ["[id].ts", "fresh.txt", "new.ts"],
        });

        let ctx = build(
            &repo.dir,
            &status,
            &req,
            &|_, args| repo.git(args),
            &safe_ok,
            &test_fields,
            &test_is_oid,
        )
        .expect("real commit context");

        let diff = ctx["diff"].as_str().unwrap();
        assert!(diff.contains("diff --git a/[id].ts b/[id].ts"));
        assert!(diff.contains("v2-bracketed"));
        assert!(!diff.contains("v2-unselected-i"));
        assert!(!diff.contains("v2-unselected-d"));
        assert!(diff.contains("diff --git a/fresh.txt b/fresh.txt"));
        assert!(diff.contains("+line one\n+line two\n"));
        assert!(diff.contains("diff --git a/old.ts b/new.ts"));
        assert_eq!(ctx["omitted"], 0);
        assert_eq!(ctx["recent"], json!(["feat: initial"]));
        assert_eq!(ctx["own"], json!([]));
        assert_eq!(ctx["files"][1]["insertions"], 2);
        assert_eq!(ctx["files"][1]["deletions"], 0);

        // Creating an unselected file at rename oldPath blocks commit context.
        repo.write("old.ts", b"unselected replacement\n");
        let blocked = build(
            &repo.dir,
            &status,
            &req,
            &|_, args| repo.git(args),
            &safe_ok,
            &test_fields,
            &test_is_oid,
        );
        assert_eq!(blocked, Err(REQUEST_FAILED));

        // Unborn repo works without calling git log.
        let unborn = TempRepo::new("unborn");
        unborn.git_ok(&["init", "-q", "-b", "main"]);
        unborn.write("first.ts", b"export const a = 1\n");
        unborn.git_ok(&["add", "--", "first.ts"]);
        let unborn_status = json!({
            "kind": "repo",
            "workspacePrefix": null,
            "oid": null,
            "files": [
                { "path": "first.ts", "oldPath": null, "status": "added", "insertions": 1, "deletions": 0 }
            ],
        });
        let unborn_req = json!({
            "action": "commitMessage",
            "project": unborn.dir.to_str().unwrap(),
            "version": 1,
            "paths": ["first.ts"],
        });
        let unborn_ctx = build(
            &unborn.dir,
            &unborn_status,
            &unborn_req,
            &|_, args| unborn.git(args),
            &safe_ok,
            &test_fields,
            &test_is_oid,
        )
        .expect("unborn commit context");
        assert_eq!(unborn_ctx["recent"], json!([]));
        assert_eq!(unborn_ctx["own"], json!([]));
        assert_eq!(unborn_ctx["omitted"], 0);
        assert!(
            unborn_ctx["diff"]
                .as_str()
                .unwrap()
                .contains("+export const a = 1\n")
        );
        assert_eq!(unborn_ctx["files"][0]["insertions"], 1);
        assert_eq!(unborn_ctx["files"][0]["deletions"], 0);
    }
}
