use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

use super::databases::{DbMoveError, any_db_made, move_databases};
use super::fs_safe::{
    ERR_RECOVERY, ERR_RESTRICTED, ERR_STORAGE, HOST_IS_WINDOWS, MAX_MARKER_BYTES, ResultOf,
    check_regular_single_link, copy_regular_new_and_sync, ensure_safe_subdir, has_control_char,
    has_parent_dir_component, is_exdev, is_safe_segment, is_symlink_or_reparse, probe_rel_entry,
    read_safe_string, rename_with_retry, serialize_json_like, sorted_dir_names,
    strip_windows_prefix, sync_dir_path, utf16_len, write_atomic_checked, write_new_and_sync,
};
use super::rewrite::{
    PathMove, is_absolute_path, is_state_move_json, normalize_preserving_case, path_key,
    validate_profile_target_path,
};

const STAGED_SUFFIX: &str = ".kettu-move";
const MAX_JOURNAL_OPS: usize = 100_000;
const MAX_ID_UTF16: usize = 256;
const MAX_PATH_UTF16: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marker {
    Done,
    Undone,
    Undo,
    Plan,
    Intent,
}

impl Marker {
    fn file_name(self) -> &'static str {
        match self {
            Self::Done => "done.json",
            Self::Undone => "undone.json",
            Self::Undo => "undo.json",
            Self::Plan => "plan.json",
            Self::Intent => "intent.json",
        }
    }

    fn path(self, work: &Path) -> PathBuf {
        work.join(self.file_name())
    }
}

const KNOWN_TMP_FILES: &[&str] = &[
    "done.json.tmp",
    "undone.json.tmp",
    "undo.json.tmp",
    "plan.json.tmp",
    "intent.json.tmp",
];

const ALL_MARKERS: &[Marker] = &[
    Marker::Done,
    Marker::Undone,
    Marker::Undo,
    Marker::Plan,
    Marker::Intent,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpKind {
    Write,
    Remove,
}

impl OpKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Remove => "remove",
        }
    }
}

pub(super) enum JournalOp {
    Write { file: PathBuf, bytes: Vec<u8> },
    Copy { from: PathBuf, file: PathBuf },
    Remove { file: PathBuf },
}

impl JournalOp {
    fn target(&self) -> &Path {
        match self {
            Self::Write { file, .. } | Self::Copy { file, .. } | Self::Remove { file } => file,
        }
    }

    fn kind(&self) -> OpKind {
        match self {
            Self::Write { .. } | Self::Copy { .. } => OpKind::Write,
            Self::Remove { .. } => OpKind::Remove,
        }
    }
}

