//! Resolve visible selections against the current porcelain status before
//! preparing every step.

mod fs_guard;
mod isolated;
mod porcelain;

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::status::ReviewReads;
use fs_guard::{
    DeletedDiskKind, DirCache, SelectedNonDeleted, TargetOccupancy, has_index_df_conflict,
    inspect_deleted_disk_kind, inspect_target_occupancy, is_same_directory_entry, paths_conflict,
    validate_repo_root, verify_absent_for_commit, verify_regular_file,
};
use porcelain::{PorcelainState, is_regular_mode, parse_porcelain};

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const REQUEST_FAILED: &str = "request_failed";
const DISCARD_UNVERIFIED: &str = "discard_unverified";
const MAX_PATHS: usize = 1_000;
const MAX_MESSAGE_U16: usize = 65_536;
const MAX_PATH_U16: usize = 4_096;
const MAX_SEGMENT_U16: usize = 255;

const PORCELAIN_ARGS: &[&str] = &[
    "status",
    "--porcelain=v2",
    "--branch",
    "-z",
    "--untracked-files=all",
];

pub(super) fn prepare(
    root: &Path,
    request: &Value,
    snapshot: &Value,
    fresh: &Value,
    versions: &DiscardVersions,
) -> Result<ExecutionPlan, &'static str> {
    plan_with(
        root,
        request,
        snapshot,
        fresh,
        versions,
        super::run,
        super::safe_text,
        super::fields,
        super::is_oid,
    )
}

#[derive(Debug)]
pub(super) enum ExecutionPlan {
    Single(super::WritePlan),
    CommitWithUntracked {
        add: super::WritePlan,
        commit: super::WritePlan,
        rollback: super::WritePlan,
    },
    DiscardMulti(Vec<super::WritePlan>),
    Isolated {
        seed: Vec<super::WritePlan>,
        commit: super::WritePlan,
        sync: Vec<super::WritePlan>,
    },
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

// Keep the worktree bytes and staged object identity bound to this view.
// A missing fingerprint allows inspection, but never authorizes a discard.
#[derive(Default)]
pub(super) struct DiscardVersions(HashMap<(String, String), [u8; 32]>);

impl DiscardVersions {
    pub(super) fn capture(
        canon_root: &Path,
        snapshot: &Value,
        raw: &str,
    ) -> Result<Self, &'static str> {
        let mut versions = Self::default();
        // The write parser requires an exact HEAD, which a redacted branch
        // name cannot provide. Keep the read-only view available in that case.
        if super::writable(snapshot, false)
            && let Ok(porcelain) = parse_porcelain(raw, snapshot)
        {
            let mut reads = ReviewReads::new();
            for file in parse_wire_files(snapshot)? {
                if let Some(version) = discard_version(canon_root, file, &porcelain, &mut reads) {
                    versions
                        .0
                        .insert((file.path.into(), file.status.into()), version);
                }
            }
        }
        Ok(versions)
    }
}

fn discard_version(
    canon_root: &Path,
    file: WireFile<'_>,
    porcelain: &PorcelainState<'_>,
    reads: &mut ReviewReads,
) -> Option<[u8; 32]> {
    if porcelain.is_submodule_or_nested(file.path) {
        return None;
    }
    let mut digest = Sha256::new();
    let has_worktree = match file.status {
        "untracked" => true,
        "renamed" => {
            let entry = porcelain.renames.get(file.path)?.as_ref()?;
            digest.update(entry.xy);
            digest.update(entry.mi);
            digest.update(entry.mw);
            digest.update(entry.index_oid);
            true
        }
        "added" | "deleted" | "modified" => {
            let entry = porcelain.ordinary.get(file.path)?.as_ref()?;
            digest.update(entry.xy);
            digest.update(entry.mi);
            digest.update(entry.mw);
            digest.update(entry.index_oid);
            // A replacement at a staged deletion is a separate untracked row.
            entry.mw != "000000"
        }
        _ => return None,
    };
    if has_worktree {
        reads.hash(canon_root, file.path, &mut digest)?;
    }
    Some(digest.finalize().into())
}

struct ResolvedSelection<'a> {
    commit_msg: Option<&'a str>,
    path_only: bool,
    files: Vec<WireFile<'a>>,
}

pub(super) struct Prepared<W = super::command::PreparedWrite> {
    steps: Vec<W>,
    rollback: Option<W>,
    isolated: Option<(tempfile::TempDir, usize)>,
}

impl ExecutionPlan {
    pub(super) fn amend(mut self) -> Result<Self, &'static str> {
        let commit = match &mut self {
            Self::Single(commit)
            | Self::CommitWithUntracked { commit, .. }
            | Self::Isolated { commit, .. } => commit,
            Self::DiscardMulti(_) => return Err(INVALID_REQUEST),
        };
        if commit.args.first().map(String::as_str) != Some("commit") {
            return Err(INVALID_REQUEST);
        }
        commit.args.insert(1, "--amend".to_owned());
        Ok(self)
    }

    pub(super) fn preflight(self, root: &Path) -> Result<Prepared, &'static str> {
        self.prepare_with(|plan, index| super::command::prepare_index_write(root, plan, index))
    }

    fn prepare_with<W>(
        self,
        mut prepare: impl FnMut(super::WritePlan, Option<&Path>) -> Result<W, &'static str>,
    ) -> Result<Prepared<W>, &'static str> {
        let mut isolated = None;
        let (steps, rollback) = match self {
            Self::Single(step) => (vec![prepare(step, None)?], None),
            Self::CommitWithUntracked {
                add,
                commit,
                rollback,
            } => (
                vec![prepare(add, None)?, prepare(commit, None)?],
                Some(prepare(rollback, None)?),
            ),
            Self::DiscardMulti(plans) => (
                plans
                    .into_iter()
                    .map(|step| prepare(step, None))
                    .collect::<Result<_, _>>()?,
                None,
            ),
            Self::Isolated { seed, commit, sync } => {
                let folder = tempfile::Builder::new()
                    .prefix("kettu-index-")
                    .tempdir()
                    .map_err(|_| "request_failed")?;
                let index = folder.path().join("index");
                let mut steps = Vec::with_capacity(seed.len() + 1 + sync.len());
                for step in seed.into_iter().chain([commit]) {
                    steps.push(prepare(step, Some(&index))?);
                }
                isolated = Some((folder, steps.len()));
                for step in sync {
                    steps.push(prepare(step, None)?);
                }
                (steps, None)
            }
        };
        Ok(Prepared {
            steps,
            rollback,
            isolated,
        })
    }
}

impl<W> Prepared<W> {
    fn execute_with(self, mut run: impl FnMut(W) -> Result<(), String>) -> Result<(), String> {
        for (i, step) in self.steps.into_iter().enumerate() {
            if let Err(mut error) = run(step) {
                if self.isolated.as_ref().is_some_and(|(_, sync)| i >= *sync) {
                    error.insert_str(
                        0,
                        "The commit succeeded, but updating the selected index entries failed.\n",
                    );
                }
                // Only undo our successful add. Another writer may own the
                // index if even that first command could not acquire its lock.
                if i > 0
                    && let Some(rollback) = self.rollback
                    && let Err(cleanup) = run(rollback)
                {
                    error.push_str("\nFailed to restore untracked entries in the index.\n");
                    error.push_str(&cleanup);
                }
                return Err(error);
            }
        }
        Ok(())
    }
}

