//! Turn undo reverse-application kernel, safe disk snapshots, planning,
//! fingerprinting, atomic/in-place filesystem apply, and conditional rollback.

mod apply;
mod plan;

pub use apply::{
    NativeTurnUndoSession, turn_undo_apply, turn_undo_collect_ops, turn_undo_diff_digests,
    turn_undo_open_apply, turn_undo_preview,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diff::{
    DiffHunk, DiffLineOp, DiffLineOpType, ReverseHunksErrorReason, ReverseHunksResult,
    apply_reverse_hunks, diff_lines_myers,
};

const HUNK_CONTEXT_LINES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnUndoAction {
    Revert,
    Delete,
    Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnUndoFailureStatus {
    Conflict,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnUndoReason {
    ContentMismatch,
    AmbiguousMatch,
    ModifiedAfterTurn,
    FileMissing,
    FileAlreadyExists,
    MissingBeforeSnapshot,
    ReplaceAllUnsupported,
    BinaryOrUnreadable,
    OutsideWorkspace,
    SymlinkNotAllowed,
    DirectoryInWay,
    TooLarge,
    UnsupportedOperation,
}

impl TurnUndoReason {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::ContentMismatch => "content_mismatch",
            Self::AmbiguousMatch => "ambiguous_match",
            Self::ModifiedAfterTurn => "modified_after_turn",
            Self::FileMissing => "file_missing",
            Self::FileAlreadyExists => "file_already_exists",
            Self::MissingBeforeSnapshot => "missing_before_snapshot",
            Self::ReplaceAllUnsupported => "replace_all_unsupported",
            Self::BinaryOrUnreadable => "binary_or_unreadable",
            Self::OutsideWorkspace => "outside_workspace",
            Self::SymlinkNotAllowed => "symlink_not_allowed",
            Self::DirectoryInWay => "directory_in_way",
            Self::TooLarge => "too_large",
            Self::UnsupportedOperation => "unsupported_operation",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskState {
    pub exists: bool,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum FileOp {
    #[serde(rename_all = "camelCase")]
    Create { new_text: String },
    #[serde(rename_all = "camelCase")]
    Delete { old_text: Option<String> },
    #[serde(rename_all = "camelCase")]
    Edit {
        old_text: String,
        new_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hunks: Option<Vec<DiffHunk>>,
    },
    #[serde(rename_all = "camelCase")]
    Unsupported { reason: TurnUndoReason },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReverseFileResult {
    Ok {
        action: TurnUndoAction,
        after_exists: bool,
        after_text: Option<String>,
    },
    Err {
        action: TurnUndoAction,
        status: TurnUndoFailureStatus,
        reason: TurnUndoReason,
    },
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum ReverseFileWire {
    #[serde(rename_all = "camelCase")]
    Ok {
        ok: bool,
        action: TurnUndoAction,
        after_exists: bool,
        after_text: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Err {
        ok: bool,
        action: TurnUndoAction,
        status: TurnUndoFailureStatus,
        reason: TurnUndoReason,
    },
}

impl From<ReverseFileResult> for ReverseFileWire {
    fn from(value: ReverseFileResult) -> Self {
        match value {
            ReverseFileResult::Ok {
                action,
                after_exists,
                after_text,
            } => Self::Ok {
                ok: true,
                action,
                after_exists,
                after_text,
            },
            ReverseFileResult::Err {
                action,
                status,
                reason,
            } => Self::Err {
                ok: false,
                action,
                status,
                reason,
            },
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReverseFileInput {
    disk: DiskState,
    ops: Vec<FileOp>,
}

/// Dispatch entrypoint for native `undo.*` operations.
pub fn run(op: &str, input: Value) -> Result<Value, String> {
    match op {
        "undo.reverseFile" => {
            let req: ReverseFileInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid input for undo.reverseFile: {err}"))?;
            let result = reverse_file_ops(&req.disk, &req.ops);
            serde_json::to_value(ReverseFileWire::from(result)).map_err(|err| err.to_string())
        }
        _ => Err(format!("unknown undo operation: {op}")),
    }
}

fn is_line_bounded(text: &str, index: usize, len: usize) -> bool {
    let bytes = text.as_bytes();
    let before_ok = index == 0 || bytes[index - 1] == b'\n';
    let end = index + len;
    let after_ok = end == bytes.len() || bytes[end] == b'\n';
    before_ok && after_ok
}

fn replace_at(current_text: &str, at: usize, new_len: usize, old_text: &str) -> String {
    let mut out = String::with_capacity(current_text.len() - new_len + old_text.len());
    out.push_str(&current_text[..at]);
    out.push_str(old_text);
    out.push_str(&current_text[at + new_len..]);
    out
}

struct LineHunk<'a> {
    old_lines: Vec<&'a str>,
    new_lines: Vec<&'a str>,
    at_start: bool,
    at_end: bool,
}

fn build_context_hunks(ops: &[DiffLineOp]) -> Option<Vec<LineHunk<'_>>> {
    let equal_count = ops
        .iter()
        .filter(|op| op.kind == DiffLineOpType::Equal)
        .count();
    if equal_count == 0 {
        return None;
    }

    let mut change_indices = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        if op.kind != DiffLineOpType::Equal {
            change_indices.push(i);
        }
    }
    if change_indices.is_empty() {
        return Some(Vec::new());
    }

    // Group changes separated by <= 2 * HUNK_CONTEXT_LINES equal lines into single hunks.
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let last_op = ops.len() - 1;
    for idx in change_indices {
        let h_start = idx.saturating_sub(HUNK_CONTEXT_LINES);
        let h_end = idx.saturating_add(HUNK_CONTEXT_LINES).min(last_op);
        if let Some(prev) = ranges.last_mut()
            && h_start <= prev.1.saturating_add(1)
        {
            prev.1 = prev.1.max(h_end);
        } else {
            ranges.push((h_start, h_end));
        }
    }

    let mut hunks = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let mut old_lines = Vec::new();
        let mut new_lines = Vec::new();
        let mut context_count = 0usize;
        for op in &ops[start..=end] {
            match op.kind {
                DiffLineOpType::Equal => {
                    old_lines.push(op.line.as_str());
                    new_lines.push(op.line.as_str());
                    context_count += 1;
                }
                DiffLineOpType::Delete => {
                    old_lines.push(op.line.as_str());
                }
                DiffLineOpType::Insert => {
                    new_lines.push(op.line.as_str());
                }
            }
        }
        if context_count == 0 || new_lines.is_empty() {
            return None;
        }
        hunks.push(LineHunk {
            old_lines,
            new_lines,
            at_start: start == 0,
            at_end: end == last_op,
        });
    }
    Some(hunks)
}

fn find_line_sequence_matches(
    haystack: &[&str],
    needle: &[&str],
    at_start: bool,
    at_end: bool,
) -> Vec<usize> {
    let len = needle.len();
    if len == 0 || len > haystack.len() {
        return Vec::new();
    }

    let matches_at = |start: usize| -> bool { haystack[start..start + len] == *needle };

    if at_start && at_end {
        return if len == haystack.len() && matches_at(0) {
            vec![0]
        } else {
            Vec::new()
        };
    }
    if at_start {
        return if matches_at(0) { vec![0] } else { Vec::new() };
    }
    if at_end {
        let start = haystack.len() - len;
        return if matches_at(start) {
            vec![start]
        } else {
            Vec::new()
        };
    }

    let mut matches = Vec::with_capacity(2);
    let max_start = haystack.len() - len;
    for start in 0..=max_start {
        if matches_at(start) {
            matches.push(start);
            if matches.len() >= 2 {
                break;
            }
        }
    }
    matches
}

enum ReverseStepResult {
    Ok(String),
    Err(TurnUndoReason),
}

/// Attempts a strict, context-anchored reverse line patch when an edit's full `new_text` does not
/// match verbatim because later edits modified unrelated lines elsewhere in the file.
fn reverse_line_hunks(current_text: &str, old_text: &str, new_text: &str) -> ReverseStepResult {
    let old_lines: Vec<&str> = old_text.split('\n').collect();
    let new_lines: Vec<&str> = new_text.split('\n').collect();
    let Some(ops) = diff_lines_myers(&old_lines, &new_lines, None) else {
        return ReverseStepResult::Err(TurnUndoReason::ContentMismatch);
    };
    let Some(hunks) = build_context_hunks(&ops) else {
        return ReverseStepResult::Err(TurnUndoReason::ContentMismatch);
    };
    if hunks.is_empty() {
        return ReverseStepResult::Err(TurnUndoReason::ContentMismatch);
    }

    let current_lines: Vec<&str> = current_text.split('\n').collect();
    let mut matched: Vec<(usize, usize, &[&str])> = Vec::with_capacity(hunks.len());

    for hunk in &hunks {
        // Only require start/end anchoring when the original diff itself touched the boundary,
        // so unrelated lines added elsewhere still allow clean matching unless boundary anchoring
        // is required due to missing leading/trailing context.
        let leading_context = hunk.at_start && hunk.old_lines.first() != hunk.new_lines.first();
        let trailing_context = hunk.at_end && hunk.old_lines.last() != hunk.new_lines.last();
        let hits = find_line_sequence_matches(
            &current_lines,
            &hunk.new_lines,
            leading_context,
            trailing_context,
        );
        if hits.is_empty() {
            return ReverseStepResult::Err(TurnUndoReason::ContentMismatch);
        }
        if hits.len() > 1 {
            return ReverseStepResult::Err(TurnUndoReason::AmbiguousMatch);
        }
        let start = hits[0];
        let end = start + hunk.new_lines.len();
        if let Some(&(_, prev_end, _)) = matched.last()
            && start < prev_end
        {
            return ReverseStepResult::Err(TurnUndoReason::ContentMismatch);
        }
        matched.push((start, end, hunk.old_lines.as_slice()));
    }

    let mut out: Vec<&str> = Vec::with_capacity(current_lines.len());
    let mut cursor = 0usize;
    for (start, end, old_hunk_lines) in matched {
        out.extend_from_slice(&current_lines[cursor..start]);
        out.extend_from_slice(old_hunk_lines);
        cursor = end;
    }
    out.extend_from_slice(&current_lines[cursor..]);
    ReverseStepResult::Ok(out.join("\n"))
}

/// Reverses a single `old_text -> new_text` edit against `current_text` without guessing.
fn reverse_single_edit(
    current_text: &str,
    old_text: &str,
    new_text: &str,
    hunks: Option<&[DiffHunk]>,
) -> ReverseStepResult {
    if let Some(hunks) = hunks
        && !hunks.is_empty()
    {
        return match apply_reverse_hunks(current_text, hunks) {
            ReverseHunksResult::Ok { text } => ReverseStepResult::Ok(text),
            ReverseHunksResult::Err {
                reason: ReverseHunksErrorReason::ContentMismatch,
            } => ReverseStepResult::Err(TurnUndoReason::ContentMismatch),
            ReverseHunksResult::Err {
                reason: ReverseHunksErrorReason::AmbiguousMatch,
            } => ReverseStepResult::Err(TurnUndoReason::AmbiguousMatch),
        };
    }

    if old_text == new_text {
        return ReverseStepResult::Ok(current_text.to_owned());
    }
    if new_text.is_empty() {
        // Only unambiguous when the entire file was cleared and is still empty.
        if current_text.is_empty() {
            return ReverseStepResult::Ok(old_text.to_owned());
        }
        return ReverseStepResult::Err(TurnUndoReason::AmbiguousMatch);
    }
    if current_text == new_text {
        return ReverseStepResult::Ok(old_text.to_owned());
    }

    if new_text.len() <= current_text.len() {
        let has_newline = new_text.contains('\n');
        let max_from = current_text.len() - new_text.len();
        let mut from = 0usize;
        let mut total_hits = 0usize;
        let mut first_hit = 0usize;
        let mut bounded_hits = 0usize;
        let mut first_bounded = 0usize;

        while from <= max_from {
            let Some(rel) = current_text[from..].find(new_text) else {
                break;
            };
            let found = from + rel;
            if total_hits == 0 {
                first_hit = found;
            }
            total_hits += 1;

            if has_newline {
                if is_line_bounded(current_text, found, new_text.len()) {
                    if bounded_hits == 0 {
                        first_bounded = found;
                    }
                    bounded_hits += 1;
                    if bounded_hits > 1 {
                        return ReverseStepResult::Err(TurnUndoReason::AmbiguousMatch);
                    }
                }
            } else if total_hits > 1 {
                return ReverseStepResult::Err(TurnUndoReason::AmbiguousMatch);
            }

            let step = current_text[found..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
            from = found + step;
        }

        if has_newline && bounded_hits == 1 {
            return ReverseStepResult::Ok(replace_at(
                current_text,
                first_bounded,
                new_text.len(),
                old_text,
            ));
        }
        if total_hits == 1 {
            return ReverseStepResult::Ok(replace_at(
                current_text,
                first_hit,
                new_text.len(),
                old_text,
            ));
        }
        if total_hits > 1 {
            return ReverseStepResult::Err(TurnUndoReason::AmbiguousMatch);
        }
    }

    // Exact replacement did not match; try strict context-anchored line hunks for partial-file
    // edits or whole-file writes where unrelated lines changed later.
    reverse_line_hunks(current_text, old_text, new_text)
}

pub(crate) fn infer_action(ops: &[FileOp]) -> TurnUndoAction {
    let first = ops.first();
    let last = ops.last();
    if matches!(first, Some(FileOp::Create { .. })) && !matches!(last, Some(FileOp::Delete { .. }))
    {
        return TurnUndoAction::Delete;
    }
    if matches!(last, Some(FileOp::Delete { .. })) && !matches!(first, Some(FileOp::Create { .. }))
    {
        return TurnUndoAction::Restore;
    }
    TurnUndoAction::Revert
}

/// Reverses all operations for one file in reverse chronological order against its disk state.
pub fn reverse_file_ops(disk: &DiskState, ops: &[FileOp]) -> ReverseFileResult {
    let fallback_action = infer_action(ops);

    // Permanent unsupported ops block reversal even if disk content also diverged after the turn.
    for op in ops.iter().rev() {
        if let FileOp::Unsupported { reason } = op {
            return ReverseFileResult::Err {
                action: fallback_action,
                status: TurnUndoFailureStatus::Unsupported,
                reason: *reason,
            };
        }
    }

    let mut exists = disk.exists;
    let mut text = disk.text.clone();

    for op in ops.iter().rev() {
        match op {
            FileOp::Unsupported { reason } => {
                return ReverseFileResult::Err {
                    action: fallback_action,
                    status: TurnUndoFailureStatus::Unsupported,
                    reason: *reason,
                };
            }
            FileOp::Create { new_text } => {
                if !exists || text.is_none() {
                    return ReverseFileResult::Err {
                        action: TurnUndoAction::Delete,
                        status: TurnUndoFailureStatus::Conflict,
                        reason: TurnUndoReason::FileMissing,
                    };
                }
                if text.as_deref() != Some(new_text.as_str()) {
                    return ReverseFileResult::Err {
                        action: TurnUndoAction::Delete,
                        status: TurnUndoFailureStatus::Conflict,
                        reason: TurnUndoReason::ModifiedAfterTurn,
                    };
                }
                exists = false;
                text = None;
            }
            FileOp::Delete { old_text } => {
                let Some(snapshot) = old_text else {
                    return ReverseFileResult::Err {
                        action: TurnUndoAction::Restore,
                        status: TurnUndoFailureStatus::Unsupported,
                        reason: TurnUndoReason::MissingBeforeSnapshot,
                    };
                };
                if exists {
                    return ReverseFileResult::Err {
                        action: TurnUndoAction::Restore,
                        status: TurnUndoFailureStatus::Conflict,
                        reason: TurnUndoReason::FileAlreadyExists,
                    };
                }
                exists = true;
                text = Some(snapshot.clone());
            }
            FileOp::Edit {
                old_text,
                new_text,
                hunks,
            } => {
                let structured_hunks = hunks.as_deref().filter(|h| !h.is_empty());
                let is_noop = match structured_hunks {
                    Some(h) => h.iter().all(|hunk| hunk.old_text == hunk.new_text),
                    None => old_text == new_text,
                };
                if is_noop {
                    continue;
                }
                let current_text = if exists { text.as_deref() } else { None };
                let Some(current_text) = current_text else {
                    return ReverseFileResult::Err {
                        action: fallback_action,
                        status: TurnUndoFailureStatus::Conflict,
                        reason: TurnUndoReason::FileMissing,
                    };
                };
                match reverse_single_edit(current_text, old_text, new_text, structured_hunks) {
                    ReverseStepResult::Ok(next_text) => {
                        text = Some(next_text);
                    }
                    ReverseStepResult::Err(reason) => {
                        return ReverseFileResult::Err {
                            action: fallback_action,
                            status: TurnUndoFailureStatus::Conflict,
                            reason,
                        };
                    }
                }
            }
        }
    }

    let action = if disk.exists && !exists {
        TurnUndoAction::Delete
    } else if !disk.exists && exists {
        TurnUndoAction::Restore
    } else {
        TurnUndoAction::Revert
    };

    ReverseFileResult::Ok {
        action,
        after_exists: exists,
        after_text: text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reverses_multi_op_chains_including_create_delete_and_noop() {
        // create -> edit -> edit reverses to file deletion
        let created_then_edited = reverse_file_ops(
            &DiskState {
                exists: true,
                text: Some("v3\n".to_owned()),
            },
            &[
                FileOp::Create {
                    new_text: "v1\n".to_owned(),
                },
                FileOp::Edit {
                    old_text: "v1".to_owned(),
                    new_text: "v2".to_owned(),
                    hunks: None,
                },
                FileOp::Edit {
                    old_text: "v2".to_owned(),
                    new_text: "v3".to_owned(),
                    hunks: None,
                },
            ],
        );
        assert_eq!(
            created_then_edited,
            ReverseFileResult::Ok {
                action: TurnUndoAction::Delete,
                after_exists: false,
                after_text: None,
            }
        );

        // create -> delete in same turn reverses to a non-existent revert no-op
        let create_then_delete = reverse_file_ops(
            &DiskState {
                exists: false,
                text: None,
            },
            &[
                FileOp::Create {
                    new_text: "temp\n".to_owned(),
                },
                FileOp::Delete {
                    old_text: Some("temp\n".to_owned()),
                },
            ],
        );
        assert_eq!(
            create_then_delete,
            ReverseFileResult::Ok {
                action: TurnUndoAction::Revert,
                after_exists: false,
                after_text: None,
            }
        );

        // delete -> edit noop on missing file restores cleanly
        let delete_and_noop = reverse_file_ops(
            &DiskState {
                exists: false,
                text: None,
            },
            &[
                FileOp::Delete {
                    old_text: Some("original\n".to_owned()),
                },
                FileOp::Edit {
                    old_text: "same".to_owned(),
                    new_text: "same".to_owned(),
                    hunks: None,
                },
            ],
        );
        assert_eq!(
            delete_and_noop,
            ReverseFileResult::Ok {
                action: TurnUndoAction::Restore,
                after_exists: true,
                after_text: Some("original\n".to_owned()),
            }
        );
    }

    #[test]
    fn unsupported_ops_take_precedence_and_conflicts_match_reasons() {
        // Unsupported op wins over diverged disk content; last unsupported reason wins.
        let blocked = reverse_file_ops(
            &DiskState {
                exists: true,
                text: Some("diverged".to_owned()),
            },
            &[
                FileOp::Unsupported {
                    reason: TurnUndoReason::MissingBeforeSnapshot,
                },
                FileOp::Edit {
                    old_text: "a".to_owned(),
                    new_text: "b".to_owned(),
                    hunks: None,
                },
                FileOp::Unsupported {
                    reason: TurnUndoReason::ReplaceAllUnsupported,
                },
            ],
        );
        assert_eq!(
            blocked,
            ReverseFileResult::Err {
                action: TurnUndoAction::Revert,
                status: TurnUndoFailureStatus::Unsupported,
                reason: TurnUndoReason::ReplaceAllUnsupported,
            }
        );

        assert_eq!(
            reverse_file_ops(
                &DiskState {
                    exists: true,
                    text: Some("modified".to_owned()),
                },
                &[FileOp::Create {
                    new_text: "initial".to_owned(),
                }],
            ),
            ReverseFileResult::Err {
                action: TurnUndoAction::Delete,
                status: TurnUndoFailureStatus::Conflict,
                reason: TurnUndoReason::ModifiedAfterTurn,
            }
        );

        assert_eq!(
            reverse_file_ops(
                &DiskState {
                    exists: false,
                    text: None,
                },
                &[FileOp::Delete { old_text: None }],
            ),
            ReverseFileResult::Err {
                action: TurnUndoAction::Restore,
                status: TurnUndoFailureStatus::Unsupported,
                reason: TurnUndoReason::MissingBeforeSnapshot,
            }
        );

        assert_eq!(
            reverse_file_ops(
                &DiskState {
                    exists: true,
                    text: Some("recreated".to_owned()),
                },
                &[FileOp::Delete {
                    old_text: Some("old".to_owned()),
                }],
            ),
            ReverseFileResult::Err {
                action: TurnUndoAction::Restore,
                status: TurnUndoFailureStatus::Conflict,
                reason: TurnUndoReason::FileAlreadyExists,
            }
        );
    }

    #[test]
    fn whole_file_line_hunk_fallback_and_boundary_anchoring() {
        let before = "L1\nL2\nL3\nL4\nL5\nL6\nL7\nL8\nL9\nL10\n";
        let after_turn1 = "L1\nL2-turn1\nL3\nL4\nL5\nL6\nL7\nL8\nL9\nL10\n";
        let after_turn2 = "L1\nL2-turn1\nL3\nL4\nL5\nL6\nL7\nL8\nL9\nL10-turn2\n";

        let res = reverse_file_ops(
            &DiskState {
                exists: true,
                text: Some(after_turn2.to_owned()),
            },
            &[FileOp::Edit {
                old_text: before.to_owned(),
                new_text: after_turn1.to_owned(),
                hunks: None,
            }],
        );
        assert_eq!(
            res,
            ReverseFileResult::Ok {
                action: TurnUndoAction::Revert,
                after_exists: true,
                after_text: Some("L1\nL2\nL3\nL4\nL5\nL6\nL7\nL8\nL9\nL10-turn2\n".to_owned()),
            }
        );

        // A unique, verbatim block still matches after an unrelated prefix was added.
        let start_before = "L1\nL2\nL3\nL4\nL5\n";
        let start_after = "L1-new\nL2\nL3\nL4\nL5\n";
        let start_shifted = "L0\nL1-new\nL2\nL3\nL4\nL5\n";
        let ops = [FileOp::Edit {
            old_text: start_before.to_owned(),
            new_text: start_after.to_owned(),
            hunks: None,
        }];
        assert_eq!(
            reverse_file_ops(
                &DiskState {
                    exists: true,
                    text: Some(start_shifted.to_owned())
                },
                &ops
            ),
            ReverseFileResult::Ok {
                action: TurnUndoAction::Revert,
                after_exists: true,
                after_text: Some("L0\nL1\nL2\nL3\nL4\nL5\n".to_owned()),
            }
        );

        // An unrelated trailing change rules out exact replacement. The fallback
        // hunk touches line one and cannot safely match below the new prefix.
        let boundary_err = reverse_file_ops(
            &DiskState {
                exists: true,
                text: Some(start_shifted.replace("L5", "L5-later")),
            },
            &ops,
        );
        assert_eq!(
            boundary_err,
            ReverseFileResult::Err {
                action: TurnUndoAction::Revert,
                status: TurnUndoFailureStatus::Conflict,
                reason: TurnUndoReason::ContentMismatch,
            }
        );
    }

    #[test]
    fn line_bounded_disambiguation_and_ambiguity_rejection() {
        // Multi-line edit prefers the sole line-bounded match over embedded substring matches.
        let disk = "prefix a\nb suffix\na\nb\n";
        let disambiguated = reverse_file_ops(
            &DiskState {
                exists: true,
                text: Some(disk.to_owned()),
            },
            &[FileOp::Edit {
                old_text: "A\nB".to_owned(),
                new_text: "a\nb".to_owned(),
                hunks: None,
            }],
        );
        assert_eq!(
            disambiguated,
            ReverseFileResult::Ok {
                action: TurnUndoAction::Revert,
                after_exists: true,
                after_text: Some("prefix a\nb suffix\nA\nB\n".to_owned()),
            }
        );

        // Overlapping UTF-8 / emoji occurrences are detected as ambiguous.
        let overlapping = reverse_file_ops(
            &DiskState {
                exists: true,
                text: Some("\u{1F600}\u{1F600}\u{1F600}".to_owned()),
            },
            &[FileOp::Edit {
                old_text: "x".to_owned(),
                new_text: "\u{1F600}\u{1F600}".to_owned(),
                hunks: None,
            }],
        );
        assert_eq!(
            overlapping,
            ReverseFileResult::Err {
                action: TurnUndoAction::Revert,
                status: TurnUndoFailureStatus::Conflict,
                reason: TurnUndoReason::AmbiguousMatch,
            }
        );

        // Empty newText is only unambiguous when disk file is empty.
        assert_eq!(
            reverse_file_ops(
                &DiskState {
                    exists: true,
                    text: Some("non-empty".to_owned()),
                },
                &[FileOp::Edit {
                    old_text: "was".to_owned(),
                    new_text: String::new(),
                    hunks: None,
                }],
            ),
            ReverseFileResult::Err {
                action: TurnUndoAction::Revert,
                status: TurnUndoFailureStatus::Conflict,
                reason: TurnUndoReason::AmbiguousMatch,
            }
        );
        assert_eq!(
            reverse_file_ops(
                &DiskState {
                    exists: true,
                    text: Some(String::new()),
                },
                &[FileOp::Edit {
                    old_text: "was".to_owned(),
                    new_text: String::new(),
                    hunks: None,
                }],
            ),
            ReverseFileResult::Ok {
                action: TurnUndoAction::Revert,
                after_exists: true,
                after_text: Some("was".to_owned()),
            }
        );
    }

    #[test]
    fn structured_hunks_and_json_rpc_contract() {
        let out = run(
            "undo.reverseFile",
            json!({
                "disk": { "exists": true, "text": "one\nTWO\nthree\nFOUR\nfive\n" },
                "ops": [{
                    "kind": "edit",
                    "oldText": "",
                    "newText": "",
                    "hunks": [
                        {
                            "oldStart": 1,
                            "newStart": 1,
                            "oldText": "one\ntwo\nthree\n",
                            "newText": "one\nTWO\nthree\n",
                            "atStart": true
                        },
                        {
                            "oldStart": 4,
                            "newStart": 4,
                            "oldText": "four\nfive\n",
                            "newText": "FOUR\nfive\n",
                            "atEnd": true
                        }
                    ]
                }]
            }),
        )
        .expect("rpc ok");
        assert_eq!(
            out,
            json!({
                "ok": true,
                "action": "revert",
                "afterExists": true,
                "afterText": "one\ntwo\nthree\nfour\nfive\n"
            })
        );

        let deleted = run(
            "undo.reverseFile",
            json!({
                "disk": { "exists": true, "text": "fresh\n" },
                "ops": [{ "kind": "create", "newText": "fresh\n" }]
            }),
        )
        .expect("delete ok");
        assert_eq!(
            deleted,
            json!({
                "ok": true,
                "action": "delete",
                "afterExists": false,
                "afterText": null
            })
        );

        assert!(run("undo.unknown", json!({})).is_err());
        assert!(run("undo.reverseFile", json!({ "disk": "bad" })).is_err());
    }
}