pub(super) struct JournalChange {
    pub(super) id: String,
    pub(super) from: String,
    pub(super) to: String,
    pub(super) ops: Vec<JournalOp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JournalOutcome {
    None,
    Finished,
    Reverted,
}

#[derive(Debug)]
pub(super) struct JournalRecovery {
    pub(super) outcome: JournalOutcome,
    pub(super) id: Option<String>,
    pub(super) mv: Option<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunJournalError {
    RevertedCleanly(&'static str),
    Restricted(&'static str),
    Stuck(&'static str),
}

struct VerifiedOp {
    kind: OpKind,
    rel: Vec<String>,
    file: PathBuf,
    staged: Option<PathBuf>,
    backup: Option<PathBuf>,
    backup_rel: Option<String>,
    memory_subdir: Option<PathBuf>,
}

struct VerifiedPlan {
    id: String,
    ops: Vec<VerifiedOp>,
    mv: Option<(String, String)>,
}

fn work_dir(profile: &Path) -> PathBuf {
    profile.join("state").join("project-move")
}

fn staged_path_for(file: &Path) -> PathBuf {
    let mut os = OsString::from(file.as_os_str());
    os.push(STAGED_SUFFIX);
    PathBuf::from(os)
}

fn exists_regular_checked(path: &Path) -> ResultOf<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            check_regular_single_link(path, &meta)?;
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(ERR_STORAGE),
    }
}

fn extract_relative_segments(raw_file: &str, profile_prefixes: &[String]) -> ResultOf<Vec<String>> {
    if raw_file.is_empty()
        || raw_file.contains('\0')
        || has_control_char(raw_file)
        || utf16_len(raw_file) > MAX_PATH_UTF16
    {
        return Err(ERR_RESTRICTED);
    }
    if HOST_IS_WINDOWS && (raw_file.starts_with(r"\\.\") || raw_file == r"\\.") {
        return Err(ERR_RESTRICTED);
    }
    let cleaned = if HOST_IS_WINDOWS {
        strip_windows_prefix(raw_file)
    } else {
        raw_file.to_owned()
    };
    if !is_absolute_path(&cleaned, HOST_IS_WINDOWS) {
        return Err(ERR_RESTRICTED);
    }
    if has_parent_dir_component(Path::new(&cleaned)) {
        return Err(ERR_RESTRICTED);
    }
    let sep = if HOST_IS_WINDOWS { '\\' } else { '/' };
    let norm = normalize_preserving_case(&cleaned, HOST_IS_WINDOWS);
    let norm_key = path_key(&norm, HOST_IS_WINDOWS);
    for prefix in profile_prefixes {
        let base = if prefix.ends_with(sep) {
            prefix.clone()
        } else {
            format!("{prefix}{sep}")
        };
        if norm_key.starts_with(&base) {
            let prefix_segs = prefix.split(sep).filter(|s| !s.is_empty()).count();
            let all_segs: Vec<&str> = norm.split(sep).filter(|s| !s.is_empty()).collect();
            if all_segs.len() <= prefix_segs {
                return Err(ERR_RESTRICTED);
            }
            let rel: Vec<String> = all_segs[prefix_segs..]
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            if rel.iter().all(|s| is_safe_segment(s)) {
                return Ok(rel);
            }
            return Err(ERR_RESTRICTED);
        }
    }
    Err(ERR_RESTRICTED)
}

fn is_allowed_target_rel(rel: &[String]) -> bool {
    match rel.len() {
        1 => rel[0] == "settings.json",
        2 => {
            (rel[0] == "state" && (rel[1] == "project-moves.json" || is_state_move_json(&rel[1])))
                || (rel[0] == "memory" && rel[1] == "settings.json")
        }
        3 => {
            (rel[0] == "bots"
                && is_safe_segment(&rel[1])
                && rel[2].ends_with(".json")
                && !rel[2].contains(".corrupt-"))
                || (rel[0] == "memory" && rel[1] == "undo" && rel[2].ends_with(".json"))
        }
        4 => {
            rel[0] == "memory"
                && rel[1] == "projects"
                && is_safe_segment(&rel[2])
                && is_safe_segment(&rel[3])
                && !rel[3].ends_with(STAGED_SUFFIX)
        }
        _ => false,
    }
}

fn is_project_memory(rel: &[String]) -> bool {
    rel.len() == 4 && rel[0] == "memory" && rel[1] == "projects"
}

fn allowed_operation(kind: OpKind, rel: &[String]) -> bool {
    is_allowed_target_rel(rel) && (kind == OpKind::Write || is_project_memory(rel))
}

fn is_move_list(rel: &[String]) -> bool {
    rel.len() == 2 && rel[0] == "state" && rel[1] == "project-moves.json"
}

fn is_protected_non_new_rel(rel: &[String]) -> bool {
    // Outside memory, the only new file created by a move is the move list.
    !is_project_memory(rel) && !is_move_list(rel)
}

fn validate_backup_rel(raw: &str) -> ResultOf<String> {
    let digits = raw
        .strip_prefix("old/")
        .or_else(|| {
            if HOST_IS_WINDOWS {
                raw.strip_prefix(r"old\")
            } else {
                None
            }
        })
        .ok_or(ERR_RESTRICTED)?;
    if digits.is_empty() || digits.len() > 10 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ERR_RESTRICTED);
    }
    Ok(digits.to_owned())
}

fn profile_key_prefixes(profile: &Path, canonical_profile: &Path) -> ResultOf<Vec<String>> {
    let mut prefixes = Vec::new();
    if let Some(s) = canonical_profile.to_str() {
        prefixes.push(path_key(s, HOST_IS_WINDOWS));
    }
    if let Some(s) = profile.to_str() {
        let k = path_key(s, HOST_IS_WINDOWS);
        if !prefixes.contains(&k) {
            prefixes.push(k);
        }
    }
    if prefixes.is_empty() {
        return Err(ERR_RESTRICTED);
    }
    Ok(prefixes)
}

fn walk_confined_path(canonical_profile: &Path, rel: &[String]) -> ResultOf<PathBuf> {
    let mut current = canonical_profile.to_path_buf();
    for (idx, seg) in rel.iter().enumerate() {
        current.push(seg);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if idx + 1 < rel.len() {
                    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                        return Err(ERR_RESTRICTED);
                    }
                } else {
                    check_regular_single_link(&current, &meta)?;
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                // Remaining nonexistent segments are safe once parents are checked.
                for rest in &rel[idx + 1..] {
                    current.push(rest);
                }
                return Ok(current);
            }
            Err(_) => return Err(ERR_STORAGE),
        }
    }
    Ok(current)
}

fn parse_plan_data(val: Option<&Value>) -> ResultOf<Option<(String, String)>> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let obj = v.as_object().ok_or(ERR_RECOVERY)?;
    let from = obj
        .get("from")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && !has_control_char(s) && utf16_len(s) <= MAX_PATH_UTF16)
        .ok_or(ERR_RECOVERY)?;
    let to = obj
        .get("to")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && !has_control_char(s) && utf16_len(s) <= MAX_PATH_UTF16)
        .ok_or(ERR_RECOVERY)?;
    validate_profile_target_path(from).map_err(|_| ERR_RECOVERY)?;
    validate_profile_target_path(to).map_err(|_| ERR_RECOVERY)?;
    if path_key(from, HOST_IS_WINDOWS) == path_key(to, HOST_IS_WINDOWS) {
        return Err(ERR_RECOVERY);
    }
    Ok(Some((from.to_owned(), to.to_owned())))
}