impl Prepared {
    pub(super) fn execute_logged(self) -> Result<(), String> {
        self.execute_with(super::command::PreparedWrite::execute_logged)
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_with<R, S, F, O>(
    root: &Path,
    request: &Value,
    snapshot: &Value,
    fresh: &Value,
    versions: &DiscardVersions,
    run_git: R,
    safe_text: S,
    check_fields: F,
    check_oid: O,
) -> Result<ExecutionPlan, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
    F: Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>,
    O: Fn(&str) -> bool,
{
    let action = parse_request(request, &safe_text, &check_fields)?;
    let resolved = resolve_and_verify(&action, snapshot, fresh, &safe_text, &check_oid)?;
    let (canon_root, root_dev) = validate_repo_root(root)?;
    let raw = run_git(root, PORCELAIN_ARGS)?;
    let porcelain = parse_porcelain(&raw, fresh)?;

    verify_live_entries(&resolved, &porcelain)?;

    let mut dir_cache = DirCache::new();
    match resolved.commit_msg {
        Some(msg) => plan_commit(
            &canon_root,
            root_dev,
            msg,
            &resolved.files,
            &porcelain,
            &mut dir_cache,
        ),
        None => {
            let plan = plan_discard(
                &canon_root,
                root_dev,
                &resolved.files,
                &porcelain,
                &mut dir_cache,
            )?;
            let mut reads = ReviewReads::new();
            for &file in &resolved.files {
                let key = (file.path.to_owned(), file.status.to_owned());
                let reviewed = versions.0.get(&key).ok_or(DISCARD_UNVERIFIED)?;
                let current = discard_version(&canon_root, file, &porcelain, &mut reads)
                    .ok_or(DISCARD_UNVERIFIED)?;
                if &current != reviewed {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            Ok(plan)
        }
    }
}

fn parse_request<'a, S, F>(
    request: &'a Value,
    safe: &S,
    check_fields: &F,
) -> Result<Action<'a>, &'static str>
where
    S: Fn(&str) -> bool,
    F: Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>,
{
    let obj = request.as_object().ok_or(INVALID_REQUEST)?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !matches!(action, "commit" | "discard") || obj.contains_key("handle") {
        return Err(INVALID_REQUEST);
    }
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
        check_fields(request, &["message", "paths"], &["confirmed"])?;
        if obj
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

    check_fields(request, &["confirmed"], &["paths", "entries"])?;
    if obj.get("confirmed") != Some(&Value::Bool(true)) {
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

fn resolve_and_verify<'a, S, O>(
    action: &Action<'a>,
    snapshot: &'a Value,
    fresh: &'a Value,
    safe: &S,
    check_oid: &O,
) -> Result<ResolvedSelection<'a>, &'static str>
where
    S: Fn(&str) -> bool,
    O: Fn(&str) -> bool,
{
    if snapshot.get("kind").and_then(Value::as_str) != Some("repo") {
        return Err(OPERATION_RESTRICTED);
    }
    let snap_files = parse_wire_files(snapshot)?;
    let (mut snap_sel, mut ambiguous) = (Vec::new(), false);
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
                ambiguous |= m.len() > 1;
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
                ambiguous |= m.len() > 1;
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
        || ["oid", "branch", "detached", "workspacePrefix"]
            .iter()
            .any(|&k| snapshot.get(k) != fresh.get(k))
    {
        return Err(OPERATION_RESTRICTED);
    }

    let fresh_files = parse_wire_files(fresh)?;
    let (commit_msg, path_only) = match action {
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
            (Some(*msg), true)
        }
        Action::DiscardEntries(_) => {
            for &prev in &snap_sel {
                let matches: Vec<_> = fresh_files
                    .iter()
                    .copied()
                    .filter(|f| f.path == prev.path && f.status == prev.status)
                    .collect();
                if matches.len() != 1 || matches[0] != prev {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            (None, false)
        }
        Action::DiscardPaths(_) => {
            for &prev in &snap_sel {
                let matches: Vec<_> = fresh_files
                    .iter()
                    .copied()
                    .filter(|f| f.path == prev.path && f.status == prev.status)
                    .collect();
                if matches.len() != 1 || matches[0] != prev {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            (None, true)
        }
    };

    if ambiguous
        || !matches!(fresh.get("oid"), Some(Value::String(o)) if check_oid(o))
            && !(fresh["oid"].is_null()
                && snap_sel
                    .iter()
                    .all(|f| matches!(f.status, "untracked" | "added")))
    {
        return Err(OPERATION_RESTRICTED);
    }

    let mut seen_key: HashSet<(&str, &str)> = HashSet::with_capacity(snap_sel.len());
    let mut files = Vec::with_capacity(snap_sel.len());
    for f in snap_sel {
        let supported = matches!(
            f.status,
            "modified" | "deleted" | "added" | "untracked" | "renamed"
        );
        if !supported || !seen_key.insert((f.status, f.path)) {
            return Err(OPERATION_RESTRICTED);
        }
        if f.status == "renamed" {
            if !f.old_path.is_some_and(|old| valid_path(old, safe)) {
                return Err(OPERATION_RESTRICTED);
            }
        } else if f.old_path.is_some() {
            return Err(OPERATION_RESTRICTED);
        }
        files.push(f);
    }

    Ok(ResolvedSelection {
        commit_msg,
        path_only,
        files,
    })
}

fn parse_wire_files(status: &Value) -> Result<Vec<WireFile<'_>>, &'static str> {
    let opt_u64 = |v: Option<&Value>| match v {
        None | Some(Value::Null) => Ok(None),
        Some(n) => n.as_u64().map(Some).ok_or(REQUEST_FAILED),
    };
    status
        .get("files")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?
        .iter()
        .map(|item| {
            let o = item.as_object().ok_or(REQUEST_FAILED)?;
            let old_path = match o.get("oldPath") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.as_str()),
                Some(_) => return Err(REQUEST_FAILED),
            };
            Ok(WireFile {
                path: o
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or(REQUEST_FAILED)?,
                old_path,
                status: o
                    .get("status")
                    .and_then(Value::as_str)
                    .ok_or(REQUEST_FAILED)?,
                insertions: opt_u64(o.get("insertions"))?,
                deletions: opt_u64(o.get("deletions"))?,
            })
        })
        .collect()
}

fn verify_live_entries(
    resolved: &ResolvedSelection<'_>,
    porcelain: &PorcelainState<'_>,
) -> Result<(), &'static str> {
    let is_commit = resolved.commit_msg.is_some();

    for &file in &resolved.files {
        if porcelain.is_submodule_or_nested(file.path)
            || file
                .old_path
                .is_some_and(|old| porcelain.is_submodule_or_nested(old))
        {
            return Err(OPERATION_RESTRICTED);
        }
        if resolved.path_only
            && porcelain
                .entry_count_by_path
                .get(file.path)
                .copied()
                .unwrap_or(0)
                > 1
        {
            return Err(OPERATION_RESTRICTED);
        }

        match file.status {
            "untracked" => {
                if !porcelain.untracked_files.contains(file.path) {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            "renamed" => {
                let Some(slot) = porcelain.renames.get(file.path) else {
                    return Err(OPERATION_RESTRICTED);
                };
                let entry = slot.as_ref().ok_or(OPERATION_RESTRICTED)?;
                if file.old_path != Some(entry.orig_path) {
                    return Err(OPERATION_RESTRICTED);
                }
                let ok = entry.sub == "N..."
                    && matches!(entry.xy, "R." | "RM")
                    && entry.score.starts_with('R')
                    && is_regular_mode(entry.mh)
                    && is_regular_mode(entry.mi)
                    && is_regular_mode(entry.mw);
                if !ok {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            "modified" | "deleted" | "added" => {
                let Some(slot) = porcelain.ordinary.get(file.path) else {
                    return Err(OPERATION_RESTRICTED);
                };
                let entry = slot.as_ref().ok_or(OPERATION_RESTRICTED)?;
                let ok = entry.sub == "N..."
                    && match file.status {
                        "modified" => {
                            matches!(entry.xy, "M." | ".M" | "MM")
                                && is_regular_mode(entry.mh)
                                && is_regular_mode(entry.mi)
                                && is_regular_mode(entry.mw)
                        }
                        "deleted" => {
                            matches!(entry.xy, "D." | ".D" | "MD")
                                && is_regular_mode(entry.mh)
                                && entry.mw == "000000"
                                && if entry.xy == "D." {
                                    entry.mi == "000000"
                                } else {
                                    is_regular_mode(entry.mi)
                                }
                        }
                        "added" if is_commit => {
                            matches!(entry.xy, "A." | "AM")
                                && entry.mh == "000000"
                                && is_regular_mode(entry.mi)
                                && is_regular_mode(entry.mw)
                        }
                        "added" => {
                            entry.mh == "000000"
                                && ((matches!(entry.xy, "A." | "AM")
                                    && is_regular_mode(entry.mi)
                                    && is_regular_mode(entry.mw))
                                    || (entry.xy == "AD"
                                        && is_regular_mode(entry.mi)
                                        && entry.mw == "000000"))
                        }
                        _ => false,
                    };
                if !ok {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            _ => return Err(OPERATION_RESTRICTED),
        }
    }

    Ok(())
}

fn plan_commit(
    canon_root: &Path,
    root_dev: u64,
    msg: &str,
    files: &[WireFile<'_>],
    porcelain: &PorcelainState<'_>,
    dir_cache: &mut DirCache,
) -> Result<ExecutionPlan, &'static str> {
    let selected_non_deleted = SelectedNonDeleted::from_paths(
        files
            .iter()
            .filter(|f| f.status != "deleted")
            .map(|f| f.path),
    );

    let mut isolate = false;
    let mut untracked = Vec::new();
    let mut commit_paths = Vec::with_capacity(files.len());
    let mut commit_seen: HashSet<&str> = HashSet::with_capacity(files.len());

    for &file in files {
        match file.status {
            "modified" | "added" => {
                verify_regular_file(canon_root, root_dev, file.path, dir_cache)?;
                if commit_seen.insert(file.path) {
                    commit_paths.push(file.path);
                }
            }
            "untracked" => {
                verify_regular_file(canon_root, root_dev, file.path, dir_cache)?;
                untracked.push(file.path);
                if commit_seen.insert(file.path) {
                    commit_paths.push(file.path);
                }
            }
            "deleted" => match inspect_deleted_disk_kind(canon_root, file.path)? {
                DeletedDiskKind::Missing => {
                    verify_absent_for_commit(canon_root, root_dev, file.path, dir_cache)?;
                    if commit_seen.insert(file.path) {
                        commit_paths.push(file.path);
                    }
                }
                kind => {
                    if kind == DeletedDiskKind::NonDirectory
                        && !selected_non_deleted.is_covered(canon_root, file.path, dir_cache)?
                    {
                        return Err(OPERATION_RESTRICTED);
                    }
                    isolate = true;
                    if commit_seen.insert(file.path) {
                        commit_paths.push(file.path);
                    }
                }
            },
            "renamed" => {
                let old_path = file.old_path.ok_or(OPERATION_RESTRICTED)?;
                verify_regular_file(canon_root, root_dev, file.path, dir_cache)?;
                match inspect_target_occupancy(
                    canon_root,
                    root_dev,
                    old_path,
                    &selected_non_deleted,
                    dir_cache,
                )? {
                    TargetOccupancy::Safe => {}
                    TargetOccupancy::Occupied | TargetOccupancy::Restricted => {
                        return Err(OPERATION_RESTRICTED);
                    }
                    TargetOccupancy::CoveredDirectory => isolate = true,
                }
                if commit_seen.insert(file.path) {
                    commit_paths.push(file.path);
                }
                if commit_seen.insert(old_path) {
                    commit_paths.push(old_path);
                }
            }
            _ => return Err(OPERATION_RESTRICTED),
        }
    }

    // Detect case-only renames or alias spellings on disk (requires isolated index).
    for &path in &commit_paths {
        if !selected_non_deleted.exact.contains(path)
            && selected_non_deleted.is_covered(canon_root, path, dir_cache)?
        {
            isolate = true;
        }
    }

    // Pairwise path conflict within selected commit paths (e.g. D/F replacement or case-only).
    for i in 0..commit_paths.len() {
        for j in (i + 1)..commit_paths.len() {
            let (a, b) = (commit_paths[i], commit_paths[j]);
            if paths_conflict(a, b) {
                if selected_non_deleted.exact.contains(a) && selected_non_deleted.exact.contains(b)
                {
                    return Err(OPERATION_RESTRICTED);
                }
                isolate = true;
            }
        }
    }

    // Conflicts with any unselected active porcelain entry.
    for &other in &porcelain.active_paths {
        if commit_seen.contains(other) {
            continue;
        }
        if commit_paths.iter().any(|&cp| {
            paths_conflict(cp, other)
                && !(isolate
                    && !selected_non_deleted.exact.contains(cp)
                    && other
                        .strip_prefix(cp)
                        .is_some_and(|tail| tail.starts_with('/')))
        }) {
            return Err(OPERATION_RESTRICTED);
        }
    }
    // Exact `orig_path` of an unselected rename is allowed when committing an
    // untracked file at that exact path, while case/prefix aliases are refused.
    for &orig in &porcelain.rename_orig_paths {
        if commit_seen.contains(orig) {
            continue;
        }
        if commit_paths.iter().any(|&cp| paths_conflict(cp, orig)) {
            return Err(OPERATION_RESTRICTED);
        }
    }

    if isolate {
        return isolated::plan(msg, &commit_paths, &selected_non_deleted, porcelain);
    }

    let mut commit_args = Vec::with_capacity(5 + commit_paths.len());
    commit_args.extend(["commit", "--only", "-F", "-", "--"].map(str::to_owned));
    commit_args.extend(commit_paths.into_iter().map(str::to_owned));
    let commit_plan = super::WritePlan {
        args: commit_args,
        stdin: Some(msg.as_bytes().to_vec()),
    };

    if untracked.is_empty() {
        return Ok(ExecutionPlan::Single(commit_plan));
    }

    let mut add_args = Vec::with_capacity(2 + untracked.len());
    add_args.extend(["add", "--"].map(str::to_owned));
    add_args.extend(untracked.iter().map(|&p| p.to_owned()));

    let mut rollback_args = Vec::with_capacity(6 + untracked.len());
    rollback_args.extend(
        [
            "rm",
            "--cached",
            "--force",
            "--quiet",
            "--ignore-unmatch",
            "--",
        ]
        .map(str::to_owned),
    );
    rollback_args.extend(untracked.iter().map(|&p| p.to_owned()));

    Ok(ExecutionPlan::CommitWithUntracked {
        add: super::WritePlan {
            args: add_args,
            stdin: None,
        },
        commit: commit_plan,
        rollback: super::WritePlan {
            args: rollback_args,
            stdin: None,
        },
    })
}

fn plan_discard(
    canon_root: &Path,
    root_dev: u64,
    files: &[WireFile<'_>],
    porcelain: &PorcelainState<'_>,
    dir_cache: &mut DirCache,
) -> Result<ExecutionPlan, &'static str> {
    let selected_non_deleted = SelectedNonDeleted::from_paths(
        files
            .iter()
            .filter(|f| f.status != "deleted")
            .map(|f| f.path),
    );

    let mut remove: Vec<&str> = Vec::new();
    let mut restore: Vec<&str> = Vec::new();
    let mut restore_staged_only: Vec<&str> = Vec::new();
    let mut clean: Vec<&str> = Vec::new();

    for &file in files {
        match file.status {
            "untracked" => {
                verify_regular_file(canon_root, root_dev, file.path, dir_cache)?;
                clean.push(file.path);
            }
            "added" => {
                let entry = porcelain
                    .ordinary
                    .get(file.path)
                    .and_then(|s| s.as_ref())
                    .ok_or(OPERATION_RESTRICTED)?;
                if entry.xy == "AD" {
                    if inspect_deleted_disk_kind(canon_root, file.path)? != DeletedDiskKind::Missing
                    {
                        return Err(OPERATION_RESTRICTED);
                    }
                } else {
                    verify_regular_file(canon_root, root_dev, file.path, dir_cache)?;
                }
                remove.push(file.path);
            }
            "modified" => {
                verify_regular_file(canon_root, root_dev, file.path, dir_cache)?;
                restore.push(file.path);
            }
            "renamed" => {
                let old_path = file.old_path.ok_or(OPERATION_RESTRICTED)?;
                verify_regular_file(canon_root, root_dev, file.path, dir_cache)?;
                remove.push(file.path);
                restore.push(old_path);
            }
            "deleted" => {
                if selected_non_deleted.is_covered(canon_root, file.path, dir_cache)? {
                    restore.push(file.path);
                    continue;
                }
                match inspect_deleted_disk_kind(canon_root, file.path)? {
                    DeletedDiskKind::NonDirectory => {
                        let mut paired = false;
                        if porcelain.is_staged_deleted(file.path) {
                            for candidate in porcelain.untracked_candidates_for(file.path) {
                                if candidate == file.path
                                    || is_same_directory_entry(
                                        canon_root, file.path, candidate, dir_cache,
                                    )?
                                {
                                    paired = true;
                                    break;
                                }
                            }
                        }
                        if paired {
                            restore_staged_only.push(file.path);
                        } else {
                            restore.push(file.path);
                        }
                    }
                    DeletedDiskKind::Missing
                    | DeletedDiskKind::Directory
                    | DeletedDiskKind::AncestorBlocked => {
                        restore.push(file.path);
                    }
                }
            }
            _ => return Err(OPERATION_RESTRICTED),
        }
    }

    let unique_remove = dedupe_paths(&remove);
    let unique_restore = dedupe_paths(&restore);
    let restore_set: HashSet<&str> = unique_restore.iter().copied().collect();
    let unique_restore_staged_only: Vec<&str> = dedupe_paths(&restore_staged_only)
        .into_iter()
        .filter(|p| !restore_set.contains(p))
        .collect();

    let mut unique_clean = Vec::new();
    for path in dedupe_paths(&clean) {
        if restore_set.contains(path) {
            continue;
        }
        let mut aliased_with_restore = false;
        for &restored in &unique_restore {
            if is_same_directory_entry(canon_root, path, restored, dir_cache)? {
                aliased_with_restore = true;
                break;
            }
        }
        if !aliased_with_restore {
            unique_clean.push(path);
        }
    }

    // Verify full restore targets are safe on disk and in the index.
    for &target in &unique_restore {
        match inspect_target_occupancy(
            canon_root,
            root_dev,
            target,
            &selected_non_deleted,
            dir_cache,
        )? {
            TargetOccupancy::Safe | TargetOccupancy::CoveredDirectory => {}
            TargetOccupancy::Occupied | TargetOccupancy::Restricted => {
                return Err(OPERATION_RESTRICTED);
            }
        }
        if has_index_df_conflict(
            canon_root,
            target,
            porcelain,
            &selected_non_deleted,
            dir_cache,
        )? {
            return Err(OPERATION_RESTRICTED);
        }
    }

    // Staged-only restores preserve the paired worktree file, but still refuse
    // index-only D/F conflicts and dual-case staged aliases.
    for &target in &unique_restore_staged_only {
        if has_index_df_conflict(
            canon_root,
            target,
            porcelain,
            &selected_non_deleted,
            dir_cache,
        )? {
            return Err(OPERATION_RESTRICTED);
        }
    }

    // Guard `rm` and `clean` targets against unselected live non-deleted aliases.
    for &target in unique_remove.iter().chain(&unique_clean) {
        for &other in &porcelain.active_paths {
            if other == target || selected_non_deleted.exact.contains(other) {
                continue;
            }
            if is_deleted_only_ordinary(porcelain, other) {
                continue;
            }
            if paths_conflict(target, other) {
                return Err(OPERATION_RESTRICTED);
            }
        }
    }

    let mut phases: Vec<super::WritePlan> = Vec::with_capacity(4);
    if !unique_remove.is_empty() {
        let mut args = Vec::with_capacity(4 + unique_remove.len());
        args.extend(["rm", "-f", "--quiet", "--"].map(str::to_owned));
        args.extend(unique_remove.into_iter().map(str::to_owned));
        phases.push(super::WritePlan { args, stdin: None });
    }
    if !unique_restore.is_empty() {
        let mut args = Vec::with_capacity(5 + unique_restore.len());
        args.extend(
            ["restore", "--source=HEAD", "--staged", "--worktree", "--"].map(str::to_owned),
        );
        args.extend(unique_restore.into_iter().map(str::to_owned));
        phases.push(super::WritePlan { args, stdin: None });
    }
    if !unique_restore_staged_only.is_empty() {
        let mut args = Vec::with_capacity(4 + unique_restore_staged_only.len());
        args.extend(["restore", "--source=HEAD", "--staged", "--"].map(str::to_owned));
        args.extend(unique_restore_staged_only.into_iter().map(str::to_owned));
        phases.push(super::WritePlan { args, stdin: None });
    }
    if !unique_clean.is_empty() {
        let mut args = Vec::with_capacity(3 + unique_clean.len());
        args.extend(["clean", "-f", "--"].map(str::to_owned));
        args.extend(unique_clean.into_iter().map(str::to_owned));
        phases.push(super::WritePlan { args, stdin: None });
    }

    match phases.len() {
        0 => Err(INVALID_REQUEST),
        1 => Ok(ExecutionPlan::Single(phases.pop().unwrap())),
        _ => Ok(ExecutionPlan::DiscardMulti(phases)),
    }
}

fn is_deleted_only_ordinary(porcelain: &PorcelainState<'_>, path: &str) -> bool {
    !porcelain.untracked_files.contains(path)
        && !porcelain.renames.contains_key(path)
        && matches!(
            porcelain.ordinary.get(path),
            Some(Some(entry)) if matches!(entry.xy, "D." | ".D" | "MD") && entry.mw == "000000"
        )
}

fn dedupe_paths<'a>(paths: &[&'a str]) -> Vec<&'a str> {
    let mut seen = HashSet::with_capacity(paths.len());
    let mut out = Vec::with_capacity(paths.len());
    for &p in paths {
        if seen.insert(p) {
            out.push(p);
        }
    }
    out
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
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    const OID: &str = "1111111111111111111111111111111111111111";
    const ZERO: &str = "0000000000000000000000000000000000000000";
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

        fn new_real_git() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "kettu-sel-git-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("mkdir");
            let repo = Self(dir);
            repo.git(&["init", "-q", "-b", "main"]);
            repo.git(&["config", "user.email", "test@example.com"]);
            repo.git(&["config", "user.name", "Test User"]);
            repo.git(&["config", "commit.gpgsign", "false"]);
            repo
        }

        fn write(&self, rel: &str, data: &str) {
            let p = self.0.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("mkdir");
            }
            fs::write(p, data).expect("write");
        }

        fn mkdir(&self, rel: &str) {
            fs::create_dir_all(self.0.join(rel)).expect("mkdir");
        }

        fn remove(&self, rel: &str) {
            let p = self.0.join(rel);
            if p.is_dir() {
                fs::remove_dir_all(p).expect("rm dir");
            } else {
                fs::remove_file(p).expect("rm file");
            }
        }

        fn git(&self, args: &[&str]) -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(&self.0)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(args)
                .output()
                .expect("spawn git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).expect("utf8")
        }

        fn run_plan(&self, plan: &super::super::WritePlan) {
            use std::io::Write;
            use std::process::Stdio;
            let mut cmd = Command::new("git");
            cmd.arg("-C")
                .arg(&self.0)
                .arg("--literal-pathspecs")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(&plan.args);
            if plan.stdin.is_some() {
                cmd.stdin(Stdio::piped());
            }
            let mut child = cmd.spawn().expect("spawn plan");
            if let Some(input) = &plan.stdin {
                child
                    .stdin
                    .take()
                    .expect("stdin")
                    .write_all(input)
                    .expect("write stdin");
            }
            let status = child.wait().expect("wait");
            assert!(status.success(), "plan {:?} failed", plan.args);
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

    fn test_fields(data: &Value, required: &[&str], optional: &[&str]) -> Result<(), &'static str> {
        let obj = data.as_object().ok_or(INVALID_REQUEST)?;
        let base = ["action", "project", "version"];
        if base.iter().chain(required).any(|k| !obj.contains_key(*k))
            || obj.keys().any(|k| {
                let k = k.as_str();
                !base.contains(&k) && !required.contains(&k) && !optional.contains(&k)
            })
        {
            return Err(INVALID_REQUEST);
        }
        Ok(())
    }

    fn test_oid(s: &str) -> bool {
        (40..=64).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }

    fn snap(files: Value) -> Value {
        json!({
            "kind": "repo",
            "workspacePrefix": null,
            "branch": "main",
            "oid": OID,
            "detached": false,
            "operation": null,
            "conflicts": 0,
            "files": files
        })
    }

    fn snap_with_oid(oid: &str, files: Value) -> Value {
        json!({
            "kind": "repo",
            "workspacePrefix": null,
            "branch": "main",
            "oid": oid,
            "detached": false,
            "operation": null,
            "conflicts": 0,
            "files": files
        })
    }

    fn porcelain(recs: &[&str]) -> String {
        format!(
            "# branch.oid {OID}\0# branch.head main\0{}\0",
            recs.join("\0")
        )
    }

    fn run_plan_mock(
        root: &Path,
        req: &Value,
        s: &Value,
        f: &Value,
        raw: &str,
    ) -> Result<ExecutionPlan, &'static str> {
        plan_with(
            root,
            req,
            s,
            f,
            &DiscardVersions::capture(&root.canonicalize().unwrap(), s, raw)?,
            |_, _| Ok(raw.to_owned()),
            safe,
            test_fields,
            test_oid,
        )
    }

    fn run_prepare_mock(
        root: &Path,
        req: &Value,
        s: &Value,
        f: &Value,
        raw: &str,
    ) -> Result<super::super::WritePlan, &'static str> {
        match run_plan_mock(root, req, s, f, raw)? {
            ExecutionPlan::Single(plan) => Ok(plan),
            _ => Err("multi_phase"),
        }
    }

    #[test]
    fn plans_simple_commit_rename_and_discard() {
        let repo = TempRepo::new();
        repo.write("src/a.rs", "v2");
        repo.write("new.txt", "added");
        repo.write("ren.txt", "renamed");
        let s = snap(json!([
            {"path":"src/a.rs","oldPath":null,"status":"modified","insertions":1,"deletions":0},
            {"path":"gone.txt","oldPath":null,"status":"deleted","insertions":0,"deletions":2},
            {"path":"new.txt","oldPath":null,"status":"added","insertions":1,"deletions":0},
            {"path":"ren.txt","oldPath":"old.txt","status":"renamed","insertions":0,"deletions":0}
        ]));
        let raw = porcelain(&[
            &format!("1 .M N... 100644 100644 100644 {OID} {OID} src/a.rs"),
            &format!("1 D. N... 100644 000000 000000 {OID} {ZERO} gone.txt"),
            &format!("1 A. N... 000000 100644 100644 {ZERO} {OID} new.txt"),
            &format!("2 R. N... 100644 100644 100644 {OID} {OID} R100 ren.txt\0old.txt"),
            &format!("1 M. N... 100644 100644 100644 {OID} {OID} unrelated.rs"),
        ]);

        let req = json!({
            "action": "commit",
            "project": "/p",
            "version": 1,
            "message": "  fix: ok  ",
            "paths": ["src/a.rs", "gone.txt", "new.txt", "ren.txt"]
        });
        let plan = run_prepare_mock(&repo.0, &req, &s, &s, &raw).expect("commit");
        assert_eq!(
            plan.args,
            vec![
                "commit", "--only", "-F", "-", "--", "src/a.rs", "gone.txt", "new.txt", "ren.txt",
                "old.txt"
            ]
        );
        assert_eq!(plan.stdin, Some(b"fix: ok".to_vec()));

        let dreq = json!({
            "action": "discard",
            "project": "/p",
            "version": 1,
            "confirmed": true,
            "entries": [
                {"path": "src/a.rs", "status": "modified"},
                {"path": "gone.txt", "status": "deleted"}
            ]
        });
        let dplan = run_prepare_mock(&repo.0, &dreq, &s, &s, &raw).expect("discard");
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

        let dadded = json!({
            "action": "discard",
            "project": "/p",
            "version": 1,
            "confirmed": true,
            "paths": ["new.txt"]
        });
        let aplan = run_prepare_mock(&repo.0, &dadded, &s, &s, &raw).expect("discard added");
        assert_eq!(aplan.args, vec!["rm", "-f", "--quiet", "--", "new.txt"]);
        assert_eq!(aplan.stdin, None);
    }

    #[test]
    fn plans_untracked_commit_and_discard_phases() {
        let repo = TempRepo::new();
        repo.write("u.txt", "untracked");
        repo.write("b.txt", "renamed");
        repo.write("a.txt", "replacement");
        let s = snap(json!([
            {"path":"u.txt","oldPath":null,"status":"untracked","insertions":1,"deletions":0},
            {"path":"b.txt","oldPath":"a.txt","status":"renamed","insertions":0,"deletions":0},
            {"path":"a.txt","oldPath":null,"status":"untracked","insertions":1,"deletions":0}
        ]));
        let raw = porcelain(&[
            "? u.txt",
            &format!("2 R. N... 100644 100644 100644 {OID} {OID} R100 b.txt\0a.txt"),
            "? a.txt",
        ]);

        // Commit rename + replacement untracked file at oldPath requires multi-phase add+commit.
        let creq = json!({
            "action": "commit",
            "project": "/p",
            "version": 1,
            "message": "rename and replace",
            "paths": ["b.txt", "a.txt", "u.txt"]
        });
        assert_eq!(
            run_prepare_mock(&repo.0, &creq, &s, &s, &raw).err(),
            Some("multi_phase")
        );
        match run_plan_mock(&repo.0, &creq, &s, &s, &raw).expect("multi commit") {
            ExecutionPlan::CommitWithUntracked {
                add,
                commit,
                rollback,
            } => {
                assert_eq!(add.args, vec!["add", "--", "a.txt", "u.txt"]);
                assert_eq!(
                    commit.args,
                    vec![
                        "commit", "--only", "-F", "-", "--", "b.txt", "a.txt", "u.txt"
                    ]
                );
                assert_eq!(commit.stdin, Some(b"rename and replace".to_vec()));
                assert_eq!(
                    rollback.args,
                    vec![
                        "rm",
                        "--cached",
                        "--force",
                        "--quiet",
                        "--ignore-unmatch",
                        "--",
                        "a.txt",
                        "u.txt"
                    ]
                );
            }
            other => panic!("expected CommitWithUntracked, got {other:?}"),
        }

        // Commit only the untracked file at oldPath is allowed without touching the rename.
        let only_a = json!({
            "action": "commit",
            "project": "/p",
            "version": 1,
            "message": "only a",
            "paths": ["a.txt"]
        });
        match run_plan_mock(&repo.0, &only_a, &s, &s, &raw).expect("commit only oldPath untracked")
        {
            ExecutionPlan::CommitWithUntracked { add, commit, .. } => {
                assert_eq!(add.args, vec!["add", "--", "a.txt"]);
                assert_eq!(
                    commit.args,
                    vec!["commit", "--only", "-F", "-", "--", "a.txt"]
                );
            }
            other => panic!("expected CommitWithUntracked, got {other:?}"),
        }

        // Discard only untracked file plans a single `clean -f --` command.
        let d_untracked = json!({
            "action": "discard",
            "project": "/p",
            "version": 1,
            "confirmed": true,
            "paths": ["u.txt"]
        });
        let uplan = run_prepare_mock(&repo.0, &d_untracked, &s, &s, &raw).expect("clean single");
        assert_eq!(uplan.args, vec!["clean", "-f", "--", "u.txt"]);

        // Discard rename + replacement untracked file plans `rm` then `restore` (no redundant clean).
        let d_both = json!({
            "action": "discard",
            "project": "/p",
            "version": 1,
            "confirmed": true,
            "paths": ["b.txt", "a.txt", "u.txt"]
        });
        match run_plan_mock(&repo.0, &d_both, &s, &s, &raw).expect("discard multi") {
            ExecutionPlan::DiscardMulti(phases) => {
                assert_eq!(phases.len(), 3);
                assert_eq!(phases[0].args, vec!["rm", "-f", "--quiet", "--", "b.txt"]);
                assert_eq!(
                    phases[1].args,
                    vec![
                        "restore",
                        "--source=HEAD",
                        "--staged",
                        "--worktree",
                        "--",
                        "a.txt"
                    ]
                );
                assert_eq!(phases[2].args, vec!["clean", "-f", "--", "u.txt"]);
            }
            other => panic!("expected DiscardMulti, got {other:?}"),
        }
    }

    #[test]
    fn refuses_occupied_rename_old_path_and_deleted_occupancy() {
        let repo = TempRepo::new();
        repo.write("b.txt", "renamed");
        repo.write("a.txt", "unselected-blocker");
        repo.write("gone.txt", "ignored-local");
        repo.write("dir", "blocker-file");
        repo.mkdir("empty_dir");
        repo.write("full_dir/unselected.txt", "keep");

        let s = snap(json!([
            {"path":"b.txt","oldPath":"a.txt","status":"renamed","insertions":0,"deletions":0},
            {"path":"gone.txt","oldPath":null,"status":"deleted","insertions":0,"deletions":1},
            {"path":"dir/sub.txt","oldPath":null,"status":"deleted","insertions":0,"deletions":1},
            {"path":"empty_dir","oldPath":null,"status":"deleted","insertions":0,"deletions":1},
            {"path":"full_dir","oldPath":null,"status":"deleted","insertions":0,"deletions":1}
        ]));
        let raw = porcelain(&[
            &format!("2 R. N... 100644 100644 100644 {OID} {OID} R100 b.txt\0a.txt"),
            &format!("1 D. N... 100644 000000 000000 {OID} {ZERO} gone.txt"),
            &format!("1 D. N... 100644 000000 000000 {OID} {ZERO} dir/sub.txt"),
            &format!("1 D. N... 100644 000000 000000 {OID} {ZERO} empty_dir"),
            &format!("1 D. N... 100644 000000 000000 {OID} {ZERO} full_dir"),
            "? full_dir/unselected.txt",
        ]);

        // Commit rename alone when oldPath is occupied on disk -> OPERATION_RESTRICTED.
        let creq =
            json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":["b.txt"]});
        assert_eq!(
            run_plan_mock(&repo.0, &creq, &s, &s, &raw).err(),
            Some(OPERATION_RESTRICTED)
        );

        // Discard rename alone, ignored file at deleted path, ancestor blocker, empty dir, dir with unselected child.
        for path in ["b.txt", "gone.txt", "dir/sub.txt", "empty_dir", "full_dir"] {
            let dreq = json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":[path]});
            assert_eq!(
                run_plan_mock(&repo.0, &dreq, &s, &s, &raw).err(),
                Some(OPERATION_RESTRICTED),
                "expected refusal for {path}"
            );
        }
    }

    #[test]
    fn handles_staged_deletion_paired_with_untracked_and_index_df_guard() {
        let repo = TempRepo::new();
        repo.write("a.txt", "new-untracked");
        let s = snap(json!([
            {"path":"a.txt","oldPath":null,"status":"deleted","insertions":0,"deletions":1},
            {"path":"a.txt","oldPath":null,"status":"untracked","insertions":1,"deletions":0}
        ]));
        let raw = porcelain(&[
            &format!("1 D. N... 100644 000000 000000 {OID} {ZERO} a.txt"),
            "? a.txt",
        ]);

        // Explicit entry discard of staged deletion restores index only, preserving worktree file.
        let d_del = json!({
            "action": "discard",
            "project": "/p",
            "version": 1,
            "confirmed": true,
            "entries": [{"path": "a.txt", "status": "deleted"}]
        });
        let staged_plan = run_prepare_mock(&repo.0, &d_del, &s, &s, &raw).expect("staged only");
        assert_eq!(
            staged_plan.args,
            vec!["restore", "--source=HEAD", "--staged", "--", "a.txt"]
        );

        // Selecting both deleted and untracked entries performs full restore without redundant clean.
        let d_both = json!({
            "action": "discard",
            "project": "/p",
            "version": 1,
            "confirmed": true,
            "entries": [
                {"path": "a.txt", "status": "deleted"},
                {"path": "a.txt", "status": "untracked"}
            ]
        });
        let full_plan = run_prepare_mock(&repo.0, &d_both, &s, &s, &raw).expect("full restore");
        assert_eq!(
            full_plan.args,
            vec![
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                "a.txt"
            ]
        );

        // Past 500-entry truncation: snapshot only saw `deleted`, but live porcelain has both `1 D.` and `?`.
        let truncated_snap = snap(json!([
            {"path":"a.txt","oldPath":null,"status":"deleted","insertions":0,"deletions":1}
        ]));
        let d_path_only = json!({
            "action": "discard",
            "project": "/p",
            "version": 1,
            "confirmed": true,
            "paths": ["a.txt"]
        });
        assert_eq!(
            run_plan_mock(
                &repo.0,
                &d_path_only,
                &truncated_snap,
                &truncated_snap,
                &raw
            )
            .err(),
            Some(OPERATION_RESTRICTED)
        );

        // Index-only D/F conflict (`1 AD a.txt/staged`) still blocks staged-only restore of `a.txt`.
        let df_raw = porcelain(&[
            &format!("1 D. N... 100644 000000 000000 {OID} {ZERO} a.txt"),
            &format!("1 AD N... 000000 100644 000000 {ZERO} {OID} a.txt/staged"),
            "? a.txt",
        ]);
        assert_eq!(
            run_plan_mock(&repo.0, &d_del, &s, &s, &df_raw).err(),
            Some(OPERATION_RESTRICTED)
        );
    }

    #[test]
    fn refuses_submodules_and_nested_repositories() {
        let repo = TempRepo::new();
        repo.mkdir("submod");
        repo.mkdir("nested/.git");
        repo.write("nested/file.txt", "data");

        let s = snap(json!([
            {"path":"submod","oldPath":null,"status":"modified","insertions":null,"deletions":null},
            {"path":"nested/file.txt","oldPath":null,"status":"untracked","insertions":1,"deletions":0}
        ]));
        let raw = porcelain(&[
            &format!("1 .M S.M. 160000 160000 160000 {OID} {OID} submod"),
            "? nested/file.txt",
        ]);

        let sub_req = json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":["submod"]});
        assert_eq!(
            run_plan_mock(&repo.0, &sub_req, &s, &s, &raw).err(),
            Some(OPERATION_RESTRICTED)
        );

        let nested_req = json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":["nested/file.txt"]});
        assert_eq!(
            run_plan_mock(&repo.0, &nested_req, &s, &s, &raw).err(),
            Some(OPERATION_RESTRICTED)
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
        let empty_raw = porcelain(&[]);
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
                run_prepare_mock(&repo.0, &bad, &s, &s, &empty_raw).err(),
                Some(INVALID_REQUEST)
            );
        }
        let ok =
            json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":["a.txt"]});
        assert_eq!(
            run_prepare_mock(&repo.0, &ok, &s, &stale, &empty_raw).err(),
            Some(OPERATION_RESTRICTED)
        );
        let conflict = porcelain(&[&format!(
            "u UU N... 100644 100644 100644 100644 {OID} {OID} {OID} a.txt"
        )]);
        assert_eq!(
            run_prepare_mock(&repo.0, &ok, &s, &s, &conflict).err(),
            Some(OPERATION_RESTRICTED)
        );
    }

    #[test]
    fn rejects_complex_and_ambiguous_cases() {
        let repo = TempRepo::new();
        repo.write("a.txt", "x");
        let s = snap(json!([
            {"path":"a.txt","oldPath":null,"status":"added","insertions":1,"deletions":0}
        ]));
        let ita = porcelain(&[&format!(
            "1 .A N... 000000 100644 100644 {ZERO} {OID} a.txt"
        )]);
        let req_a =
            json!({"action":"commit","project":"/p","version":1,"message":"ok","paths":["a.txt"]});
        for (req, raw, expected) in [
            (req_a.clone(), ita.clone(), OPERATION_RESTRICTED),
            (
                json!({"action":"commit","project":"/p","version":1,"handle":"h1","message":"ok","paths":["a.txt"]}),
                ita.clone(),
                INVALID_REQUEST,
            ),
            (
                json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":["a.txt"]}),
                ita,
                OPERATION_RESTRICTED,
            ),
            (
                req_a,
                porcelain(&[
                    &format!("1 A. N... 000000 100644 100644 {ZERO} {OID} a.txt"),
                    &format!("1 D. N... 100644 000000 000000 {OID} {ZERO} A.txt"),
                ]),
                OPERATION_RESTRICTED,
            ),
        ] {
            assert_eq!(
                run_prepare_mock(&repo.0, &req, &s, &s, &raw).err(),
                Some(expected)
            );
        }
    }

    #[test]
    fn real_git_repo_commit_and_discard_end_to_end() {
        let repo = TempRepo::new_real_git();
        repo.write("a.txt", "original-a\n");
        repo.write("keep.txt", "keep-0\n");
        repo.git(&["add", "a.txt", "keep.txt"]);
        repo.git(&["commit", "-q", "-m", "initial"]);

        // 1. Rename a.txt -> b.txt + create new untracked a.txt, commit both while leaving staged keep.txt alone.
        repo.git(&["mv", "a.txt", "b.txt"]);
        repo.write("a.txt", "replacement-a\n");
        repo.write("keep.txt", "keep-1\n");
        repo.git(&["add", "keep.txt"]);

        let head = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
        let raw = repo.git(PORCELAIN_ARGS);
        let s = snap_with_oid(
            &head,
            json!([
                {"path":"b.txt","oldPath":"a.txt","status":"renamed","insertions":0,"deletions":0},
                {"path":"a.txt","oldPath":null,"status":"untracked","insertions":1,"deletions":0},
                {"path":"keep.txt","oldPath":null,"status":"modified","insertions":1,"deletions":1}
            ]),
        );

        // Committing b.txt alone while a.txt occupies oldPath must be refused.
        let bad_commit = json!({
            "action": "commit",
            "project": repo.0.to_str().unwrap(),
            "version": 1,
            "message": "rename alone",
            "paths": ["b.txt"]
        });
        assert_eq!(
            run_plan_mock(&repo.0, &bad_commit, &s, &s, &raw).err(),
            Some(OPERATION_RESTRICTED)
        );

        // Committing both b.txt and a.txt produces add + commit and leaves keep.txt staged.
        let good_commit = json!({
            "action": "commit",
            "project": repo.0.to_str().unwrap(),
            "version": 1,
            "message": "rename and replace",
            "paths": ["b.txt", "a.txt"]
        });
        match run_plan_mock(&repo.0, &good_commit, &s, &s, &raw).expect("plan") {
            ExecutionPlan::CommitWithUntracked { add, commit, .. } => {
                repo.run_plan(&add);
                repo.run_plan(&commit);
            }
            other => panic!("unexpected plan: {other:?}"),
        }
        assert_eq!(repo.git(&["show", "HEAD:b.txt"]), "original-a\n");
        assert_eq!(repo.git(&["show", "HEAD:a.txt"]), "replacement-a\n");
        assert_eq!(repo.git(&["show", "HEAD:keep.txt"]), "keep-0\n");
        assert_eq!(repo.git(&["status", "--short"]).trim(), "M  keep.txt");

        // 2. Rename b.txt -> c.txt and discard it; verify c.txt is removed and b.txt is restored.
        repo.git(&["mv", "b.txt", "c.txt"]);
        let head2 = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
        let raw2 = repo.git(PORCELAIN_ARGS);
        let s2 = snap_with_oid(
            &head2,
            json!([
                {"path":"c.txt","oldPath":"b.txt","status":"renamed","insertions":0,"deletions":0},
                {"path":"keep.txt","oldPath":null,"status":"modified","insertions":1,"deletions":1}
            ]),
        );
        let d_ren = json!({
            "action": "discard",
            "project": repo.0.to_str().unwrap(),
            "version": 1,
            "confirmed": true,
            "paths": ["c.txt"]
        });
        match run_plan_mock(&repo.0, &d_ren, &s2, &s2, &raw2).expect("discard rename") {
            ExecutionPlan::DiscardMulti(phases) => {
                for p in &phases {
                    repo.run_plan(p);
                }
            }
            other => panic!("unexpected discard plan: {other:?}"),
        }
        assert!(!repo.0.join("c.txt").exists());
        assert_eq!(
            fs::read_to_string(repo.0.join("b.txt")).expect("read b"),
            "original-a\n"
        );

        // 3. Staged deletion + untracked replacement: discarding only `deleted` preserves disk file.
        repo.git(&["rm", "--cached", "-q", "a.txt"]);
        repo.write("a.txt", "worktree-only\n");
        let raw3 = repo.git(PORCELAIN_ARGS);
        let s3 = snap_with_oid(
            &head2,
            json!([
                {"path":"a.txt","oldPath":null,"status":"deleted","insertions":0,"deletions":1},
                {"path":"a.txt","oldPath":null,"status":"untracked","insertions":1,"deletions":0},
                {"path":"keep.txt","oldPath":null,"status":"modified","insertions":1,"deletions":1}
            ]),
        );
        let d_staged = json!({
            "action": "discard",
            "project": repo.0.to_str().unwrap(),
            "version": 1,
            "confirmed": true,
            "entries": [{"path": "a.txt", "status": "deleted"}]
        });
        let staged_plan =
            run_prepare_mock(&repo.0, &d_staged, &s3, &s3, &raw3).expect("staged-only");
        repo.run_plan(&staged_plan);
        assert_eq!(
            fs::read_to_string(repo.0.join("a.txt")).expect("read a"),
            "worktree-only\n"
        );
        assert_eq!(repo.git(&["show", ":a.txt"]), "replacement-a\n");

        // 4. Discard untracked file cleanly without touching other changes.
        repo.write("temp.txt", "scratch\n");
        let raw4 = repo.git(PORCELAIN_ARGS);
        let s4 = snap_with_oid(
            &head2,
            json!([
                {"path":"temp.txt","oldPath":null,"status":"untracked","insertions":1,"deletions":0}
            ]),
        );
        let d_untracked = json!({
            "action": "discard",
            "project": repo.0.to_str().unwrap(),
            "version": 1,
            "confirmed": true,
            "paths": ["temp.txt"]
        });
        let clean_plan =
            run_prepare_mock(&repo.0, &d_untracked, &s4, &s4, &raw4).expect("clean plan");
        repo.run_plan(&clean_plan);
        assert!(!repo.0.join("temp.txt").exists());
        repo.remove("a.txt");
    }

    #[test]
    fn preflight_and_rollback_preserve_each_failure() {
        let repo = TempRepo::new();
        repo.write("m.txt", "mod");
        repo.write("u.txt", "untracked");
        repo.write("ren.txt", "renamed");
        let s = snap(json!([
            {"path":"m.txt","oldPath":null,"status":"modified","insertions":1,"deletions":0},
            {"path":"u.txt","oldPath":null,"status":"untracked","insertions":1,"deletions":0},
            {"path":"ren.txt","oldPath":"old.txt","status":"renamed","insertions":0,"deletions":0}
        ]));
        let raw = porcelain(&[
            &format!("1 .M N... 100644 100644 100644 {OID} {OID} m.txt"),
            "? u.txt",
            &format!("2 R. N... 100644 100644 100644 {OID} {OID} R100 ren.txt\0old.txt"),
        ]);

        let single = json!({"action":"commit","project":"/p","version":1,"message":"single","paths":["m.txt"]});
        let plan = |data: &Value| run_plan_mock(&repo.0, data, &s, &s, &raw).unwrap();
        let mut steps = Vec::new();
        plan(&single)
            .prepare_with(|p, _| Ok(p))
            .unwrap()
            .execute_with(|p| {
                steps.push(p.args[0].clone());
                Ok(())
            })
            .unwrap();
        assert_eq!(steps, ["commit"]);

        // Pre-flight failure on commit step aborts without running add.
        let multi_commit = json!({
            "action": "commit",
            "project": "/p",
            "version": 1,
            "message": "with untracked",
            "paths": ["m.txt", "u.txt"]
        });
        let mut prepared = Vec::new();
        let preflight = plan(&multi_commit).prepare_with(|p, _| {
            prepared.push(p.args[0].clone());
            if p.args[0] == "commit" {
                Err(OPERATION_RESTRICTED)
            } else {
                Ok(p)
            }
        });
        assert_eq!(preflight.err(), Some(OPERATION_RESTRICTED));
        assert_eq!(prepared, ["add", "commit"]);

        for (fail, expected) in [
            ("add", vec!["add"]),
            ("commit", vec!["add", "commit", "rm"]),
        ] {
            let mut verbs = Vec::new();
            let result = plan(&multi_commit)
                .prepare_with(|p, _| Ok(p))
                .unwrap()
                .execute_with(|p| {
                    let verb = &p.args[0];
                    verbs.push(verb.clone());
                    if verb == fail {
                        Err("hook failed".to_owned())
                    } else {
                        Ok(())
                    }
                });
            assert_eq!(result.unwrap_err(), "hook failed");
            assert_eq!(verbs, expected);
        }
        let error = plan(&multi_commit)
            .prepare_with(|p, _| Ok(p))
            .unwrap()
            .execute_with(|p| match p.args[0].as_str() {
                "commit" => Err("hook rejected".into()),
                "rm" => Err("index locked".into()),
                _ => Ok(()),
            })
            .unwrap_err();
        assert!(error.contains("hook rejected") && error.contains("index locked"));

        // Multi-phase discard executes rm -> restore -> clean in exact order.
        let multi_discard = json!({
            "action": "discard",
            "project": "/p",
            "version": 1,
            "confirmed": true,
            "paths": ["ren.txt", "u.txt"]
        });
        let mut discard_verbs: Vec<String> = Vec::new();
        plan(&multi_discard)
            .prepare_with(|p, _| Ok(p))
            .unwrap()
            .execute_with(|p| {
                discard_verbs.push(p.args[0].clone());
                Ok(())
            })
            .unwrap();
        assert_eq!(discard_verbs, vec!["rm", "restore", "clean"]);
    }

    #[test]
    fn guards_symlinks_on_selected_and_occupied_paths() {
        let repo = TempRepo::new();
        repo.write("target.txt", "real");
        repo.write("ren.txt", "renamed");

        let make_link = |link: PathBuf, target: PathBuf| -> bool {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(target, link).is_ok()
            }
            #[cfg(windows)]
            {
                match std::os::windows::fs::symlink_file(target, link) {
                    Ok(()) => true,
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => false,
                    Err(_) => false,
                }
            }
            #[cfg(not(any(unix, windows)))]
            {
                let _ = (link, target);
                false
            }
        };

        if !make_link(repo.0.join("sym.txt"), repo.0.join("target.txt")) {
            return;
        }
        if !make_link(repo.0.join("old.txt"), repo.0.join("target.txt")) {
            return;
        }

        let s = snap(json!([
            {"path":"sym.txt","oldPath":null,"status":"untracked","insertions":1,"deletions":0},
            {"path":"ren.txt","oldPath":"old.txt","status":"renamed","insertions":0,"deletions":0}
        ]));
        let raw = porcelain(&[
            "? sym.txt",
            &format!("2 R. N... 100644 100644 100644 {OID} {OID} R100 ren.txt\0old.txt"),
        ]);

        // Symlink on selected path is rejected conservatively.
        let sel_sym = json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":["sym.txt"]});
        assert_eq!(
            run_plan_mock(&repo.0, &sel_sym, &s, &s, &raw).err(),
            Some(OPERATION_RESTRICTED)
        );

        // Unselected symlink occupying rename oldPath is refused.
        let occ_sym = json!({"action":"discard","project":"/p","version":1,"confirmed":true,"paths":["ren.txt"]});
        assert_eq!(
            run_plan_mock(&repo.0, &occ_sym, &s, &s, &raw).err(),
            Some(OPERATION_RESTRICTED)
        );
    }
}
