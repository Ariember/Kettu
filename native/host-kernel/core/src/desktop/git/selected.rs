//! Direct write-plan preparation for local single-root Git `commit` and `discard`.
//!
//! Pure planning module: validates request fields and snapshot/fresh parity,
//! verifies live read-only porcelain state and filesystem safety, and returns
//! a `WritePlan` or conservatively delegates via `Err("needs_host")`.

use serde_json::Value;
use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::path::{Component, Path, PathBuf};
use std::{fs, io};

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const NEEDS_HOST: &str = "needs_host";
const MAX_PATHS: usize = 1_000;
const MAX_MESSAGE_U16: usize = 65_536;
const MAX_PATH_U16: usize = 4_096;
const MAX_SEGMENT_U16: usize = 255;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// Prepares a direct Git write plan for `commit` or `discard` on a single-root repo.
pub(super) fn prepare(
    root: &Path,
    request: &Value,
    snapshot: &Value,
    fresh: &Value,
) -> Result<super::WritePlan, &'static str> {
    prepare_with(root, request, snapshot, fresh, super::run, super::safe_text)
}

enum Action<'a> {
    Commit(&'a str, Vec<&'a str>),
    DiscardEntries(Vec<(&'a str, &'a str)>),
    DiscardPaths(Vec<&'a str>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct WireFile<'a> {
    path: &'a str,
    old_path: Option<&'a str>,
    status: &'a str,
    insertions: Option<u64>,
    deletions: Option<u64>,
}

fn prepare_with<R, S>(
    root: &Path,
    request: &Value,
    snapshot: &Value,
    fresh: &Value,
    run_git: R,
    safe_text: S,
) -> Result<super::WritePlan, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
{
    let action = parse_request(request, &safe_text)?;
    let (is_commit, commit_msg, selected) = resolve_and_verify(&action, snapshot, fresh)?;
    let (canon_root, root_dev) = validate_repo_root(root)?;
    verify_porcelain(root, fresh, is_commit, &selected, &run_git)?;
    verify_disk_paths(&canon_root, root_dev, &selected)?;

    let mut args = Vec::with_capacity(5 + selected.len());
    let stdin = match commit_msg {
        Some(msg) => {
            args.extend(["commit", "--only", "-F", "-", "--"].map(str::to_owned));
            Some(msg.as_bytes().to_vec())
        }
        None => {
            args.extend(
                ["restore", "--source=HEAD", "--staged", "--worktree", "--"].map(str::to_owned),
            );
            None
        }
    };
    args.extend(selected.into_iter().map(|(p, _)| p.to_owned()));
    Ok(super::WritePlan { args, stdin })
}

fn parse_request<'a, S: Fn(&str) -> bool>(
    request: &'a Value,
    safe: &S,
) -> Result<Action<'a>, &'static str> {
    let obj = request.as_object().ok_or(INVALID_REQUEST)?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !matches!(action, "commit" | "discard") || obj.contains_key("handle") {
        return Err(NEEDS_HOST);
    }
    let has_fields = |req: &[&str], opt: &[&str]| {
        req.iter().all(|k| obj.contains_key(*k))
            && obj
                .keys()
                .all(|k| req.contains(&k.as_str()) || opt.contains(&k.as_str()))
    };
    obj.get("project")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(INVALID_REQUEST)?;
    obj.get("version")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0 && v <= u32::MAX as u64)
        .ok_or(INVALID_REQUEST)?;
    let parse_paths = |raw: Option<&'a Value>| -> Result<Vec<&'a str>, &'static str> {
        let arr = raw
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty() && a.len() <= MAX_PATHS)
            .ok_or(INVALID_REQUEST)?;
        let (mut seen, mut out) = (
            HashSet::with_capacity(arr.len()),
            Vec::with_capacity(arr.len()),
        );
        for item in arr {
            let p = item
                .as_str()
                .filter(|p| valid_path(p, safe))
                .ok_or(INVALID_REQUEST)?;
            if !seen.insert(p) {
                return Err(INVALID_REQUEST);
            }
            out.push(p);
        }
        Ok(out)
    };
    if action == "commit" {
        if !has_fields(
            &["project", "action", "version", "message", "paths"],
            &["confirmed"],
        ) || obj
            .get("confirmed")
            .is_some_and(|c| *c != Value::Bool(true))
        {
            return Err(INVALID_REQUEST);
        }
        let msg = obj
            .get("message")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        let trimmed = msg.trim();
        if trimmed.is_empty()
            || utf16_len(msg) > MAX_MESSAGE_U16
            || msg.contains('\0')
            || !safe(msg)
        {
            return Err(INVALID_REQUEST);
        }
        return Ok(Action::Commit(trimmed, parse_paths(obj.get("paths"))?));
    }
    if !has_fields(
        &["project", "action", "version", "confirmed"],
        &["paths", "entries"],
    ) || obj.get("confirmed") != Some(&Value::Bool(true))
    {
        return Err(INVALID_REQUEST);
    }
    if let Some(raw) = obj.get("entries") {
        let arr = raw
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= MAX_PATHS)
            .ok_or(INVALID_REQUEST)?;
        let (mut seen, mut out) = (
            HashSet::with_capacity(arr.len()),
            Vec::with_capacity(arr.len()),
        );
        for item in arr {
            let rec = item
                .as_object()
                .filter(|m| m.len() == 2)
                .ok_or(INVALID_REQUEST)?;
            let path = rec
                .get("path")
                .and_then(Value::as_str)
                .filter(|p| valid_path(p, safe))
                .ok_or(INVALID_REQUEST)?;
            let st = rec
                .get("status")
                .and_then(Value::as_str)
                .filter(|&s| is_change_status(s) && s != "conflicted")
                .ok_or(INVALID_REQUEST)?;
            if !seen.insert((st, path)) {
                return Err(INVALID_REQUEST);
            }
            out.push((path, st));
        }
        Ok(Action::DiscardEntries(out))
    } else if obj.contains_key("paths") {
        Ok(Action::DiscardPaths(parse_paths(obj.get("paths"))?))
    } else {
        Err(INVALID_REQUEST)
    }
}