fn read_and_verify_plan(
    profile: &Path,
    canonical_profile: &Path,
    work: &Path,
    marker: Marker,
) -> ResultOf<VerifiedPlan> {
    let file = marker.path(work);
    let text = read_safe_string(&file, MAX_MARKER_BYTES)?;
    let raw: Value = serde_json::from_str(&text).map_err(|_| ERR_RECOVERY)?;
    let obj = raw.as_object().ok_or(ERR_RECOVERY)?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(ERR_RECOVERY);
    }
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !has_control_char(s) && utf16_len(s) <= MAX_ID_UTF16)
        .ok_or(ERR_RECOVERY)?
        .to_owned();
    let ops_arr = obj
        .get("ops")
        .and_then(Value::as_array)
        .ok_or(ERR_RECOVERY)?;
    if ops_arr.is_empty() || ops_arr.len() > MAX_JOURNAL_OPS {
        return Err(ERR_RECOVERY);
    }
    let mv = parse_plan_data(obj.get("data"))?;
    let prefixes = profile_key_prefixes(profile, canonical_profile)?;

    let mut ops = Vec::with_capacity(ops_arr.len());
    let mut targets = HashSet::new();
    for (index, item) in ops_arr.iter().enumerate() {
        let op_obj = item.as_object().ok_or(ERR_RECOVERY)?;
        if op_obj
            .keys()
            .any(|k| !matches!(k.as_str(), "kind" | "file" | "staged" | "backup"))
        {
            return Err(ERR_RECOVERY);
        }
        let kind = match op_obj.get("kind").and_then(Value::as_str) {
            Some("write") => OpKind::Write,
            Some("remove") => OpKind::Remove,
            _ => return Err(ERR_RECOVERY),
        };
        let raw_file = op_obj
            .get("file")
            .and_then(Value::as_str)
            .ok_or(ERR_RECOVERY)?;
        let rel = extract_relative_segments(raw_file, &prefixes)?;
        if !allowed_operation(kind, &rel) {
            return Err(ERR_RESTRICTED);
        }
        let target_path = walk_confined_path(canonical_profile, &rel)?;
        if !targets.insert(path_key(raw_file, HOST_IS_WINDOWS)) {
            return Err(ERR_RECOVERY);
        }
        let staged = match (kind, op_obj.get("staged")) {
            (OpKind::Write, Some(Value::String(raw_staged))) => {
                let expected = format!("{raw_file}{STAGED_SUFFIX}");
                if *raw_staged != expected {
                    return Err(ERR_RESTRICTED);
                }
                let sp = staged_path_for(&target_path);
                let _ = exists_regular_checked(&sp)?;
                Some(sp)
            }
            (OpKind::Remove, None | Some(Value::Null)) => None,
            _ => return Err(ERR_RESTRICTED),
        };
        let (backup, backup_rel) = match op_obj.get("backup") {
            None | Some(Value::Null) => (None, None),
            Some(Value::String(raw_backup)) => {
                let digits = validate_backup_rel(raw_backup)?;
                if digits != index.to_string() {
                    return Err(ERR_RECOVERY);
                }
                let bp = work.join("old").join(&digits);
                let _ = exists_regular_checked(&bp)?;
                (Some(bp), Some(raw_backup.clone()))
            }
            Some(_) => return Err(ERR_RECOVERY),
        };
        if matches!(marker, Marker::Plan | Marker::Undo)
            && backup.is_none()
            && (kind == OpKind::Remove || is_protected_non_new_rel(&rel))
        {
            return Err(ERR_RECOVERY);
        }
        let memory_subdir =
            (rel.len() == 4 && rel[0] == "memory" && rel[1] == "projects").then(|| {
                canonical_profile
                    .join("memory")
                    .join("projects")
                    .join(&rel[2])
            });
        ops.push(VerifiedOp {
            kind,
            rel,
            file: target_path,
            staged,
            backup,
            backup_rel,
            memory_subdir,
        });
    }

    Ok(VerifiedPlan { id, ops, mv })
}

fn loses_file(ops: &[VerifiedOp]) -> bool {
    let mut seen = HashSet::new();
    for op in ops {
        if op.kind != OpKind::Write {
            continue;
        }
        let folded = op
            .file
            .to_string_lossy()
            .nfc()
            .collect::<String>()
            .to_lowercase();
        if !seen.insert(folded) {
            return true;
        }
    }
    false
}

fn ensure_old_dir_exists(work: &Path) -> ResultOf<()> {
    let old_dir = work.join("old");
    match fs::symlink_metadata(&old_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                Err(ERR_RESTRICTED)
            } else {
                Ok(())
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Err(ERR_RECOVERY),
        Err(_) => Err(ERR_STORAGE),
    }
}

fn same_file_contents(file: &Path, backup: &Path) -> ResultOf<bool> {
    let open = |path: &Path| {
        let meta = fs::symlink_metadata(path).map_err(|_| ERR_STORAGE)?;
        super::fs_safe::open_safe_regular_file(path, &meta)
    };
    let mut source = open(file)?;
    let mut copy = open(backup)?;
    let mut left = [0; 8192];
    let mut right = [0; 8192];
    loop {
        let n = source.read(&mut left).map_err(|_| ERR_STORAGE)?;
        if n == 0 {
            return Ok(copy.read(&mut right).map_err(|_| ERR_STORAGE)? == 0);
        }
        copy.read_exact(&mut right[..n]).map_err(|_| ERR_RECOVERY)?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
    }
}

