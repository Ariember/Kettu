//! Live session deletion inspection (`deleteUnlessAtStake`), confirmation dialog
//! state, worktree cleanup choice, and multi-session batch delete/archive tracking.

use serde::Deserialize;

use super::archive_undo::ArchivedUndoItem;
use crate::ui::Theme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DeleteWorktreeChoice {
    #[default]
    None,
    KeepBranch,
    DeleteBranch,
}

impl DeleteWorktreeChoice {
    pub(crate) fn wire(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::KeepBranch => "keep_branch",
            Self::DeleteBranch => "delete_branch",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunningWorkItem {
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub count: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunningWorkSummary {
    #[serde(default)]
    pub items: Vec<RunningWorkItem>,
    #[serde(default)]
    pub unverified: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeleteFolderStake {
    pub folder_name: String,
    #[serde(default)]
    pub files: Option<usize>,
    #[serde(default)]
    pub is_worktree: bool,
    #[serde(default)]
    pub branch: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeleteWorktreeStake {
    pub branch: String,
    pub folder_name: String,
    #[serde(default)]
    pub exists: bool,
    #[serde(default)]
    pub branch_exists: bool,
    #[serde(default)]
    pub uncommitted: usize,
    #[serde(default)]
    pub unpushed: usize,
    #[serde(default)]
    pub merged: bool,
    #[serde(default)]
    pub others_count: usize,
    #[serde(default)]
    pub inspect_failed: bool,
}

impl DeleteWorktreeStake {
    /// Whether this worktree belongs solely to the deleting session(s) and still exists on disk/git.
    pub(crate) fn is_solo_removable(&self) -> bool {
        !self.inspect_failed && self.others_count == 0 && (self.exists || self.branch_exists)
    }

    /// Upstream `removalChoice`: clean + merged + branchExists => delete branch,
    /// clean => remove worktree only, dirty/unpushed => at stake (keep by default).
    pub(crate) fn clean_for_removal(&self) -> bool {
        !self.inspect_failed && self.uncommitted == 0 && (self.unpushed == 0 || self.merged)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InspectDeleteReply {
    pub action: String,
    pub handles: Vec<String>,
    pub root_handles: Vec<String>,
    pub descendant_count: usize,
    pub folders: Vec<DeleteFolderStake>,
    pub running_work: RunningWorkSummary,
    pub worktrees: Vec<DeleteWorktreeStake>,
    #[serde(default)]
    pub can_delete_at_once: bool,
    #[serde(default)]
    pub can_archive: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeleteReply {
    pub action: String,
    pub key: String,
    #[serde(default)]
    pub deleted: Vec<String>,
    #[serde(default)]
    pub already_gone: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeleteRequest {
    pub token: Option<u32>,
    pub quick: bool,
    pub dialog: DeleteDialogState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeleteDialogState {
    pub targets: Vec<usize>,
    pub roots: Vec<usize>,
    pub primary_title: String,
    pub is_draft: bool,
    pub inspecting: bool,
    pub descendant_count: usize,
    pub folders: Vec<DeleteFolderStake>,
    pub running_work: RunningWorkSummary,
    pub worktrees: Vec<DeleteWorktreeStake>,
    pub worktree_choice: DeleteWorktreeChoice,
    pub can_archive: bool,
    pub inspect_failed: bool,
}

impl DeleteDialogState {
    pub(crate) fn has_solo_worktrees(&self) -> bool {
        self.worktrees
            .iter()
            .any(DeleteWorktreeStake::is_solo_removable)
    }

    pub(crate) fn any_merged_solo_branch(&self) -> bool {
        self.worktrees
            .iter()
            .any(|wt| wt.is_solo_removable() && wt.branch_exists)
    }

    pub(crate) fn apply_inspection(&mut self, reply: InspectDeleteReply) {
        self.inspecting = false;
        self.inspect_failed = false;
        self.descendant_count = reply.descendant_count;
        self.folders = reply.folders;
        self.running_work = reply.running_work;
        self.worktrees = reply.worktrees;
        self.can_archive = reply.can_archive;
        self.worktree_choice = default_worktree_choice(&self.worktrees);
    }

    pub(crate) fn apply_inspect_failure(&mut self) {
        self.inspecting = false;
        self.inspect_failed = true;
        self.running_work.unverified = true;
        self.worktree_choice = DeleteWorktreeChoice::None;
    }
}

/// Safe default worktree choice when deleting: never delete dirty/unpushed or shared worktrees
/// automatically; leave `None` (keep on disk) so removal is always an explicit user choice.
pub(crate) fn default_worktree_choice(_worktrees: &[DeleteWorktreeStake]) -> DeleteWorktreeChoice {
    DeleteWorktreeChoice::None
}

/// Mirrors upstream `canDeleteAtOnce`: quick delete proceeds only when the host verified
/// zero running work, zero descendants, zero uncommitted files across every stake folder,
/// and no solo live worktree requiring a user keep/remove decision.
pub(crate) fn can_delete_at_once(reply: &InspectDeleteReply) -> bool {
    if !reply.can_delete_at_once {
        return false;
    }
    if reply.running_work.unverified || !reply.running_work.items.is_empty() {
        return false;
    }
    if reply.descendant_count > 0 {
        return false;
    }
    if reply
        .worktrees
        .iter()
        .any(|wt| wt.inspect_failed || wt.is_solo_removable())
    {
        return false;
    }
    reply.folders.iter().all(|folder| folder.files == Some(0))
}

pub(crate) fn validate_delete_reply(reply: &DeleteReply, expected_key: &str) -> bool {
    reply.action == "delete"
        && !expected_key.is_empty()
        && reply.key == expected_key
        && (!reply.already_gone || reply.deleted == [expected_key])
        && (reply.deleted.is_empty() || reply.deleted.iter().any(|k| k == expected_key))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchDeleteTracker {
    pub already_gone: usize,
    pub total: usize,
    pub completed: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub last_error: Option<&'static str>,
}

impl BatchDeleteTracker {
    pub(crate) fn start(total: usize) -> Self {
        Self {
            already_gone: 0,
            total,
            completed: 0,
            succeeded: 0,
            failed: 0,
            last_error: None,
        }
    }

    pub(crate) fn record(&mut self, error: Option<&'static str>) -> bool {
        self.completed += 1;
        if let Some(err) = error {
            self.failed += 1;
            self.last_error.get_or_insert(err);
        } else {
            self.succeeded += 1;
        }
        self.completed >= self.total
    }

    pub(crate) fn summary_message(&self, t: Theme) -> String {
        if self.already_gone > 0 {
            if self.total == 1 {
                return t
                    .tr("Session was already gone.", "该会话已不存在。")
                    .to_owned();
            }
            let deleted = self.succeeded - self.already_gone;
            let mut message = if t.zh {
                format!(
                    "已删除 {deleted} 个会话，另有 {} 个已不存在。",
                    self.already_gone
                )
            } else {
                format!("{deleted} deleted, {} already gone.", self.already_gone)
            };
            if let Some(reason) = self.last_error {
                message.push(' ');
                message.push_str(reason);
            }
            return message;
        }
        if self.failed == 0 {
            if self.succeeded <= 1 {
                t.tr("Session deleted.", "已删除会话。").to_owned()
            } else if t.zh {
                format!("已删除 {} 个会话。", self.succeeded)
            } else {
                format!("Deleted {} sessions.", self.succeeded)
            }
        } else if self.succeeded == 0 {
            self.last_error
                .unwrap_or_else(|| t.tr("Could not delete the session.", "未能删除会话。"))
                .to_owned()
        } else {
            let reason = self
                .last_error
                .unwrap_or_else(|| t.tr("Request failed.", "请求失败。"));
            if t.zh {
                format!(
                    "已删除 {}/{} 个会话：{}",
                    self.succeeded, self.total, reason
                )
            } else {
                format!(
                    "Deleted {} of {} sessions: {}",
                    self.succeeded, self.total, reason
                )
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchArchiveWaves {
    pub pending_in_wave: usize,
    pub remaining_waves: Vec<Vec<usize>>,
    pub total: usize,
    pub done: Vec<ArchivedUndoItem>,
    pub failed: usize,
    pub last_error: Option<&'static str>,
}

impl BatchArchiveWaves {
    pub(crate) fn is_active(&self) -> bool {
        self.pending_in_wave > 0 || !self.remaining_waves.is_empty()
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchRestoreTracker {
    pub total: usize,
    pub completed: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub last_error: Option<&'static str>,
}

impl BatchRestoreTracker {
    pub(crate) fn start(total: usize) -> Self {
        Self {
            total,
            completed: 0,
            succeeded: 0,
            failed: 0,
            last_error: None,
        }
    }

    pub(crate) fn record(&mut self, error: Option<&'static str>) -> bool {
        self.completed += 1;
        if let Some(err) = error {
            self.failed += 1;
            self.last_error.get_or_insert(err);
        } else {
            self.succeeded += 1;
        }
        self.completed >= self.total
    }

    pub(crate) fn summary_message(&self, t: Theme) -> String {
        if self.failed == 0 {
            if self.succeeded <= 1 {
                t.tr("Session restored.", "已恢复会话。").to_owned()
            } else if t.zh {
                format!("已恢复 {} 个会话。", self.succeeded)
            } else {
                format!("Restored {} sessions.", self.succeeded)
            }
        } else if self.succeeded == 0 {
            self.last_error
                .unwrap_or_else(|| t.tr("Could not restore the session.", "未能恢复会话。"))
                .to_owned()
        } else {
            let reason = self
                .last_error
                .unwrap_or_else(|| t.tr("Request failed.", "请求失败。"));
            if t.zh {
                format!(
                    "已恢复 {}/{} 个会话：{}",
                    self.succeeded, self.total, reason
                )
            } else {
                format!(
                    "Restored {} of {} sessions: {}",
                    self.succeeded, self.total, reason
                )
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct DeleteFlow {
    requests: Vec<DeleteRequest>,
    pub batch_archive: BatchArchiveWaves,
    pub batch_restore: Option<BatchRestoreTracker>,
}

impl DeleteFlow {
    pub(crate) fn clear_on_disconnect(&mut self) {
        self.requests.clear();
        self.batch_archive.reset();
        self.batch_restore = None;
    }

    pub(super) fn checking(&self, targets: &[usize]) -> bool {
        self.requests
            .iter()
            .any(|request| request.dialog.targets.iter().any(|id| targets.contains(id)))
    }

    pub(super) fn start(&mut self, request: DeleteRequest) {
        self.requests.push(request);
    }

    pub(super) fn take_inspection(&mut self, token: u32) -> Option<DeleteRequest> {
        let index = self.requests.iter().position(|r| r.token == Some(token))?;
        Some(self.requests.remove(index))
    }

    pub(super) fn show(&mut self, dialog: DeleteDialogState, was_quick: bool) {
        // Completing a quick check must never replace the prompt under the pointer.
        let request = DeleteRequest {
            token: None,
            quick: false,
            dialog,
        };
        if was_quick {
            self.requests.push(request);
        } else {
            self.requests.insert(0, request);
        }
    }

    pub(super) fn dialog(&self) -> Option<&DeleteDialogState> {
        self.requests.iter().find(|r| !r.quick).map(|r| &r.dialog)
    }

    pub(super) fn dialog_mut(&mut self) -> Option<&mut DeleteDialogState> {
        self.requests
            .iter_mut()
            .find(|r| !r.quick)
            .map(|r| &mut r.dialog)
    }

    pub(super) fn take_dialog(&mut self) -> Option<DeleteDialogState> {
        let index = self.requests.iter().position(|r| !r.quick)?;
        Some(self.requests.remove(index).dialog)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn clean_reply() -> InspectDeleteReply {
        InspectDeleteReply {
            action: "inspectDelete".into(),
            handles: vec!["current".into()],
            root_handles: vec!["current".into()],
            descendant_count: 0,
            folders: vec![DeleteFolderStake {
                folder_name: "repo".into(),
                files: Some(0),
                is_worktree: false,
                branch: None,
            }],
            running_work: RunningWorkSummary::default(),
            worktrees: Vec::new(),
            can_delete_at_once: true,
            can_archive: true,
        }
    }

    #[test]
    fn can_delete_at_once_fails_closed_on_any_stake_or_unverified_check() {
        assert!(can_delete_at_once(&clean_reply()));

        let mut dirty = clean_reply();
        dirty.folders[0].files = Some(2);
        assert!(!can_delete_at_once(&dirty));

        let mut unreadable = clean_reply();
        unreadable.folders[0].files = None;
        assert!(!can_delete_at_once(&unreadable));

        let mut with_children = clean_reply();
        with_children.descendant_count = 1;
        assert!(!can_delete_at_once(&with_children));

        let mut unverified_work = clean_reply();
        unverified_work.running_work.unverified = true;
        assert!(!can_delete_at_once(&unverified_work));

        let mut running = clean_reply();
        running.running_work.items.push(RunningWorkItem {
            kind: "command".into(),
            name: "pnpm test".into(),
            count: 0,
        });
        assert!(!can_delete_at_once(&running));

        let mut solo_wt = clean_reply();
        solo_wt.worktrees.push(DeleteWorktreeStake {
            branch: "kettu/feat".into(),
            folder_name: "wt".into(),
            exists: true,
            branch_exists: true,
            uncommitted: 0,
            unpushed: 0,
            merged: true,
            others_count: 0,
            inspect_failed: false,
        });
        assert!(!can_delete_at_once(&solo_wt));

        // Shared worktree (others_count > 0) does not block quick delete when files are clean.
        solo_wt.worktrees[0].others_count = 1;
        assert!(can_delete_at_once(&solo_wt));
    }

    #[test]
    fn batch_delete_tracker_reports_full_and_partial_outcomes() {
        let en = theme(false);
        let zh = theme(true);

        let mut single = BatchDeleteTracker::start(1);
        assert!(single.record(None));
        assert_eq!(single.summary_message(en), "Session deleted.");
        assert_eq!(single.summary_message(zh), "已删除会话。");

        let mut partial = BatchDeleteTracker::start(3);
        assert!(!partial.record(None));
        assert!(!partial.record(Some("Busy")));
        assert!(partial.record(None));
        assert_eq!(partial.summary_message(en), "Deleted 2 of 3 sessions: Busy");
        assert_eq!(partial.summary_message(zh), "已删除 2/3 个会话：Busy");

        let mut mixed = BatchDeleteTracker::start(2);
        mixed.already_gone = 1;
        assert!(!mixed.record(None));
        assert!(mixed.record(None));
        assert_eq!(mixed.summary_message(en), "1 deleted, 1 already gone.");
        assert_eq!(
            mixed.summary_message(zh),
            "已删除 1 个会话，另有 1 个已不存在。"
        );

        let mut restored = BatchRestoreTracker::start(2);
        assert!(!restored.record(None));
        assert!(restored.record(None));
        assert_eq!(restored.summary_message(en), "Restored 2 sessions.");
        assert_eq!(restored.summary_message(zh), "已恢复 2 个会话。");

        let mut restored_partial = BatchRestoreTracker::start(2);
        assert!(!restored_partial.record(None));
        assert!(restored_partial.record(Some("Disconnected")));
        assert_eq!(
            restored_partial.summary_message(en),
            "Restored 1 of 2 sessions: Disconnected"
        );
        assert_eq!(
            restored_partial.summary_message(zh),
            "已恢复 1/2 个会话：Disconnected"
        );
    }

    #[test]
    fn validate_delete_reply_requires_matching_action_and_key() {
        let ok = DeleteReply {
            action: "delete".into(),
            key: "sess-1".into(),
            deleted: vec!["sess-1".into(), "child-1".into()],
            already_gone: false,
        };
        assert!(validate_delete_reply(&ok, "sess-1"));
        assert!(!validate_delete_reply(&ok, "sess-2"));
        assert!(!validate_delete_reply(&ok, ""));

        let wrong_action = DeleteReply {
            action: "archive".into(),
            ..ok.clone()
        };
        assert!(!validate_delete_reply(&wrong_action, "sess-1"));

        let mut gone = DeleteReply {
            already_gone: true,
            ..ok
        };
        assert!(!validate_delete_reply(&gone, "sess-1"));
        gone.deleted.pop();
        assert!(validate_delete_reply(&gone, "sess-1"));
    }
}