fn resolve_and_verify<'a>(
    action: &Action<'a>,
    snapshot: &'a Value,
    fresh: &'a Value,
) -> Result<(bool, Option<&'a str>, Vec<(&'a str, &'a str)>), &'static str> {
    if snapshot.get("kind").and_then(Value::as_str) != Some("repo") {
        return Err(OPERATION_RESTRICTED);
    }
    let snap_files = parse_wire_files(snapshot)?;
    let (mut snap_sel, mut delegate) = (Vec::new(), false);
    match action {
        Action::Commit(_, paths) => {
            for &p in paths {
                let m: Vec<_> = snap_files
                    .iter()
                    .copied()
                    .filter(|f| f.path == p && f.status != "conflicted")
                    .collect();
                if m.is_empty() {
                    return Err(INVALID_REQUEST);
                }
                delegate |= m.len() > 1;
                snap_sel.extend(m);
            }
        }
        Action::DiscardEntries(entries) => {
            for &(p, st) in entries {
                let m: Vec<_> = snap_files
                    .iter()
                    .copied()
                    .filter(|f| f.path == p && f.status == st)
                    .collect();
                if m.is_empty() {
                    return Err(INVALID_REQUEST);
                }
                delegate |= m.len() > 1;
                snap_sel.push(m[0]);
            }
        }
        Action::DiscardPaths(paths) => {
            for &p in paths {
                let m: Vec<_> = snap_files
                    .iter()
                    .copied()
                    .filter(|f| f.path == p && f.status != "conflicted")
                    .collect();
                if m.len() != 1 {
                    return Err(INVALID_REQUEST);
                }
                snap_sel.push(m[0]);
            }
        }
    }
    let writable = |s: &Value| {
        s.get("kind").and_then(Value::as_str) == Some("repo")
            && s.get("operation").is_none_or(Value::is_null)
            && s.get("conflicts").and_then(Value::as_u64) == Some(0)
    };
    if !writable(snapshot)
        || !writable(fresh)
        || ["oid", "branch", "detached"]
            .iter()
            .any(|&k| snapshot.get(k) != fresh.get(k))
    {
        return Err(OPERATION_RESTRICTED);
    }
    let fresh_files = parse_wire_files(fresh)?;
    let (is_commit, commit_msg) = match action {
        Action::Commit(msg, paths) => {
            for &p in paths {
                let s_all: Vec<_> = snap_files.iter().copied().filter(|f| f.path == p).collect();
                let f_all: Vec<_> = fresh_files
                    .iter()
                    .copied()
                    .filter(|f| f.path == p)
                    .collect();
                if s_all.len() != f_all.len() || !s_all.iter().all(|s| f_all.contains(s)) {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            (true, Some(*msg))
        }
        Action::DiscardEntries(_) | Action::DiscardPaths(_) => {
            for &prev in &snap_sel {
                if fresh_files
                    .iter()
                    .find(|f| f.path == prev.path && f.status == prev.status)
                    != Some(&prev)
                {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            (false, None)
        }
    };
    let has_prefix = |s: &Value| {
        s.get("workspacePrefix")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty())
    };
    if has_prefix(snapshot)
        || has_prefix(fresh)
        || delegate
        || fresh
            .get("oid")
            .and_then(Value::as_str)
            .is_none_or(|o| !is_oid(o))
    {
        return Err(NEEDS_HOST);
    }
    let (mut seen, mut out) = (
        HashSet::with_capacity(snap_sel.len()),
        Vec::with_capacity(snap_sel.len()),
    );
    for f in snap_sel {
        let ok = if is_commit {
            matches!(f.status, "modified" | "deleted" | "added")
        } else {
            matches!(f.status, "modified" | "deleted")
        };
        if !ok || f.old_path.is_some() || !seen.insert(f.path) {
            return Err(NEEDS_HOST);
        }
        out.push((f.path, f.status));
    }
    Ok((is_commit, commit_msg, out))
}

fn parse_wire_files(status: &Value) -> Result<Vec<WireFile<'_>>, &'static str> {
    let opt_u64 = |v: Option<&Value>| match v {
        None | Some(Value::Null) => Ok(None),
        Some(n) => n.as_u64().map(Some).ok_or(NEEDS_HOST),
    };
    status
        .get("files")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?
        .iter()
        .map(|item| {
            let o = item.as_object().ok_or(NEEDS_HOST)?;
            let old_path = match o.get("oldPath") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                Some(_) => return Err(NEEDS_HOST),
            };
            Ok(WireFile {
                path: o.get("path").and_then(Value::as_str).ok_or(NEEDS_HOST)?,
                old_path,
                status: o.get("status").and_then(Value::as_str).ok_or(NEEDS_HOST)?,
                insertions: opt_u64(o.get("insertions"))?,
                deletions: opt_u64(o.get("deletions"))?,
            })
        })
        .collect()
}

fn verify_porcelain<R: Fn(&Path, &[&str]) -> Result<String, &'static str>>(
    root: &Path,
    fresh: &Value,
    is_commit: bool,
    selected: &[(&str, &str)],
    run_git: &R,
) -> Result<(), &'static str> {
    let raw = run_git(
        root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ],
    )?;
    let (mut live_oid, mut live_head, mut all_paths, mut iter) =
        (None, None, Vec::new(), raw.split('\0'));
    let mut ordinary: HashMap<&str, Option<(&str, &str, &str, &str, &str)>> = HashMap::new();
    while let Some(rec) = iter.next() {
        let Some(&tag) = rec.as_bytes().first() else {
            continue;
        };
        match tag {
            b'#' => {
                if let Some(v) = rec.strip_prefix("# branch.oid ") {
                    live_oid = Some(v);
                } else if let Some(v) = rec.strip_prefix("# branch.head ") {
                    live_head = Some(v);
                }
            }
            b'1' => {
                let p: Vec<&str> = rec.splitn(9, ' ').collect();
                if p.len() != 9 || p[0] != "1" || p[8].is_empty() {
                    return Err(NEEDS_HOST);
                }
                all_paths.push(p[8]);
                ordinary
                    .entry(p[8])
                    .and_modify(|s| *s = None)
                    .or_insert(Some((p[1], p[2], p[3], p[4], p[5])));
            }
            b'2' => {
                let path = rec
                    .splitn(10, ' ')
                    .nth(9)
                    .filter(|s| !s.is_empty())
                    .ok_or(NEEDS_HOST)?;
                let orig = iter.next().filter(|s| !s.is_empty()).ok_or(NEEDS_HOST)?;
                all_paths.extend([path, orig]);
            }
            b'u' => return Err(OPERATION_RESTRICTED),
            b'?' | b'!' => all_paths.push(
                rec.get(2..)
                    .map(|s| s.trim_end_matches('/'))
                    .filter(|s| !s.is_empty())
                    .ok_or(NEEDS_HOST)?,
            ),
            _ => return Err(NEEDS_HOST),
        }
    }
    let (Some(oid), Some(head)) = (live_oid, live_head) else {
        return Err(NEEDS_HOST);
    };
    let (live_branch, live_detached) = if head == "(detached)" {
        (None, true)
    } else {
        (Some(head), false)
    };
    if Some(oid) != fresh.get("oid").and_then(Value::as_str)
        || live_branch != fresh.get("branch").and_then(Value::as_str)
        || live_detached != (fresh.get("detached").and_then(Value::as_bool) == Some(true))
    {
        return Err(OPERATION_RESTRICTED);
    }

    let reg = |m: &str| matches!(m, "100644" | "100755");
    for &(path, status) in selected {
        let Some(slot) = ordinary.get(path) else {
            return Err(if all_paths.contains(&path) {
                NEEDS_HOST
            } else {
                OPERATION_RESTRICTED
            });
        };
        let &(xy, sub, mh, mi, mw) = slot.as_ref().ok_or(NEEDS_HOST)?;
        let simple = sub == "N..."
            && match status {
                "modified" => matches!(xy, "M." | ".M" | "MM") && reg(mh) && reg(mi) && reg(mw),
                "deleted" => {
                    matches!(xy, "D." | ".D" | "MD")
                        && reg(mh)
                        && mw == "000000"
                        && if xy == "D." { mi == "000000" } else { reg(mi) }
                }
                "added" if is_commit => {
                    matches!(xy, "A." | "AM") && mh == "000000" && reg(mi) && reg(mw)
                }
                _ => false,
            };
        if !simple {
            return Err(NEEDS_HOST);
        }
        let mut exact_seen = 0usize;
        for &other in &all_paths {
            if other == path {
                exact_seen += 1;
                if exact_seen > 1 {
                    return Err(NEEDS_HOST);
                }
            } else if paths_conflict(path, other) {
                return Err(NEEDS_HOST);
            }
        }
    }
    Ok(())
}