fn verify_memory_removals(plan: &VerifiedPlan, from: &str, to: &str) -> ResultOf<()> {
    let removals = || plan.ops.iter().filter(|op| op.kind == OpKind::Remove);
    if removals().next().is_none() {
        return Ok(());
    }
    // Both journal writers record the move first. It may already have been
    // installed when the process died, so inspect whichever copy is current.
    let list = plan
        .ops
        .first()
        .filter(|op| is_move_list(&op.rel))
        .ok_or(ERR_RECOVERY)?;
    let staged = list.staged.as_ref().ok_or(ERR_RECOVERY)?;
    let file = if exists_regular_checked(staged)? {
        staged
    } else {
        &list.file
    };
    let moves: Value =
        serde_json::from_str(&read_safe_string(file, super::fs_safe::MAX_AUX_JSON_BYTES)?)
            .map_err(|_| ERR_RECOVERY)?;
    if moves["version"] != 1
        || !moves["moves"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["id"] == plan.id && row["from"] == from && row["to"] == to)
        })
    {
        return Err(ERR_RECOVERY);
    }

    // A nested project's original path is still available in its backed up
    // descriptor even if project.json was removed before the interruption.
    let mv = PathMove {
        from: from.to_owned(),
        to: to.to_owned(),
        is_windows: HOST_IS_WINDOWS,
    };
    let mut sources = HashSet::from([super::rewrite::project_memory_dir_name(
        from,
        HOST_IS_WINDOWS,
    )]);
    for op in removals() {
        if !is_project_memory(&op.rel) {
            return Err(ERR_RESTRICTED);
        }
        let backup = op.backup.as_ref().ok_or(ERR_RECOVERY)?;
        if !exists_regular_checked(backup)?
            || (exists_regular_checked(&op.file)? && !same_file_contents(&op.file, backup)?)
        {
            return Err(ERR_RECOVERY);
        }
        if op.rel[3] == "project.json" {
            let text = read_safe_string(backup, super::fs_safe::MAX_AUX_JSON_BYTES)?;
            let record: Value = serde_json::from_str(&text).map_err(|_| ERR_RECOVERY)?;
            if let Some(path) = record["path"].as_str() {
                let moved = super::rewrite::move_path(path, &mv).ok_or(ERR_RECOVERY)?;
                if super::rewrite::project_memory_dir_name(&moved, HOST_IS_WINDOWS) == op.rel[2] {
                    return Err(ERR_RECOVERY);
                }
                sources.insert(op.rel[2].clone());
            }
        }
    }
    if removals().any(|op| !sources.contains(&op.rel[2])) {
        return Err(ERR_RECOVERY);
    }
    Ok(())
}

fn verify_plan_evidence(plan: &VerifiedPlan, work: &Path) -> ResultOf<(String, String)> {
    ensure_old_dir_exists(work)?;
    let (from, to) = plan.mv.clone().ok_or(ERR_RECOVERY)?;
    for op in &plan.ops {
        if let Some(ref bp) = op.backup {
            if !exists_regular_checked(bp)? {
                return Err(ERR_RECOVERY);
            }
        }
        if op.kind == OpKind::Write {
            let staged_exists = match &op.staged {
                Some(sp) => exists_regular_checked(sp)?,
                None => false,
            };
            let target_exists = exists_regular_checked(&op.file)?;
            if !staged_exists && !target_exists {
                return Err(ERR_RECOVERY);
            }
            if staged_exists && target_exists {
                let original = op.backup.as_deref().ok_or(ERR_RECOVERY)?;
                if !same_file_contents(&op.file, original)? {
                    return Err(ERR_RECOVERY);
                }
            }
        } else {
            let _ = exists_regular_checked(&op.file)?;
        }
    }
    verify_memory_removals(plan, &from, &to)?;
    Ok((from, to))
}

fn verify_undo_evidence(plan: &VerifiedPlan, profile: &Path, work: &Path) -> ResultOf<()> {
    ensure_old_dir_exists(work)?;
    if any_db_made(profile, &plan.id)? {
        return Err(ERR_RECOVERY);
    }
    let has_any_backup_op = plan.ops.iter().any(|op| op.backup.is_some());
    if !has_any_backup_op {
        return Err(ERR_RECOVERY);
    }
    for op in &plan.ops {
        let target_exists = exists_regular_checked(&op.file)?;
        let staged_exists = match &op.staged {
            Some(sp) => exists_regular_checked(sp)?,
            None => false,
        };
        if let Some(ref bp) = op.backup {
            let backup_exists = exists_regular_checked(bp)?;
            if !backup_exists && !target_exists {
                return Err(ERR_RECOVERY);
            }
        } else {
            if is_protected_non_new_rel(&op.rel) && target_exists {
                return Err(ERR_RECOVERY);
            }
            if op.kind == OpKind::Write
                && !staged_exists
                && target_exists
                && op.rel.len() == 2
                && op.rel[0] == "state"
                && op.rel[1] == "project-moves.json"
            {
                let text = read_safe_string(&op.file, MAX_MARKER_BYTES)?;
                let val: Value = serde_json::from_str(&text).map_err(|_| ERR_RECOVERY)?;
                let matches_id = val
                    .get("moves")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter()
                            .any(|m| m.get("id").and_then(Value::as_str) == Some(plan.id.as_str()))
                    });
                if !matches_id {
                    return Err(ERR_RECOVERY);
                }
            }
        }
    }
    Ok(())
}

fn remove_regular_if_exists(path: &Path) -> ResultOf<()> {
    if exists_regular_checked(path)? {
        fs::remove_file(path).map_err(|_| ERR_STORAGE)?;
    }
    Ok(())
}

