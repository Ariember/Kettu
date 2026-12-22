//! Logical root matching, safe target resolution, bounded disk snapshots,
//! undo plan construction, combined fingerprinting, and digest diffing.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diff::DiffHunk;
use crate::file_io::platform::{
    EntryKind, EntryMetadata, fstat_file, is_gone_io, lstat_path, read_bytes_at, stat_path,
};
use crate::file_io::read::{is_binary, open_resolved_file, sha256_hex};
use crate::file_io::{
    FileIoError, FileIoResult, PlatformKind, canonicalize_strip, git_segment, parse_limit,
    within_paths,
};
use crate::host_paths::{
    dirname_for_platform, is_absolute_for_platform, join_path, path_key, resolve_path,
    strip_windows_prefix, within_key,
};

use super::{
    DiskState, FileOp, ReverseFileResult, TurnUndoAction, TurnUndoFailureStatus, TurnUndoReason,
    infer_action, reverse_file_ops,
};

pub(crate) const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineEnding {
    Lf,
    CrLf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnUndoFileStatus {
    Ready,
    Conflict,
    Unsupported,
}

impl From<TurnUndoFailureStatus> for TurnUndoFileStatus {
    fn from(value: TurnUndoFailureStatus) -> Self {
        match value {
            TurnUndoFailureStatus::Conflict => Self::Conflict,
            TurnUndoFailureStatus::Unsupported => Self::Unsupported,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUndoFileDigest {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_path: Option<String>,
    pub exists: bool,
    pub sha256: Option<String>,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUndoFilePreview {
    pub path: String,
    pub display_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_relative_path: Option<String>,
    pub action: TurnUndoAction,
    pub status: TurnUndoFileStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<TurnUndoReason>,
    pub before_text: Option<String>,
    pub after_text: Option<String>,
    pub edit_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUndoConflict {
    pub path: String,
    pub reason: TurnUndoReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUndoRootSummary {
    pub root_path: String,
    pub root_name: String,
    pub file_count: usize,
    pub conflict_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnUndoPreview {
    pub fingerprint: String,
    pub file_digests: Vec<TurnUndoFileDigest>,
    pub affected_files: Vec<TurnUndoFilePreview>,
    pub conflicts: Vec<TurnUndoConflict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roots: Option<Vec<TurnUndoRootSummary>>,
    pub can_apply: bool,
    pub already_undone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogicalRoot {
    pub logical: String,
    pub resolved: String,
    pub key: String,
    pub name: String,
    pub label: String,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectedFile {
    pub key: String,
    pub path: String,
    pub display_path: String,
    pub root: Option<LogicalRoot>,
    pub root_relative_path: String,
    pub path_valid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_reason: Option<TurnUndoReason>,
    pub ops: Vec<FileOp>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnDiffInput {
    pub path: String,
    pub old_text: Option<String>,
    pub new_text: String,
    #[serde(default)]
    pub old_start: Option<usize>,
    #[serde(default)]
    pub new_start: Option<usize>,
    #[serde(default)]
    pub at_start: Option<bool>,
    #[serde(default)]
    pub at_end: Option<bool>,
    #[serde(default)]
    pub hunks: Option<Vec<DiffHunk>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnEntryInput {
    pub tool_kind: String,
    #[serde(default)]
    pub raw_input: Option<String>,
    #[serde(default)]
    pub diffs: Vec<TurnDiffInput>,
    #[serde(default)]
    pub location_paths: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectOpsRequest {
    pub work_root: String,
    #[serde(default)]
    pub additional_roots: Vec<String>,
    pub entries: Vec<TurnEntryInput>,
    pub platform: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRequest {
    pub work_root: String,
    #[serde(default)]
    pub additional_roots: Vec<String>,
    pub entries: Vec<TurnEntryInput>,
    pub platform: String,
    #[serde(default)]
    pub already_undone: bool,
    #[serde(default)]
    pub max_bytes: Option<f64>,
}

#[derive(Debug, Clone)]
pub(crate) struct PlannedWrite {
    pub relative: String,
    pub root_relative: String,
    pub real_root: String,
    pub root_path: Option<String>,
    pub root_name: Option<String>,
    pub action: TurnUndoAction,
    pub noop: bool,
    pub original_digest: TurnUndoFileDigest,
    pub original_bytes: Option<Vec<u8>>,
    pub original_mode: Option<u32>,
    pub original_nlink: Option<u64>,
    pub write_bytes: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub(crate) struct InternalPlan {
    pub multi_root: bool,
    pub preview: TurnUndoPreview,
    pub writes: Vec<PlannedWrite>,
}

#[derive(Debug, Clone)]
pub(crate) enum TargetCheck {
    Ok {
        target_path: String,
        exists: bool,
        info: Option<EntryMetadata>,
    },
    Blocked {
        reason: TurnUndoReason,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct DiskSnapshot {
    pub digest: TurnUndoFileDigest,
    pub exists: bool,
    pub text_lf: Option<String>,
    pub eol: LineEnding,
    pub raw_bytes: Option<Vec<u8>>,
    pub mode: Option<u32>,
    pub nlink: Option<u64>,
    pub read_error: Option<TurnUndoReason>,
}

pub(crate) fn to_lf(text: &str) -> String {
    if !text.as_bytes().contains(&b'\r') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push(b'\n');
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("valid UTF-8 after LF normalization")
}

pub(crate) fn detect_line_ending(raw_text: &str) -> LineEnding {
    let bytes = raw_text.as_bytes();
    let mut saw_crlf = false;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            saw_crlf = true;
            i += 2;
        } else if bytes[i] == b'\n' {
            return LineEnding::Lf;
        } else {
            i += 1;
        }
    }
    if saw_crlf {
        LineEnding::CrLf
    } else {
        LineEnding::Lf
    }
}

pub(crate) fn apply_line_ending(lf_text: &str, eol: LineEnding) -> String {
    match eol {
        LineEnding::CrLf => lf_text.replace('\n', "\r\n"),
        LineEnding::Lf => lf_text.to_owned(),
    }
}

fn is_win_sep(b: u8) -> bool {
    b == b'\\' || b == b'/'
}

fn win32_root_len(path: &str) -> usize {
    let bytes = path.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return 0;
    }
    if is_win_sep(bytes[0]) {
        if len >= 2 && is_win_sep(bytes[1]) {
            let mut i = 2;
            while i < len && !is_win_sep(bytes[i]) {
                i += 1;
            }
            if i == 2 {
                return 1;
            }
            let host_end = i;
            while i < len && is_win_sep(bytes[i]) {
                i += 1;
            }
            if i == host_end || i == len {
                return if host_end < len {
                    host_end + 1
                } else {
                    host_end
                };
            }
            while i < len && !is_win_sep(bytes[i]) {
                i += 1;
            }
            if i < len && is_win_sep(bytes[i]) {
                return i + 1;
            }
            return i;
        }
        return 1;
    }
    if len >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        if len >= 3 && is_win_sep(bytes[2]) {
            return 3;
        }
        return 2;
    }
    0
}

fn trim_trailing_seps(value: &str, is_windows: bool) -> String {
    let root_len = if is_windows {
        win32_root_len(value)
    } else {
        usize::from(value.starts_with('/'))
    };
    let bytes = value.as_bytes();
    let mut end = bytes.len();
    while end > root_len && (bytes[end - 1] == b'/' || (is_windows && bytes[end - 1] == b'\\')) {
        end -= 1;
    }
    value[..end].to_owned()
}

fn resolve_logical(base: &str, target: &str, is_windows: bool) -> String {
    let clean_base = if is_windows {
        strip_windows_prefix(base)
    } else {
        base.to_owned()
    };
    let clean_target = if is_windows {
        strip_windows_prefix(target)
    } else {
        target.to_owned()
    };
    let resolved = resolve_path(&clean_base, &clean_target, is_windows);
    trim_trailing_seps(&resolved, is_windows)
}

fn folder_name(resolved: &str, is_windows: bool) -> String {
    let root_len = if is_windows {
        win32_root_len(resolved)
    } else {
        usize::from(resolved.starts_with('/'))
    };
    let tail = &resolved[root_len..];
    let trimmed = if is_windows {
        tail.trim_end_matches(['\\', '/'])
    } else {
        tail.trim_end_matches('/')
    };
    if !trimmed.is_empty() {
        let base = if is_windows {
            trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed)
        } else {
            trimmed.rsplit('/').next().unwrap_or(trimmed)
        };
        if !base.is_empty() {
            return base.to_owned();
        }
    }
    let root_trimmed = resolved[..root_len].trim_end_matches(['\\', '/']);
    if !root_trimmed.is_empty() {
        return root_trimmed.to_owned();
    }
    resolved.to_owned()
}

fn split_non_root_segments(resolved: &str, is_windows: bool) -> Vec<&str> {
    let root_len = if is_windows {
        win32_root_len(resolved)
    } else {
        usize::from(resolved.starts_with('/'))
    };
    let rest = &resolved[root_len..];
    rest.split(|c| c == '/' || (is_windows && c == '\\'))
        .filter(|s| !s.is_empty())
        .collect()
}

fn relative_segments<'a>(
    root_resolved: &str,
    target_resolved: &'a str,
    is_windows: bool,
) -> Option<Vec<&'a str>> {
    let root_key = path_key(root_resolved, is_windows);
    let target_key = path_key(target_resolved, is_windows);
    if target_key == root_key || !within_key(&root_key, &target_key, is_windows) {
        return None;
    }
    let root_segs = split_non_root_segments(root_resolved, is_windows);
    let target_segs = split_non_root_segments(target_resolved, is_windows);
    if target_segs.len() <= root_segs.len() {
        return None;
    }
    Some(target_segs[root_segs.len()..].to_vec())
}

pub(crate) fn has_git_segment_below_root(
    real_root: &str,
    real_target: &str,
    platform: PlatformKind,
) -> bool {
    let Some(segs) = relative_segments(real_root, real_target, platform.is_windows()) else {
        return false;
    };
    segs.iter().any(|seg| git_segment(seg, platform))
}

fn build_logical_roots(
    work_root: &str,
    additional_roots: &[String],
    platform: PlatformKind,
) -> Vec<LogicalRoot> {
    let is_windows = platform.is_windows();
    let mut roots: Vec<LogicalRoot> = Vec::with_capacity(1 + additional_roots.len());
    let mut seen: HashSet<String> = HashSet::new();

    for raw in std::iter::once(work_root).chain(additional_roots.iter().map(String::as_str)) {
        if raw.is_empty() {
            continue;
        }
        let resolved = resolve_logical(raw, "", is_windows);
        let key = path_key(&resolved, is_windows);
        if !seen.insert(key.clone()) {
            continue;
        }
        let name = folder_name(&resolved, is_windows);
        let is_primary = roots.is_empty();
        roots.push(LogicalRoot {
            logical: raw.to_owned(),
            resolved,
            key,
            label: name.clone(),
            name,
            is_primary,
        });
    }

    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for root in &roots {
        let key = if is_windows {
            root.name.to_lowercase()
        } else {
            root.name.clone()
        };
        *name_counts.entry(key).or_insert(0) += 1;
    }
    for root in &mut roots {
        let key = if is_windows {
            root.name.to_lowercase()
        } else {
            root.name.clone()
        };
        if name_counts.get(&key).copied().unwrap_or(0) > 1 {
            let parent_dir = dirname_for_platform(&root.resolved, is_windows);
            let parent = folder_name(&parent_dir, is_windows);
            if !parent.is_empty() && parent != root.name {
                root.label = format!("{parent}/{}", root.name);
            }
        }
    }

    roots
}

enum LogicalPathMatch {
    Ok {
        root_index: usize,
        root_relative: String,
        display_path: String,
    },
    Err {
        reason: TurnUndoReason,
    },
}

fn match_logical_path(
    roots: &[LogicalRoot],
    raw_path: &str,
    platform: PlatformKind,
) -> LogicalPathMatch {
    let is_windows = platform.is_windows();
    if raw_path.is_empty() || raw_path.contains('\0') || roots.is_empty() {
        return LogicalPathMatch::Err {
            reason: TurnUndoReason::OutsideWorkspace,
        };
    }

    let primary = &roots[0];
    let resolved_target = if is_absolute_for_platform(raw_path, is_windows) {
        resolve_logical(raw_path, "", is_windows)
    } else {
        if is_windows && raw_path.contains(':') {
            return LogicalPathMatch::Err {
                reason: TurnUndoReason::OutsideWorkspace,
            };
        }
        resolve_logical(&primary.resolved, raw_path, is_windows)
    };

    // Sort candidate roots by longest path key so nested repositories win over parent folders.
    let mut order: Vec<usize> = (0..roots.len()).collect();
    order.sort_by(|&a, &b| roots[b].key.len().cmp(&roots[a].key.len()));

    let multi_root = roots.len() > 1;
    for root_index in order {
        let root = &roots[root_index];
        let Some(segments) = relative_segments(&root.resolved, &resolved_target, is_windows) else {
            continue;
        };
        if segments.is_empty()
            || segments.contains(&"..")
            || segments.iter().any(|seg| git_segment(seg, platform))
        {
            return LogicalPathMatch::Err {
                reason: TurnUndoReason::OutsideWorkspace,
            };
        }
        let root_relative = segments.join("/");
        let display_path = if multi_root {
            if let Some(primary_segments) =
                relative_segments(&primary.resolved, &resolved_target, is_windows)
            {
                if primary_segments
                    .iter()
                    .any(|seg| git_segment(seg, platform))
                {
                    return LogicalPathMatch::Err {
                        reason: TurnUndoReason::OutsideWorkspace,
                    };
                }
                primary_segments.join("/")
            } else {
                format!("{}/{root_relative}", root.label)
            }
        } else {
            root_relative.clone()
        };

        return LogicalPathMatch::Ok {
            root_index,
            root_relative,
            display_path,
        };
    }

    LogicalPathMatch::Err {
        reason: TurnUndoReason::OutsideWorkspace,
    }
}

fn has_replace_all(raw_input: Option<&str>) -> bool {
    let Some(raw) = raw_input else {
        return false;
    };
    if !raw.contains("replace_all") {
        return false;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    parsed
        .as_object()
        .and_then(|obj| obj.get("replace_all"))
        .and_then(Value::as_bool)
        == Some(true)
}

fn structured_hunks_of_diff(diff: &TurnDiffInput) -> Option<Vec<DiffHunk>> {
    if let Some(hunks) = &diff.hunks
        && !hunks.is_empty()
    {
        return Some(
            hunks
                .iter()
                .map(|h| DiffHunk {
                    old_start: h.old_start,
                    new_start: h.new_start,
                    old_text: to_lf(&h.old_text),
                    new_text: to_lf(&h.new_text),
                    at_start: h.at_start,
                    at_end: h.at_end,
                })
                .collect(),
        );
    }
    if let (Some(old_start), Some(new_start), Some(old_text)) =
        (diff.old_start, diff.new_start, diff.old_text.as_deref())
    {
        return Some(vec![DiffHunk {
            old_start,
            new_start,
            old_text: to_lf(old_text),
            new_text: to_lf(&diff.new_text),
            at_start: diff.at_start.filter(|&v| v),
            at_end: diff.at_end.filter(|&v| v),
        }]);
    }
    None
}

fn collect_turn_file_ops_with_roots(
    roots: &[LogicalRoot],
    entries: &[TurnEntryInput],
    platform: PlatformKind,
) -> Vec<CollectedFile> {
    let is_windows = platform.is_windows();
    let mut files: Vec<CollectedFile> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    let get_or_add = |raw_path: &str,
                      files: &mut Vec<CollectedFile>,
                      index_by_key: &mut HashMap<String, usize>|
     -> usize {
        let matched = match_logical_path(roots, raw_path, platform);
        let (key, path, root, root_relative_path, path_valid, path_reason) = match matched {
            LogicalPathMatch::Ok {
                root_index,
                root_relative,
                display_path,
            } => {
                let root = &roots[root_index];
                let rel_key = if is_windows {
                    root_relative.to_lowercase()
                } else {
                    root_relative.clone()
                };
                let key = format!("rel:{}\0{rel_key}", root.key);
                (
                    key,
                    display_path,
                    Some(root.clone()),
                    root_relative,
                    true,
                    None,
                )
            }
            LogicalPathMatch::Err { reason } => (
                format!("raw:{raw_path}"),
                raw_path.to_owned(),
                None,
                raw_path.to_owned(),
                false,
                Some(reason),
            ),
        };

        if let Some(&idx) = index_by_key.get(&key) {
            return idx;
        }
        let idx = files.len();
        index_by_key.insert(key.clone(), idx);
        files.push(CollectedFile {
            key,
            path,
            display_path: raw_path.to_owned(),
            root,
            root_relative_path,
            path_valid,
            path_reason,
            ops: Vec::new(),
        });
        idx
    };

    for entry in entries {
        let replace_all = has_replace_all(entry.raw_input.as_deref());
        if !entry.diffs.is_empty() {
            for diff in &entry.diffs {
                let idx = get_or_add(&diff.path, &mut files, &mut index_by_key);
                let file = &mut files[idx];
                if replace_all {
                    file.ops.push(FileOp::Unsupported {
                        reason: TurnUndoReason::ReplaceAllUnsupported,
                    });
                } else if diff.old_text.is_none() {
                    file.ops.push(FileOp::Create {
                        new_text: to_lf(&diff.new_text),
                    });
                } else if entry.tool_kind == "delete" {
                    file.ops.push(FileOp::Delete {
                        old_text: diff.old_text.as_deref().map(to_lf),
                    });
                } else {
                    let old_text = to_lf(diff.old_text.as_deref().unwrap_or_default());
                    let new_text = to_lf(&diff.new_text);
                    let hunks = structured_hunks_of_diff(diff);
                    file.ops.push(FileOp::Edit {
                        old_text,
                        new_text,
                        hunks,
                    });
                }
            }
            continue;
        }

        let unsupported_reason = match entry.tool_kind.as_str() {
            "delete" | "edit" => Some(TurnUndoReason::MissingBeforeSnapshot),
            "move" => Some(TurnUndoReason::UnsupportedOperation),
            _ => None,
        };
        if let Some(reason) = unsupported_reason {
            let mut seen_indices: HashSet<usize> = HashSet::new();
            for loc_path in &entry.location_paths {
                let idx = get_or_add(loc_path, &mut files, &mut index_by_key);
                if seen_indices.insert(idx) {
                    files[idx].ops.push(FileOp::Unsupported { reason });
                }
            }
        }
    }

    files
}

pub(crate) fn collect_turn_file_ops_sync(
    req: &CollectOpsRequest,
) -> FileIoResult<Vec<CollectedFile>> {
    let platform = PlatformKind::parse(&req.platform)?;
    let roots = build_logical_roots(&req.work_root, &req.additional_roots, platform);
    Ok(collect_turn_file_ops_with_roots(
        &roots,
        &req.entries,
        platform,
    ))
}

/// Validates that `relative` stays strictly inside `real_root` without crossing any symlink out of
/// the workspace or targeting a symlink or directory directly.
pub(crate) fn resolve_safe_target(
    real_root: &str,
    relative: &str,
    platform: PlatformKind,
) -> FileIoResult<TargetCheck> {
    let is_windows = platform.is_windows();
    // Recheck the root itself, including when the final file is missing.
    let current_root = canonicalize_strip(real_root, platform)
        .map_err(|err| FileIoError::from_os("realpath", &err))?;
    if path_key(&current_root, is_windows) != path_key(real_root, is_windows) {
        return Ok(TargetCheck::Blocked {
            reason: TurnUndoReason::OutsideWorkspace,
        });
    }
    let segments: Vec<&str> = relative.split('/').collect();
    let mut current = current_root;

    for (i, &segment) in segments.iter().enumerate() {
        let is_last = i + 1 == segments.len();
        let candidate = join_path(&current, segment, is_windows);

        let link_info = match lstat_path(Path::new(&candidate)) {
            Ok(info) => info,
            Err(err) if is_gone_io(&err) => {
                let mut target_path = current;
                for &rem in &segments[i..] {
                    target_path = join_path(&target_path, rem, is_windows);
                }
                return Ok(TargetCheck::Ok {
                    target_path,
                    exists: false,
                    info: None,
                });
            }
            Err(err) => return Err(FileIoError::from_os("lstat", &err)),
        };

        if is_last {
            match link_info.kind {
                EntryKind::Symlink => {
                    return Ok(TargetCheck::Blocked {
                        reason: TurnUndoReason::SymlinkNotAllowed,
                    });
                }
                EntryKind::Directory => {
                    return Ok(TargetCheck::Blocked {
                        reason: TurnUndoReason::DirectoryInWay,
                    });
                }
                EntryKind::Other => {
                    return Ok(TargetCheck::Blocked {
                        reason: TurnUndoReason::UnsupportedOperation,
                    });
                }
                EntryKind::File => {}
            }
            let real_target = canonicalize_strip(&candidate, platform)
                .map_err(|err| FileIoError::from_os("realpath", &err))?;
            if !within_paths(real_root, &real_target, platform)
                || has_git_segment_below_root(real_root, &real_target, platform)
            {
                return Ok(TargetCheck::Blocked {
                    reason: TurnUndoReason::OutsideWorkspace,
                });
            }
            return Ok(TargetCheck::Ok {
                target_path: real_target,
                exists: true,
                info: Some(link_info),
            });
        }

        // Intermediate segment must resolve to a directory strictly inside real_root.
        let real_segment = match canonicalize_strip(&candidate, platform) {
            Ok(real) => real,
            Err(err) if is_gone_io(&err) => {
                // Broken symlink in path.
                return Ok(TargetCheck::Blocked {
                    reason: TurnUndoReason::SymlinkNotAllowed,
                });
            }
            Err(err) => return Err(FileIoError::from_os("realpath", &err)),
        };
        if !within_paths(real_root, &real_segment, platform)
            || has_git_segment_below_root(real_root, &real_segment, platform)
        {
            return Ok(TargetCheck::Blocked {
                reason: TurnUndoReason::OutsideWorkspace,
            });
        }
        let seg_stat = stat_path(Path::new(&real_segment))
            .map_err(|err| FileIoError::from_os("stat", &err))?;
        if seg_stat.kind != EntryKind::Directory {
            return Ok(TargetCheck::Blocked {
                reason: TurnUndoReason::DirectoryInWay,
            });
        }
        current = real_segment;
    }

    Ok(TargetCheck::Blocked {
        reason: TurnUndoReason::OutsideWorkspace,
    })
}

pub(crate) fn read_disk_snapshot(
    target_path: &str,
    exists: bool,
    info: Option<EntryMetadata>,
    digest_path: &str,
    root_path: Option<&str>,
    max_bytes: u64,
) -> FileIoResult<DiskSnapshot> {
    let Some(info) = info.filter(|_| exists) else {
        return Ok(DiskSnapshot {
            digest: TurnUndoFileDigest {
                path: digest_path.to_owned(),
                root_path: root_path.map(str::to_owned),
                exists: false,
                sha256: None,
                size: None,
            },
            exists: false,
            text_lf: None,
            eol: LineEnding::Lf,
            raw_bytes: None,
            mode: None,
            nlink: None,
            read_error: None,
        });
    };

    if info.size > max_bytes {
        return Ok(DiskSnapshot {
            digest: TurnUndoFileDigest {
                path: digest_path.to_owned(),
                root_path: root_path.map(str::to_owned),
                exists: true,
                sha256: None,
                size: Some(info.size),
            },
            exists: true,
            text_lf: None,
            eol: LineEnding::Lf,
            raw_bytes: None,
            mode: Some(info.mode),
            nlink: info.nlink,
            read_error: Some(TurnUndoReason::TooLarge),
        });
    }

    let file = open_resolved_file(Path::new(target_path), false)
        .map_err(|err| FileIoError::from_os("open", &err))?;
    let meta = fstat_file(&file).map_err(|err| FileIoError::from_os("fstat", &err))?;
    if meta.kind != EntryKind::File {
        return Err(FileIoError::internal(format!(
            "Unsafe undo target (not_file): {digest_path}"
        )));
    }
    let effective_mode = meta.mode;
    let effective_nlink = meta.nlink.or(info.nlink);

    if meta.size > max_bytes {
        return Ok(DiskSnapshot {
            digest: TurnUndoFileDigest {
                path: digest_path.to_owned(),
                root_path: root_path.map(str::to_owned),
                exists: true,
                sha256: None,
                size: Some(meta.size),
            },
            exists: true,
            text_lf: None,
            eol: LineEnding::Lf,
            raw_bytes: None,
            mode: Some(effective_mode),
            nlink: effective_nlink,
            read_error: Some(TurnUndoReason::TooLarge),
        });
    }

    let want = usize::try_from(meta.size)
        .map_err(|_| FileIoError::internal("file size exceeds address space"))?;
    let mut bytes =
        read_bytes_at(&file, 0, want).map_err(|err| FileIoError::from_os("read", &err))?;

    // Guard against concurrent growth during read so we never hash a truncated prefix.
    let probe = read_bytes_at(&file, bytes.len() as u64, 1)
        .map_err(|err| FileIoError::from_os("read", &err))?;
    if !probe.is_empty() {
        let remaining = max_bytes.saturating_sub(bytes.len() as u64);
        let max_extra = usize::try_from(remaining.saturating_add(1))
            .map_err(|_| FileIoError::internal("file size exceeds address space"))?;
        let rest = read_bytes_at(&file, bytes.len() as u64, max_extra)
            .map_err(|err| FileIoError::from_os("read", &err))?;
        if (bytes.len() as u64).saturating_add(rest.len() as u64) > max_bytes {
            let latest_size = fstat_file(&file)
                .map(|m| m.size)
                .unwrap_or(meta.size)
                .max((bytes.len() + rest.len()) as u64);
            return Ok(DiskSnapshot {
                digest: TurnUndoFileDigest {
                    path: digest_path.to_owned(),
                    root_path: root_path.map(str::to_owned),
                    exists: true,
                    sha256: None,
                    size: Some(latest_size),
                },
                exists: true,
                text_lf: None,
                eol: LineEnding::Lf,
                raw_bytes: None,
                mode: Some(effective_mode),
                nlink: effective_nlink,
                read_error: Some(TurnUndoReason::TooLarge),
            });
        }
        bytes.extend_from_slice(&rest);
    }

    let digest = TurnUndoFileDigest {
        path: digest_path.to_owned(),
        root_path: root_path.map(str::to_owned),
        exists: true,
        sha256: Some(sha256_hex(&bytes)),
        size: Some(bytes.len() as u64),
    };

    if is_binary(&bytes) {
        return Ok(DiskSnapshot {
            digest,
            exists: true,
            text_lf: None,
            eol: LineEnding::Lf,
            raw_bytes: Some(bytes),
            mode: Some(effective_mode),
            nlink: effective_nlink,
            read_error: Some(TurnUndoReason::BinaryOrUnreadable),
        });
    }

    let decoded = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(_) => {
            return Ok(DiskSnapshot {
                digest,
                exists: true,
                text_lf: None,
                eol: LineEnding::Lf,
                raw_bytes: Some(bytes),
                mode: Some(effective_mode),
                nlink: effective_nlink,
                read_error: Some(TurnUndoReason::BinaryOrUnreadable),
            });
        }
    };

    let eol = detect_line_ending(decoded);
    let text_lf = to_lf(decoded);
    Ok(DiskSnapshot {
        digest,
        exists: true,
        text_lf: Some(text_lf),
        eol,
        raw_bytes: Some(bytes),
        mode: Some(effective_mode),
        nlink: effective_nlink,
        read_error: None,
    })
}

fn digest_key(digest: &TurnUndoFileDigest) -> String {
    match digest.root_path.as_deref() {
        Some(root) if !root.is_empty() => format!("{root}\0{}", digest.path),
        _ => digest.path.clone(),
    }
}

fn cmp_utf16(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

pub(crate) fn combined_fingerprint(digests: &[TurnUndoFileDigest]) -> FileIoResult<String> {
    let mut sorted: Vec<&TurnUndoFileDigest> = digests.iter().collect();
    sorted.sort_by(|a, b| cmp_utf16(&digest_key(a), &digest_key(b)));
    let json = serde_json::to_string(&sorted)
        .map_err(|_| FileIoError::internal("Could not encode turn undo fingerprint"))?;
    Ok(sha256_hex(json.as_bytes()))
}

pub(crate) fn diff_file_digests(
    expected: &[TurnUndoFileDigest],
    actual: &[TurnUndoFileDigest],
) -> Vec<String> {
    let expected_map: HashMap<String, &TurnUndoFileDigest> =
        expected.iter().map(|d| (digest_key(d), d)).collect();
    let actual_map: HashMap<String, &TurnUndoFileDigest> =
        actual.iter().map(|d| (digest_key(d), d)).collect();

    let mut all_keys: HashSet<&str> = HashSet::with_capacity(expected_map.len() + actual_map.len());
    for key in expected_map.keys() {
        all_keys.insert(key.as_str());
    }
    for key in actual_map.keys() {
        all_keys.insert(key.as_str());
    }

    let mut changed: Vec<String> = Vec::new();
    for key in all_keys {
        let exp = expected_map.get(key).copied();
        let act = actual_map.get(key).copied();
        let differs = match (exp, act) {
            (Some(a), Some(b)) => a.exists != b.exists || a.sha256 != b.sha256 || a.size != b.size,
            _ => true,
        };
        if differs {
            let path = act
                .or(exp)
                .expect("key came from one of the maps")
                .path
                .clone();
            changed.push(path);
        }
    }
    changed.sort_by(|a, b| cmp_utf16(a, b));
    changed
}

pub(crate) fn same_file_digest(a: &TurnUndoFileDigest, b: &TurnUndoFileDigest) -> bool {
    a.exists == b.exists && a.sha256 == b.sha256 && a.size == b.size
}

pub(crate) fn parse_max_bytes(raw: Option<f64>) -> FileIoResult<u64> {
    match raw {
        Some(value) => parse_limit(value),
        None => Ok(DEFAULT_MAX_BYTES),
    }
}

pub(crate) fn build_plan_sync(req: &PlanRequest) -> FileIoResult<InternalPlan> {
    let platform = PlatformKind::parse(&req.platform)?;
    let max_bytes = parse_max_bytes(req.max_bytes)?;
    let roots = build_logical_roots(&req.work_root, &req.additional_roots, platform);
    let multi_root = roots.len() > 1;

    let primary_real_root = canonicalize_strip(&req.work_root, platform)
        .map_err(|err| FileIoError::from_os("realpath", &err))?;
    let mut real_roots: HashMap<String, Option<String>> = HashMap::with_capacity(roots.len());
    if let Some(primary) = roots.first() {
        real_roots.insert(primary.key.clone(), Some(primary_real_root));
    }
    for root in roots.iter().skip(1) {
        real_roots.insert(
            root.key.clone(),
            canonicalize_strip(&root.resolved, platform).ok(),
        );
    }

    let collected = collect_turn_file_ops_with_roots(&roots, &req.entries, platform);

    let mut file_digests: Vec<TurnUndoFileDigest> = Vec::with_capacity(collected.len());
    let mut affected_files: Vec<TurnUndoFilePreview> = Vec::with_capacity(collected.len());
    let mut conflicts: Vec<TurnUndoConflict> = Vec::new();
    let mut writes: Vec<PlannedWrite> = Vec::new();
    let mut root_stats: Vec<TurnUndoRootSummary> = Vec::new();
    let mut root_stat_indices: HashMap<String, usize> = HashMap::new();

    let mut record_root_stat = |root: &LogicalRoot, has_conflict: bool| {
        if !multi_root {
            return;
        }
        let idx = if let Some(&idx) = root_stat_indices.get(&root.key) {
            idx
        } else {
            let idx = root_stats.len();
            root_stat_indices.insert(root.key.clone(), idx);
            root_stats.push(TurnUndoRootSummary {
                root_path: root.logical.clone(),
                root_name: root.name.clone(),
                file_count: 0,
                conflict_count: 0,
            });
            idx
        };
        root_stats[idx].file_count += 1;
        if has_conflict {
            root_stats[idx].conflict_count += 1;
        }
    };

    for item in collected {
        let Some(root) = item.root.as_ref().filter(|_| item.path_valid) else {
            let reason = item.path_reason.unwrap_or(TurnUndoReason::OutsideWorkspace);
            file_digests.push(TurnUndoFileDigest {
                path: item.path.clone(),
                root_path: None,
                exists: false,
                sha256: None,
                size: None,
            });
            affected_files.push(TurnUndoFilePreview {
                path: item.path.clone(),
                display_path: item.display_path,
                root_path: None,
                root_name: None,
                root_relative_path: None,
                action: infer_action(&item.ops),
                status: TurnUndoFileStatus::Unsupported,
                reason: Some(reason),
                before_text: None,
                after_text: None,
                edit_count: item.ops.len(),
            });
            conflicts.push(TurnUndoConflict {
                path: item.path,
                reason,
                root_path: None,
                root_name: None,
            });
            continue;
        };

        let root_path_opt = multi_root.then(|| root.logical.clone());
        let root_name_opt = multi_root.then(|| root.name.clone());
        let root_rel_opt = multi_root.then(|| item.root_relative_path.clone());

        let matched_real_root = real_roots
            .get(&root.key)
            .and_then(|v| v.as_deref())
            .map(str::to_owned);
        let Some(matched_real_root) = matched_real_root else {
            file_digests.push(TurnUndoFileDigest {
                path: item.path.clone(),
                root_path: root_path_opt.clone(),
                exists: false,
                sha256: None,
                size: None,
            });
            affected_files.push(TurnUndoFilePreview {
                path: item.path.clone(),
                display_path: item.display_path,
                root_path: root_path_opt.clone(),
                root_name: root_name_opt.clone(),
                root_relative_path: root_rel_opt,
                action: infer_action(&item.ops),
                status: TurnUndoFileStatus::Conflict,
                reason: Some(TurnUndoReason::FileMissing),
                before_text: None,
                after_text: None,
                edit_count: item.ops.len(),
            });
            conflicts.push(TurnUndoConflict {
                path: item.path,
                reason: TurnUndoReason::FileMissing,
                root_path: root_path_opt,
                root_name: root_name_opt,
            });
            record_root_stat(root, true);
            continue;
        };

        let checked = resolve_safe_target(&matched_real_root, &item.root_relative_path, platform)?;
        let (target_path, target_exists, target_info) = match checked {
            TargetCheck::Ok {
                target_path,
                exists,
                info,
            } => (target_path, exists, info),
            TargetCheck::Blocked { reason } => {
                file_digests.push(TurnUndoFileDigest {
                    path: item.path.clone(),
                    root_path: root_path_opt.clone(),
                    exists: false,
                    sha256: None,
                    size: None,
                });
                let status = if reason == TurnUndoReason::DirectoryInWay {
                    TurnUndoFileStatus::Conflict
                } else {
                    TurnUndoFileStatus::Unsupported
                };
                affected_files.push(TurnUndoFilePreview {
                    path: item.path.clone(),
                    display_path: item.display_path,
                    root_path: root_path_opt.clone(),
                    root_name: root_name_opt.clone(),
                    root_relative_path: root_rel_opt,
                    action: infer_action(&item.ops),
                    status,
                    reason: Some(reason),
                    before_text: None,
                    after_text: None,
                    edit_count: item.ops.len(),
                });
                conflicts.push(TurnUndoConflict {
                    path: item.path,
                    reason,
                    root_path: root_path_opt,
                    root_name: root_name_opt,
                });
                record_root_stat(root, true);
                continue;
            }
        };

        let disk = read_disk_snapshot(
            &target_path,
            target_exists,
            target_info,
            &item.path,
            root_path_opt.as_deref(),
            max_bytes,
        )?;
        file_digests.push(disk.digest.clone());

        if let Some(read_error) = disk.read_error {
            affected_files.push(TurnUndoFilePreview {
                path: item.path.clone(),
                display_path: item.display_path,
                root_path: root_path_opt.clone(),
                root_name: root_name_opt.clone(),
                root_relative_path: root_rel_opt,
                action: infer_action(&item.ops),
                status: TurnUndoFileStatus::Unsupported,
                reason: Some(read_error),
                before_text: None,
                after_text: None,
                edit_count: item.ops.len(),
            });
            conflicts.push(TurnUndoConflict {
                path: item.path,
                reason: read_error,
                root_path: root_path_opt,
                root_name: root_name_opt,
            });
            record_root_stat(root, true);
            continue;
        }

        let disk_state = DiskState {
            exists: disk.exists,
            text: disk.text_lf.clone(),
        };
        let reversed = reverse_file_ops(&disk_state, &item.ops);
        match reversed {
            ReverseFileResult::Err {
                action,
                status,
                reason,
            } => {
                affected_files.push(TurnUndoFilePreview {
                    path: item.path.clone(),
                    display_path: item.display_path,
                    root_path: root_path_opt.clone(),
                    root_name: root_name_opt.clone(),
                    root_relative_path: root_rel_opt,
                    action,
                    status: status.into(),
                    reason: Some(reason),
                    before_text: disk.text_lf,
                    after_text: None,
                    edit_count: item.ops.len(),
                });
                conflicts.push(TurnUndoConflict {
                    path: item.path,
                    reason,
                    root_path: root_path_opt,
                    root_name: root_name_opt,
                });
                record_root_stat(root, true);
            }
            ReverseFileResult::Ok {
                action,
                after_exists,
                after_text,
            } => {
                let noop =
                    disk.exists == after_exists && (!disk.exists || disk.text_lf == after_text);
                let write_bytes = if after_exists {
                    after_text
                        .as_deref()
                        .map(|text| apply_line_ending(text, disk.eol).into_bytes())
                } else {
                    None
                };

                affected_files.push(TurnUndoFilePreview {
                    path: item.path.clone(),
                    display_path: item.display_path,
                    root_path: root_path_opt.clone(),
                    root_name: root_name_opt.clone(),
                    root_relative_path: root_rel_opt,
                    action,
                    status: TurnUndoFileStatus::Ready,
                    reason: None,
                    before_text: disk.text_lf,
                    after_text,
                    edit_count: item.ops.len(),
                });
                record_root_stat(root, false);

                writes.push(PlannedWrite {
                    relative: item.path,
                    root_relative: item.root_relative_path,
                    real_root: matched_real_root,
                    root_path: root_path_opt,
                    root_name: root_name_opt,
                    action,
                    noop,
                    original_digest: disk.digest,
                    original_bytes: disk.raw_bytes,
                    original_mode: disk.mode,
                    original_nlink: disk.nlink,
                    write_bytes,
                });
            }
        }
    }

    let fingerprint = combined_fingerprint(&file_digests)?;
    let can_apply = !req.already_undone && !affected_files.is_empty() && conflicts.is_empty();
    let roots_opt = (multi_root && !root_stats.is_empty()).then_some(root_stats);

    Ok(InternalPlan {
        multi_root,
        preview: TurnUndoPreview {
            fingerprint,
            file_digests,
            affected_files,
            conflicts,
            roots: roots_opt,
            can_apply,
            already_undone: req.already_undone,
        },
        writes,
    })
}