fn may_alias_segment(a: &str, b: &str) -> bool {
    a == b
        || if a.is_ascii() && b.is_ascii() {
            a.eq_ignore_ascii_case(b)
        } else {
            (!a.is_ascii() && !b.is_ascii()) || a.to_lowercase() == b.to_lowercase()
        }
}

fn paths_conflict(a: &str, b: &str) -> bool {
    let (mut sa, mut sb, mut compared) = (a.split('/'), b.split('/'), false);
    while let (Some(xa), Some(xb)) = (sa.next(), sb.next()) {
        compared = true;
        if !may_alias_segment(xa, xb) {
            return false;
        }
    }
    compared
}

fn validate_repo_root(root: &Path) -> Result<(PathBuf, u64), &'static str> {
    let raw = root.to_str().ok_or(NEEDS_HOST)?;
    if raw.is_empty()
        || raw.chars().any(char::is_control)
        || !root.is_absolute()
        || root.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(NEEDS_HOST);
    }
    if cfg!(windows) {
        let s = raw.strip_prefix(r"\\?\").unwrap_or(raw);
        let b = s.as_bytes();
        if s.contains('"')
            || !(b.len() >= 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'\\' | b'/'))
        {
            return Err(NEEDS_HOST);
        }
    } else if !raw.starts_with('/') {
        return Err(NEEDS_HOST);
    }
    let raw_meta = fs::symlink_metadata(root).map_err(|_| NEEDS_HOST)?;
    if !raw_meta.is_dir() || is_symlink_or_reparse(&raw_meta) {
        return Err(NEEDS_HOST);
    }
    let canon = fs::canonicalize(root).map_err(|_| NEEDS_HOST)?;
    let (meta, git_meta) = (
        fs::symlink_metadata(&canon).map_err(|_| NEEDS_HOST)?,
        fs::symlink_metadata(canon.join(".git")).map_err(|_| NEEDS_HOST)?,
    );
    if !meta.is_dir()
        || is_symlink_or_reparse(&meta)
        || is_symlink_or_reparse(&git_meta)
        || (!git_meta.is_dir() && !git_meta.is_file())
    {
        return Err(NEEDS_HOST);
    }
    #[cfg(unix)]
    let dev = {
        use std::os::unix::fs::MetadataExt;
        meta.dev()
    };
    #[cfg(not(unix))]
    let dev = 0u64;
    Ok((canon, dev))
}