fn remove_old_dir_safely(work: &Path) -> ResultOf<()> {
    let old_dir = work.join("old");
    match fs::symlink_metadata(&old_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(ERR_RESTRICTED);
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(ERR_STORAGE),
    }
    for name in sorted_dir_names(&old_dir)? {
        if !name.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ERR_RECOVERY);
        }
        let p = old_dir.join(&name);
        remove_regular_if_exists(&p)?;
    }
    fs::remove_dir(&old_dir).map_err(|_| ERR_STORAGE)?;
    Ok(())
}

fn remove_known_tmp_files(work: &Path) -> ResultOf<()> {
    for tmp in KNOWN_TMP_FILES {
        let p = work.join(tmp);
        remove_regular_if_exists(&p)?;
    }
    Ok(())
}

fn remove_empty_memory_dirs<'a>(dirs: impl IntoIterator<Item = &'a PathBuf>) {
    let mut seen = HashSet::new();
    for dir in dirs {
        if seen.insert(dir.clone())
            && let Ok(meta) = fs::symlink_metadata(dir)
            && !is_symlink_or_reparse(&meta)
            && meta.is_dir()
        {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn clean_work(work: &Path, last: Marker, ops: Option<&[VerifiedOp]>) -> ResultOf<()> {
    if last == Marker::Undone
        && let Some(ops) = ops
    {
        for op in ops {
            if let Some(ref sp) = op.staged {
                remove_regular_if_exists(sp)?;
            }
        }
        remove_empty_memory_dirs(
            ops.iter()
                .filter(|op| op.backup.is_none())
                .filter_map(|op| op.memory_subdir.as_ref()),
        );
    }
    remove_old_dir_safely(work)?;
    remove_known_tmp_files(work)?;
    if last != Marker::Intent {
        remove_regular_if_exists(&Marker::Intent.path(work))?;
    }
    remove_regular_if_exists(&last.path(work))?;
    fs::remove_dir(work).map_err(|_| ERR_RECOVERY)?;
    Ok(())
}

fn discard_intent(work: &Path, ops: &[VerifiedOp]) -> ResultOf<()> {
    for op in ops {
        if let Some(ref sp) = op.staged {
            remove_regular_if_exists(sp)?;
        }
    }
    remove_empty_memory_dirs(ops.iter().filter_map(|op| op.memory_subdir.as_ref()));
    clean_work(work, Marker::Intent, None)
}

fn apply_ops(ops: &[VerifiedOp]) -> ResultOf<()> {
    let mut dirs = HashSet::new();
    for op in ops {
        if let Some(parent) = op.file.parent() {
            dirs.insert(parent.to_path_buf());
        }
        match op.kind {
            OpKind::Remove => {
                remove_regular_if_exists(&op.file)?;
            }
            OpKind::Write => {
                let sp = op.staged.as_ref().ok_or(ERR_RECOVERY)?;
                if exists_regular_checked(sp)? {
                    if exists_regular_checked(&op.file)? {
                        // Already verified regular single-link non-symlink target.
                    }
                    rename_with_retry(sp, &op.file).map_err(|_| ERR_STORAGE)?;
                } else if !exists_regular_checked(&op.file)? {
                    return Err(ERR_RECOVERY);
                }
            }
        }
    }
    for dir in dirs {
        if dir.is_dir() {
            sync_dir_path(&dir).map_err(|_| ERR_STORAGE)?;
        }
    }
    Ok(())
}

fn untouched(op: &VerifiedOp) -> ResultOf<bool> {
    match &op.staged {
        None => exists_regular_checked(&op.file),
        Some(sp) => exists_regular_checked(sp),
    }
}

fn restore_ops(ops: &[VerifiedOp]) -> ResultOf<()> {
    let mut dirs = HashSet::new();
    for op in ops.iter().rev() {
        if untouched(op)? {
            continue;
        }
        if let Some(parent) = op.file.parent() {
            dirs.insert(parent.to_path_buf());
        }
        let Some(ref copy) = op.backup else {
            remove_regular_if_exists(&op.file)?;
            continue;
        };
        if !exists_regular_checked(copy)? {
            if exists_regular_checked(&op.file)? {
                continue;
            }
            return Err(ERR_RECOVERY);
        }
        match rename_with_retry(copy, &op.file) {
            Ok(()) => {}
            Err(err) if is_exdev(&err) => {
                let mut near_os = OsString::from(op.file.as_os_str());
                near_os.push(STAGED_SUFFIX);
                near_os.push("-back");
                let near = PathBuf::from(near_os);
                let _ = remove_regular_if_exists(&near);
                copy_regular_new_and_sync(copy, &near)?;
                rename_with_retry(&near, &op.file).map_err(|_| ERR_STORAGE)?;
                let _ = remove_regular_if_exists(copy);
            }
            Err(_) => return Err(ERR_STORAGE),
        }
    }
    for dir in dirs {
        if dir.is_dir() {
            sync_dir_path(&dir).map_err(|_| ERR_STORAGE)?;
        }
    }
    Ok(())
}

fn revert_plan(work: &Path, plan: &VerifiedPlan) -> ResultOf<()> {
    let plan_file = Marker::Plan.path(work);
    let undo_file = Marker::Undo.path(work);
    if exists_regular_checked(&plan_file)? {
        rename_with_retry(&plan_file, &undo_file).map_err(|_| ERR_STORAGE)?;
        sync_dir_path(work).map_err(|_| ERR_STORAGE)?;
    }
    restore_ops(&plan.ops)?;
    rename_with_retry(&undo_file, &Marker::Undone.path(work)).map_err(|_| ERR_STORAGE)?;
    sync_dir_path(work).map_err(|_| ERR_STORAGE)?;
    clean_work(work, Marker::Undone, Some(&plan.ops))?;
    Ok(())
}

fn finish_plan(work: &Path, ops: &[VerifiedOp]) -> ResultOf<()> {
    rename_with_retry(&Marker::Plan.path(work), &Marker::Done.path(work))
        .map_err(|_| ERR_STORAGE)?;
    sync_dir_path(work).map_err(|_| ERR_STORAGE)?;
    remove_empty_memory_dirs(
        ops.iter()
            .filter(|op| op.kind == OpKind::Remove)
            .filter_map(|op| op.memory_subdir.as_ref()),
    );
    Ok(())
}

fn finish_or_revert(
    profile: &Path,
    work: &Path,
    plan: &VerifiedPlan,
    from: &str,
    to: &str,
    resumed: bool,
) -> ResultOf<JournalOutcome> {
    let mut db_begun = if resumed {
        any_db_made(profile, &plan.id)?
    } else {
        false
    };
    let mv = PathMove {
        from: from.to_owned(),
        to: to.to_owned(),
        is_windows: HOST_IS_WINDOWS,
    };

    let apply_res = apply_ops(&plan.ops);
    let step_res: Result<(), (bool, &'static str)> = match apply_res {
        Ok(()) => match move_databases(profile, &plan.id, &mv) {
            Ok(()) => {
                db_begun = true;
                finish_plan(work, &plan.ops).map_err(|e| (true, e))
            }
            Err(DbMoveError::StuckForward(code)) => Err((true, code)),
            Err(DbMoveError::PreCommit(code)) => Err((false, code)),
        },
        Err(code) => Err((false, code)),
    };

    match step_res {
        Ok(()) => {
            clean_work(work, Marker::Done, None)?;
            Ok(JournalOutcome::Finished)
        }
        Err((stuck_forward, _)) => {
            if exists_regular_checked(&Marker::Done.path(work)).unwrap_or(false) {
                clean_work(work, Marker::Done, None)?;
                return Ok(JournalOutcome::Finished);
            }
            if stuck_forward || db_begun || any_db_made(profile, &plan.id).unwrap_or(true) {
                return Err(ERR_RECOVERY);
            }
            revert_plan(work, plan).map_err(|_| ERR_RECOVERY)?;
            Ok(JournalOutcome::Reverted)
        }
    }
}

fn check_work_entries_known(work: &Path) -> ResultOf<Vec<Marker>> {
    let mut found_markers = Vec::new();
    for name in sorted_dir_names(work)? {
        let entry = work.join(&name);
        let meta = fs::symlink_metadata(&entry).map_err(|_| ERR_STORAGE)?;
        if is_symlink_or_reparse(&meta) {
            return Err(ERR_RESTRICTED);
        }
        if name == "old" {
            if !meta.is_dir() {
                return Err(ERR_RESTRICTED);
            }
            continue;
        }
        if KNOWN_TMP_FILES.contains(&name.as_str()) {
            check_regular_single_link(&entry, &meta)?;
            continue;
        }
        if let Some(&marker) = ALL_MARKERS.iter().find(|m| m.file_name() == name) {
            check_regular_single_link(&entry, &meta)?;
            found_markers.push(marker);
            continue;
        }
        return Err(ERR_RECOVERY);
    }
    Ok(found_markers)
}

/// Recovers any interrupted `state/project-move` journal on startup.
/// Rejects untrusted, conflicting, or damaged markers without side effects.
pub(super) fn recover_journal(
    profile: &Path,
    canonical_profile: &Path,
) -> ResultOf<JournalRecovery> {
    let Some((work, meta)) = probe_rel_entry(profile, &["state", "project-move"])? else {
        return Ok(JournalRecovery {
            outcome: JournalOutcome::None,
            id: None,
            mv: None,
        });
    };
    if !meta.is_dir() {
        return Err(ERR_RESTRICTED);
    }
    let found = check_work_entries_known(&work)?;
    let has = |m: Marker| found.contains(&m);

    let active_markers: Vec<Marker> = [Marker::Done, Marker::Undone, Marker::Undo, Marker::Plan]
        .into_iter()
        .filter(|&m| has(m))
        .collect();
    if active_markers.len() > 1 {
        return Err(ERR_RECOVERY);
    }

    let primary = active_markers
        .first()
        .copied()
        .or_else(|| has(Marker::Intent).then_some(Marker::Intent));

    let Some(marker) = primary else {
        remove_old_dir_safely(&work)?;
        remove_known_tmp_files(&work)?;
        fs::remove_dir(&work).map_err(|_| ERR_RECOVERY)?;
        return Ok(JournalRecovery {
            outcome: JournalOutcome::None,
            id: None,
            mv: None,
        });
    };

    let plan = read_and_verify_plan(profile, canonical_profile, &work, marker)?;
    if let Some((from, to)) = &plan.mv
        && let Some(request) = super::read_move_request(canonical_profile)?
        && request.id == plan.id
        && !super::same_move_paths(from, to, &request.from, &request.to)
    {
        return Err(ERR_RECOVERY);
    }
    if marker != Marker::Intent && has(Marker::Intent) {
        let intent = read_and_verify_plan(profile, canonical_profile, &work, Marker::Intent)?;
        if intent.id != plan.id
            || intent.mv != plan.mv
            || intent.ops.len() != plan.ops.len()
            || intent
                .ops
                .iter()
                .zip(&plan.ops)
                .any(|(a, b)| a.kind != b.kind || a.file != b.file)
        {
            return Err(ERR_RECOVERY);
        }
    }

    match marker {
        Marker::Done => {
            for op in &plan.ops {
                if let Some(ref sp) = op.staged
                    && exists_regular_checked(sp)?
                {
                    return Err(ERR_RECOVERY);
                }
            }
            remove_empty_memory_dirs(
                plan.ops
                    .iter()
                    .filter(|op| op.kind == OpKind::Remove)
                    .filter_map(|op| op.memory_subdir.as_ref()),
            );
            clean_work(&work, Marker::Done, None)?;
            Ok(JournalRecovery {
                outcome: JournalOutcome::Finished,
                id: Some(plan.id),
                mv: plan.mv,
            })
        }
        Marker::Undone => {
            clean_work(&work, Marker::Undone, Some(&plan.ops))?;
            Ok(JournalRecovery {
                outcome: JournalOutcome::Reverted,
                id: Some(plan.id),
                mv: plan.mv,
            })
        }
        Marker::Undo => {
            verify_undo_evidence(&plan, profile, &work)?;
            revert_plan(&work, &plan).map_err(|_| ERR_RECOVERY)?;
            Ok(JournalRecovery {
                outcome: JournalOutcome::Reverted,
                id: Some(plan.id),
                mv: plan.mv,
            })
        }
        Marker::Plan => {
            let (from, to) = verify_plan_evidence(&plan, &work)?;
            if loses_file(&plan.ops) && !any_db_made(profile, &plan.id)? {
                revert_plan(&work, &plan).map_err(|_| ERR_RECOVERY)?;
                return Ok(JournalRecovery {
                    outcome: JournalOutcome::Reverted,
                    id: Some(plan.id),
                    mv: Some((from, to)),
                });
            }
            let outcome = finish_or_revert(profile, &work, &plan, &from, &to, true)?;
            Ok(JournalRecovery {
                outcome,
                id: Some(plan.id),
                mv: Some((from, to)),
            })
        }
        Marker::Intent => {
            discard_intent(&work, &plan.ops)?;
            Ok(JournalRecovery {
                outcome: JournalOutcome::None,
                id: Some(plan.id),
                mv: plan.mv,
            })
        }
    }
}

fn serialize_plan_json(plan: &VerifiedPlan, from: &str, to: &str) -> ResultOf<Vec<u8>> {
    let ops_json: Vec<Value> = plan
        .ops
        .iter()
        .map(|op| {
            json!({
                "kind": op.kind.as_str(),
                "file": op.file.to_string_lossy(),
                "staged": op.staged.as_ref().map(|p| p.to_string_lossy().into_owned()),
                "backup": op.backup_rel,
            })
        })
        .collect();
    serialize_json_like(
        &json!({
            "version": 1,
            "id": plan.id,
            "ops": ops_json,
            "data": { "from": from, "to": to },
        }),
        false,
        true,
    )
}

fn ensure_parent_dirs_confined(canonical_profile: &Path, rel: &[String]) -> ResultOf<()> {
    let mut cur = canonical_profile.to_path_buf();
    for seg in &rel[..rel.len().saturating_sub(1)] {
        cur = ensure_safe_subdir(&cur, seg)?;
    }
    Ok(())
}

/// Runs a validated project move transactionally using the same journal layout as the TS host.
pub(super) fn run_journal(
    profile: &Path,
    canonical_profile: &Path,
    change: JournalChange,
) -> Result<(), RunJournalError> {
    if change.ops.is_empty() || change.ops.len() > MAX_JOURNAL_OPS {
        return Err(RunJournalError::Restricted(ERR_RECOVERY));
    }
    let prefixes =
        profile_key_prefixes(profile, canonical_profile).map_err(RunJournalError::Restricted)?;

    let mut exact_seen = HashSet::new();
    let mut folded_write_seen = HashSet::new();
    let work = work_dir(canonical_profile);

    let mut verified_ops = Vec::with_capacity(change.ops.len());
    for (idx, op) in change.ops.iter().enumerate() {
        let raw_str = op
            .target()
            .to_str()
            .ok_or(RunJournalError::Restricted(ERR_RESTRICTED))?;
        let rel =
            extract_relative_segments(raw_str, &prefixes).map_err(RunJournalError::Restricted)?;
        if !allowed_operation(op.kind(), &rel) {
            return Err(RunJournalError::Restricted(ERR_RESTRICTED));
        }
        let target_path =
            walk_confined_path(canonical_profile, &rel).map_err(RunJournalError::Restricted)?;
        if !exact_seen.insert(target_path.clone()) {
            return Err(RunJournalError::Restricted(ERR_RECOVERY));
        }
        if op.kind() == OpKind::Write {
            let folded = target_path
                .to_string_lossy()
                .nfc()
                .collect::<String>()
                .to_lowercase();
            if !folded_write_seen.insert(folded) {
                return Err(RunJournalError::Restricted(ERR_RECOVERY));
            }
        }
        let staged = (op.kind() == OpKind::Write).then(|| staged_path_for(&target_path));
        if let Some(ref sp) = staged {
            let _ = exists_regular_checked(sp).map_err(RunJournalError::Restricted)?;
        }
        let backup_rel = format!("old/{idx}");
        let backup = Some(work.join("old").join(idx.to_string()));
        let memory_subdir =
            (rel.len() == 4 && rel[0] == "memory" && rel[1] == "projects").then(|| {
                canonical_profile
                    .join("memory")
                    .join("projects")
                    .join(&rel[2])
            });
        verified_ops.push(VerifiedOp {
            kind: op.kind(),
            rel,
            file: target_path,
            staged,
            backup,
            backup_rel: Some(backup_rel),
            memory_subdir,
        });
    }

    let state_dir =
        ensure_safe_subdir(canonical_profile, "state").map_err(RunJournalError::Restricted)?;
    let work_created =
        ensure_safe_subdir(&state_dir, "project-move").map_err(RunJournalError::Restricted)?;
    let _old_dir = ensure_safe_subdir(&work_created, "old").map_err(RunJournalError::Restricted)?;

    let mut plan = VerifiedPlan {
        id: change.id,
        ops: verified_ops,
        mv: Some((change.from.clone(), change.to.clone())),
    };

    let prepare_res: ResultOf<()> = (|| {
        let intent_bytes = serialize_plan_json(&plan, &change.from, &change.to)?;
        write_atomic_checked(&Marker::Intent.path(&work_created), &intent_bytes)?;

        for op in &plan.ops {
            if let Some(ref sp) = op.staged {
                remove_regular_if_exists(sp)?;
            }
        }

        let mut dirs_to_sync = HashSet::new();
        for (idx, op) in change.ops.iter().enumerate() {
            let target = &mut plan.ops[idx];
            if exists_regular_checked(&target.file)? {
                let copy = target.backup.as_ref().ok_or(ERR_RECOVERY)?;
                copy_regular_new_and_sync(&target.file, copy)?;
            } else if target.kind == OpKind::Remove || is_protected_non_new_rel(&target.rel) {
                return Err(ERR_RECOVERY);
            } else {
                target.backup = None;
                target.backup_rel = None;
            }
            match op {
                JournalOp::Remove { .. } => {}
                JournalOp::Write { bytes, .. } => {
                    ensure_parent_dirs_confined(canonical_profile, &target.rel)?;
                    let sp = target.staged.as_ref().ok_or(ERR_RECOVERY)?;
                    if exists_regular_checked(sp)? {
                        return Err(ERR_RECOVERY);
                    }
                    write_new_and_sync(sp, bytes)?;
                    if let Some(parent) = target.file.parent() {
                        dirs_to_sync.insert(parent.to_path_buf());
                    }
                }
                JournalOp::Copy { from, .. } => {
                    ensure_parent_dirs_confined(canonical_profile, &target.rel)?;
                    let sp = target.staged.as_ref().ok_or(ERR_RECOVERY)?;
                    if exists_regular_checked(sp)? {
                        return Err(ERR_RECOVERY);
                    }
                    copy_regular_new_and_sync(from, sp)?;
                    if let Some(parent) = target.file.parent() {
                        dirs_to_sync.insert(parent.to_path_buf());
                    }
                }
            }
        }

        for dir in dirs_to_sync {
            if dir.is_dir() {
                sync_dir_path(&dir).map_err(|_| ERR_STORAGE)?;
            }
        }
        sync_dir_path(&work_created.join("old")).map_err(|_| ERR_STORAGE)?;

        verify_plan_evidence(&plan, &work_created)?;
        let plan_bytes = serialize_plan_json(&plan, &change.from, &change.to)?;
        write_atomic_checked(&Marker::Plan.path(&work_created), &plan_bytes)?;
        Ok(())
    })();

    if let Err(code) = prepare_res {
        if !exists_regular_checked(&Marker::Plan.path(&work_created)).unwrap_or(false) {
            if discard_intent(&work_created, &plan.ops).is_err() {
                return Err(RunJournalError::Stuck(ERR_RECOVERY));
            }
            return Err(if code == ERR_RESTRICTED {
                RunJournalError::Restricted(code)
            } else {
                RunJournalError::RevertedCleanly("Could not prepare the project folder change.")
            });
        }
        if revert_plan(&work_created, &plan).is_err() {
            return Err(RunJournalError::Stuck(ERR_RECOVERY));
        }
        return Err(RunJournalError::RevertedCleanly(
            "The project folder change failed and was restored.",
        ));
    }

    match finish_or_revert(
        profile,
        &work_created,
        &plan,
        &change.from,
        &change.to,
        false,
    ) {
        Ok(JournalOutcome::Finished) => Ok(()),
        Ok(JournalOutcome::Reverted) => Err(RunJournalError::RevertedCleanly(
            "The project folder change failed and was restored.",
        )),
        Ok(JournalOutcome::None) | Err(_) => Err(RunJournalError::Stuck(ERR_RECOVERY)),
    }
}
