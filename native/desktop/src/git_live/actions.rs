//! Upstream-aligned live Git action dialogs, metadata sidecars, and follow-up flow types.
#![allow(dead_code)] // Exposed for UI pane wiring.

use super::{Change, GitHubRepoRef, MergeMethod, Upstream};
use serde::Deserialize;
use serde_json::Value;

pub(crate) const FAILURE_LOG_PAGE_SIZE: usize = 120;

pub(crate) const TEXT_ENCODINGS: [(&str, &str); 10] = [
    ("utf-8", "UTF-8"),
    ("gb18030", "GB18030 (GBK)"),
    ("big5", "Big5"),
    ("shift_jis", "Shift_JIS"),
    ("euc-jp", "EUC-JP"),
    ("euc-kr", "EUC-KR"),
    ("utf-16le", "UTF-16 LE"),
    ("utf-16be", "UTF-16 BE"),
    ("windows-1252", "Windows-1252"),
    ("windows-1251", "Windows-1251"),
];

pub(crate) fn encoding_display_name(label: &str) -> Option<&'static str> {
    TEXT_ENCODINGS
        .iter()
        .find_map(|(id, name)| (*id == label).then_some(*name))
}

#[derive(Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiffEncoding {
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub chosen: Option<String>,
}

impl DiffEncoding {
    pub(crate) fn recognized_label(&self) -> Option<String> {
        let mut names: Vec<&'static str> = Vec::new();
        for side in [self.before.as_deref(), self.after.as_deref()] {
            if let Some(code) = side
                && let Some(name) = encoding_display_name(code)
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
        if names.is_empty() {
            None
        } else {
            Some(names.join(" → "))
        }
    }

    pub(crate) fn active_label(&self) -> Option<String> {
        if let Some(chosen) = self.chosen.as_deref().and_then(encoding_display_name) {
            return Some(chosen.to_owned());
        }
        self.recognized_label()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LastGitFailure {
    pub operation: super::Request,
    pub subrepo_handle: Option<String>,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FailureLogPage {
    pub has_log: bool,
    #[serde(default)]
    pub operation: Option<String>,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub next_offset: usize,
    #[serde(default)]
    pub total_lines: usize,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FailureLogView {
    pub operation: String,
    pub lines: Vec<String>,
    pub offset: usize,
    pub total_lines: usize,
    pub has_more: bool,
    pub truncated: bool,
    pub loading: bool,
    pub empty: bool,
    pub failed: bool,
}

impl FailureLogView {
    pub(crate) fn apply_page(&mut self, page: FailureLogPage) {
        self.loading = false;
        self.failed = false;
        if !page.has_log || page.total_lines == 0 {
            self.lines.clear();
            self.offset = 0;
            self.total_lines = 0;
            self.has_more = false;
            self.truncated = page.truncated;
            self.empty = true;
            if let Some(op) = page.operation {
                self.operation = op;
            }
            return;
        }
        if let Some(op) = page.operation {
            self.operation = op;
        }
        self.lines = page.lines;
        self.offset = page.offset;
        self.total_lines = page.total_lines;
        self.has_more = page.has_more;
        self.truncated = page.truncated;
        self.empty = self.lines.is_empty();
    }

    pub(crate) fn joined_text(&self) -> String {
        self.lines.join("\n")
    }
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteMeta {
    pub name: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub web_url: Option<String>,
    #[serde(default)]
    pub github: Option<GitHubRepoRef>,
}

#[derive(Deserialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RepoMeta {
    #[serde(default)]
    pub default_branch: Option<String>,
    #[serde(default)]
    pub base: Option<Upstream>,
    #[serde(default)]
    pub last_fetched_at: Option<u64>,
    #[serde(default)]
    pub remote: Option<RemoteMeta>,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteChoice {
    pub name: String,
    pub label: String,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct PushTag {
    pub name: String,
    pub oid: String,
    #[serde(default)]
    pub annotated: bool,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IncomingCommit {
    pub oid: String,
    pub subject: String,
    pub author: String,
    #[serde(default)]
    pub author_initials: String,
    #[serde(default)]
    pub author_palette: usize,
    #[serde(default)]
    pub avatar_key: Option<String>,
    #[serde(default)]
    pub authored_at: u64,
    #[serde(default)]
    pub pushed: bool,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IncomingCommits {
    pub commits: Vec<IncomingCommit>,
    #[serde(default)]
    pub omitted: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscardEntry {
    pub path: String,
    pub status: Change,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RepoVisibility {
    Private,
    Public,
}

impl RepoVisibility {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DirtyConflictOp {
    Switch { branch: String, create: bool },
    Pull { upstream: String },
}

/// Upstream-aligned confirmation and workflow dialogs.
/// Non-destructive actions (commit, switch, fetch, pull, non-default push, stash push/apply/pop,
/// and PR creation) execute immediately without a redundant confirmation screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitDialog {
    ConfirmPush {
        remote: String,
        branch: String,
        ahead: usize,
        to_default_branch: bool,
        tags: Vec<PushTag>,
    },
    Discard {
        entries: Vec<DiscardEntry>,
    },
    DropStash {
        stash_ref: String,
        oid: String,
        message: String,
    },
    MergePr {
        number: u64,
        head_oid: String,
        base: String,
        method: MergeMethod,
        is_merge_request: bool,
    },
    DirtyConflict {
        operation: DirtyConflictOp,
        files: Vec<String>,
        mentions_untracked: bool,
    },
    PublishBranch {
        remote: String,
        branch: String,
        remotes: Vec<RemoteChoice>,
        tags: Vec<PushTag>,
    },
    PublishRepo {
        suggested_name: String,
        visibility: RepoVisibility,
    },
    NewBranch,
    FailureLog,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PrGuideFollowUpStage {
    CommitThenPush,
    PushOnly,
    FinishAndDraft,
}

#[derive(Clone, Debug)]
pub(super) struct PendingPushCheck {
    pub remote: String,
    pub branch: String,
    pub ahead: usize,
    pub set_upstream: bool,
    pub to_default_branch: bool,
    pub subrepo_handle: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) enum FollowUpAction {
    PushAfterCommit {
        open_pr: bool,
        subrepo_handle: Option<String>,
    },
    RetryAfterStash {
        operation: DirtyConflictOp,
        subrepo_handle: Option<String>,
    },
    DefaultBranchPrGuide {
        commit_message: Option<String>,
        base_branch: String,
        subrepo_handle: Option<String>,
        stage: PrGuideFollowUpStage,
    },
}

pub(super) struct QueuedWrite {
    pub request: super::Request,
    pub data: Value,
    pub subrepo_handle: Option<String>,
    pub dirty_retry_op: Option<DirtyConflictOp>,
}

pub(crate) fn is_valid_branch_name(branch: &str) -> bool {
    if branch.is_empty() || branch.len() > 250 {
        return false;
    }
    if branch.starts_with('-')
        || branch == "@"
        || branch == "HEAD"
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.ends_with('.')
        || branch.contains("//")
        || branch.contains("..")
        || branch.contains("@{")
    {
        return false;
    }
    if branch.bytes().any(|b| {
        b <= 0x20 || b == 0x7f || matches!(b, b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
    }) {
        return false;
    }
    branch
        .split('/')
        .all(|seg| !seg.is_empty() && !seg.starts_with('.') && !seg.ends_with(".lock"))
}

pub(crate) fn is_valid_repo_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_branch_and_repo_names() {
        assert!(is_valid_branch_name("feat/git-parity"));
        assert!(!is_valid_branch_name(""));
        assert!(!is_valid_branch_name("-bad"));
        assert!(!is_valid_branch_name("a..b"));
        assert!(!is_valid_branch_name("a/b.lock"));
        assert!(!is_valid_branch_name("HEAD"));

        assert!(is_valid_repo_name("my-repo_1.0"));
        assert!(!is_valid_repo_name(""));
        assert!(!is_valid_repo_name(".."));
        assert!(!is_valid_repo_name("bad/name"));

        let enc = DiffEncoding {
            before: Some("gb18030".to_owned()),
            after: Some("utf-8".to_owned()),
            chosen: None,
        };
        assert_eq!(
            enc.recognized_label().as_deref(),
            Some("GB18030 (GBK) → UTF-8")
        );
        assert_eq!(enc.active_label().as_deref(), Some("GB18030 (GBK) → UTF-8"));

        let mut view = FailureLogView::default();
        view.apply_page(FailureLogPage {
            has_log: true,
            operation: Some("push".to_owned()),
            lines: vec!["remote: rejected".to_owned(), "error: failed".to_owned()],
            offset: 0,
            next_offset: 2,
            total_lines: 10,
            has_more: true,
            truncated: false,
        });
        assert!(!view.empty);
        assert!(view.has_more);
        assert_eq!(view.total_lines, 10);
        assert_eq!(view.joined_text(), "remote: rejected\nerror: failed");
    }
}