fn verify_disk_paths(
    canon_root: &Path,
    root_dev: u64,
    selected: &[(&str, &str)],
) -> Result<(), &'static str> {
    let _ = root_dev;
    let mut dir_cache: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for &(rel, status) in selected {
        let (expect_absent, segs, mut dir) = (
            status == "deleted",
            rel.split('/').collect::<Vec<_>>(),
            canon_root.to_path_buf(),
        );
        for (idx, &seg) in segs.iter().enumerate() {
            let names = match dir_cache.entry(dir.clone()) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(v) => {
                    let mut list = Vec::new();
                    for entry in fs::read_dir(&dir).map_err(|_| NEEDS_HOST)? {
                        list.push(
                            entry
                                .map_err(|_| NEEDS_HOST)?
                                .file_name()
                                .into_string()
                                .map_err(|_| NEEDS_HOST)?,
                        );
                    }
                    v.insert(list)
                }
            };
            let mut exact = false;
            for name in names.iter() {
                if name == seg {
                    exact = true;
                } else if may_alias_segment(seg, name) {
                    return Err(NEEDS_HOST);
                }
            }
            let (next, is_last) = (dir.join(seg), idx + 1 == segs.len());
            if expect_absent && !exact {
                if matches!(fs::symlink_metadata(&next), Err(e) if is_gone_error(&e)) {
                    break;
                }
                return Err(NEEDS_HOST);
            }
            if !exact || (expect_absent && is_last) {
                return Err(NEEDS_HOST);
            }
            let meta = fs::symlink_metadata(&next).map_err(|_| NEEDS_HOST)?;
            if is_symlink_or_reparse(&meta) {
                return Err(NEEDS_HOST);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.dev() != root_dev {
                    return Err(NEEDS_HOST);
                }
            }
            if is_last {
                if !meta.is_file() {
                    return Err(NEEDS_HOST);
                }
            } else if !meta.is_dir()
                || !matches!(fs::symlink_metadata(next.join(".git")), Err(e) if is_gone_error(&e))
            {
                return Err(NEEDS_HOST);
            }
            let canon = fs::canonicalize(&next).map_err(|_| NEEDS_HOST)?;
            let Ok(rel_c) = canon.strip_prefix(canon_root) else {
                return Err(NEEDS_HOST);
            };
            let mut comps = rel_c.components();
            if !segs[..=idx].iter().all(
                |&s| matches!(comps.next(), Some(Component::Normal(os)) if os.to_str() == Some(s)),
            ) || comps.next().is_some()
            {
                return Err(NEEDS_HOST);
            }
            dir = next;
        }
    }
    Ok(())
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        let ft = meta.file_type();
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || ft.is_symlink()
            || ft.is_symlink_dir()
            || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn is_gone_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) {
        return true;
    }
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return matches!(raw as u32, 2 | 3 | 15 | 267);
    }
    false
}

fn valid_path<S: Fn(&str) -> bool>(value: &str, safe: &S) -> bool {
    if value.is_empty()
        || utf16_len(value) > MAX_PATH_U16
        || value.contains('\\')
        || value.contains("<redacted>")
        || value.chars().any(|c| {
            c.is_control()
                || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
                || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        })
        || !safe(value)
    {
        return false;
    }
    value.split('/').all(|p| {
        let stem = p
            .split_once('.')
            .map_or(p, |(n, _)| n.trim_end_matches(' '))
            .to_ascii_lowercase();
        let dev = matches!(
            stem.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
        ) || stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|n| {
                let mut it = n.chars();
                matches!(
                    (it.next(), it.next()),
                    (Some('0'..='9' | '\u{00B9}' | '\u{00B2}' | '\u{00B3}'), None)
                )
            });
        let b = p.as_bytes();
        let git = p.eq_ignore_ascii_case(".git")
            || (b.len() > 4
                && b[..4].eq_ignore_ascii_case(b"git~")
                && b[4..].iter().all(u8::is_ascii_digit));
        !p.is_empty()
            && utf16_len(p) <= MAX_SEGMENT_U16
            && !p.ends_with('.')
            && !p.ends_with(' ')
            && !dev
            && !git
    })
}

fn is_change_status(s: &str) -> bool {
    matches!(
        s,
        "added"
            | "modified"
            | "deleted"
            | "renamed"
            | "copied"
            | "typechange"
            | "untracked"
            | "conflicted"
    )
}
fn is_oid(s: &str) -> bool {
    (40..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.bytes()
            .map(|b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    const OID: &str = "1111111111111111111111111111111111111111";
    static SEQ: AtomicU64 = AtomicU64::new(0);
    struct TempRepo(PathBuf);
    impl TempRepo {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "kettu-sel-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(dir.join(".git")).expect("fixture");
            Self(dir)
        }
        fn write(&self, rel: &str, data: &str) {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("mkdir");
            }
            fs::write(p, data).expect("write");
        }
    }
    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn safe(s: &str) -> bool {
        !s.contains("SECRET")
            && !s
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    }
    fn snap(files: Value) -> Value {
        json!({"kind":"repo","workspacePrefix":null,"branch":"main","oid":OID,"detached":false,"operation":null,"conflicts":0,"files":files})
    }
    fn porcelain(recs: &[&str]) -> String {
        format!(
            "# branch.oid {OID}\0# branch.head main\0{}\0",
            recs.join("\0")
        )
    }

    #[test]
    fn plans_simple_commit_and_discard() {
        let repo = TempRepo::new();
        repo.write("src/a.rs", "v2");
        repo.write("new.txt", "added");
        let s = snap(json!([
            {"path":"src/a.rs","oldPath":null,"status":"modified","insertions":1,"deletions":0},
            {"path":"gone.txt","oldPath":null,"status":"deleted","insertions":0,"deletions":2},
            {"path":"new.txt","oldPath":null,"status":"added","insertions":1,"deletions":0}
        ]));
        let raw = porcelain(&[
            &format!("1 .M N... 100644 100644 100644 {OID} {OID} src/a.rs"),
            &format!("1 D. N... 100644 000000 000000 {OID} {OID} gone.txt"),
            &format!("1 A. N... 000000 100644 100644 {OID} {OID} new.txt"),
            &format!("1 M. N... 100644 100644 100644 {OID} {OID} unrelated.rs"),
        ]);
        let req = json!({"action":"commit","project":"/p","version":1,"message":"  fix: ok  ","paths":["src/a.rs","gone.txt","new.txt"]});
        let plan = prepare_with(&repo.0, &req, &s, &s, |_, _| Ok(raw.clone()), safe)
            .ok()
            .expect("commit");
        assert_eq!(
            plan.args,
            vec![
                "commit", "--only", "-F", "-", "--", "src/a.rs", "gone.txt", "new.txt"
            ]
        );
        assert_eq!(plan.stdin, Some(b"fix: ok".to_vec()));

        let dreq = json!({"action":"discard","project":"/p","version":1,"confirmed":true,"entries":[{"path":"src/a.rs","status":"modified"},{"path":"gone.txt","status":"deleted"}]});
        let dplan = prepare_with(&repo.0, &dreq, &s, &s, |_, _| Ok(raw.clone()), safe)
            .ok()
            .expect("discard");
        assert_eq!(
            dplan.args,
            vec![
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                "src/a.rs",
                "gone.txt"
            ]
        );
        assert_eq!(dplan.stdin, None);

        let dpaths = json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":["src/a.rs"]});
        assert_eq!(
            prepare_with(&repo.0, &dpaths, &s, &s, |_, _| Ok(raw.clone()), safe)
                .ok()
                .expect("paths")
                .args,
            vec![
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                "src/a.rs"
            ]
        );
    }

    #[test]
    fn rejects_malformed_and_stale() {
        let repo = TempRepo::new();
        repo.write("a.txt", "x");
        let s = snap(
            json!([{"path":"a.txt","oldPath":null,"status":"modified","insertions":1,"deletions":0}]),
        );
        let stale = snap(
            json!([{"path":"a.txt","oldPath":null,"status":"modified","insertions":2,"deletions":0}]),
        );
        let noop = |_: &Path, _: &[&str]| Ok(porcelain(&[]));
        for bad in [
            json!({"action":"discard","project":"/p","version":1,"confirmed":false,"paths":["a.txt"]}),
            json!({"action":"discard","project":"/p","version":1,"paths":["a.txt"]}),
            json!({"action":"commit","project":"/p","version":1,"confirmed":false,"message":"ok","paths":["a.txt"]}),
            json!({"action":"commit","project":"/p","version":1,"message":"SECRET","paths":["a.txt"]}),
            json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":["../a.txt"]}),
            json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":["CON.txt"]}),
            json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":[".git/config"]}),
            json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":["missing.txt"]}),
        ] {
            assert_eq!(
                prepare_with(&repo.0, &bad, &s, &s, noop, safe).err(),
                Some(INVALID_REQUEST)
            );
        }
        let ok =
            json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":["a.txt"]});
        assert_eq!(
            prepare_with(&repo.0, &ok, &s, &stale, noop, safe).err(),
            Some(OPERATION_RESTRICTED)
        );
        let conflict = porcelain(&[&format!(
            "u UU N... 100644 100644 100644 100644 {OID} {OID} {OID} a.txt"
        )]);
        assert_eq!(
            prepare_with(&repo.0, &ok, &s, &s, |_, _| Ok(conflict.clone()), safe).err(),
            Some(OPERATION_RESTRICTED)
        );
    }

    #[test]
    fn delegates_complex_and_unsafe_cases() {
        let repo = TempRepo::new();
        repo.write("a.txt", "x");
        repo.write("gone.txt", "recreated");
        repo.write("dir", "now-a-file");
        let s = snap(json!([
            {"path":"a.txt","oldPath":null,"status":"added","insertions":1,"deletions":0},
            {"path":"gone.txt","oldPath":null,"status":"deleted","insertions":0,"deletions":1},
            {"path":"dir/sub.txt","oldPath":null,"status":"deleted","insertions":0,"deletions":1},
            {"path":"ren.txt","oldPath":"old.txt","status":"renamed","insertions":0,"deletions":0}
        ]));
        let ita = porcelain(&[&format!("1 .A N... 000000 100644 100644 {OID} {OID} a.txt")]);
        let req_a =
            json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":["a.txt"]});
        let d_gone = json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":["gone.txt"]});
        for (req, raw) in [
            (req_a.clone(), ita.clone()),
            (
                json!({"action":"commit","project":"/p","version":1,"handle":"h1","message":"ok","paths":["a.txt"]}),
                ita.clone(),
            ),
            (
                json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":["ren.txt"]}),
                ita.clone(),
            ),
            (
                json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":["a.txt"]}),
                ita,
            ),
            (
                d_gone.clone(),
                porcelain(&[&format!(
                    "1 D. N... 100644 000000 000000 {OID} {OID} gone.txt"
                )]),
            ),
            (
                d_gone,
                porcelain(&[
                    &format!("1 D. N... 100644 000000 000000 {OID} {OID} gone.txt"),
                    "? gone.txt",
                ]),
            ),
            (
                json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":["dir/sub.txt"]}),
                porcelain(&[&format!(
                    "1 D. N... 100644 000000 000000 {OID} {OID} dir/sub.txt"
                )]),
            ),
            (
                req_a,
                porcelain(&[
                    &format!("1 A. N... 000000 100644 100644 {OID} {OID} a.txt"),
                    &format!("1 D. N... 100644 000000 000000 {OID} {OID} A.txt"),
                ]),
            ),
        ] {
            assert_eq!(
                prepare_with(&repo.0, &req, &s, &s, |_, _| Ok(raw.clone()), safe).err(),
                Some(NEEDS_HOST)
            );
        }
    }
}
