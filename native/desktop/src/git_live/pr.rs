//! Live Git pull request models, form draft persistence, and validation helpers.
use gpui::{Entity, Subscription};
use gpui_component::input::{InputState, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) const MAX_PR_TITLE_CHARS: usize = 256;
pub(crate) const MAX_PR_BODY_CHARS: usize = 65_536;

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum HostingProvider {
    Github,
    Gitlab,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ToolState {
    NotInstalled,
    SignedOut,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PrBlockReason {
    GitlabReadOnly,
    Stale,
    OperationInProgress,
    Detached,
    NotPublished,
    NotPushed,
    OutOfSync,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrExpected {
    pub head_branch: String,
    pub head_oid: String,
    pub base_repo: String,
    pub head_repo: String,
    pub head_ref: String,
}

impl PrExpected {
    pub(crate) fn to_json(&self) -> Value {
        json!({
            "headBranch": self.head_branch,
            "headOid": self.head_oid,
            "baseRepo": self.base_repo,
            "headRepo": self.head_repo,
            "headRef": self.head_ref,
        })
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrNone {
    pub provider: HostingProvider,
    #[serde(default)]
    pub can_create: bool,
    #[serde(default)]
    pub block_reason: Option<PrBlockReason>,
    #[serde(default)]
    pub default_base: Option<String>,
    #[serde(default)]
    pub base_choices: Vec<String>,
    #[serde(default)]
    pub target: Option<PrExpected>,
    #[serde(default)]
    pub confirm_token: Option<String>,
    #[serde(default)]
    pub uncommitted_count: usize,
}

impl PrNone {
    pub(crate) fn resolved_base<'a>(&'a self, selected: Option<&'a str>) -> Option<&'a str> {
        if let Some(base) = selected
            && self.base_choices.iter().any(|choice| choice == base)
        {
            return Some(base);
        }
        if let Some(base) = self.default_base.as_deref()
            && self.base_choices.iter().any(|choice| choice == base)
        {
            return Some(base);
        }
        self.base_choices.first().map(String::as_str)
    }

    pub(crate) fn is_same_branch(&self, base: &str) -> bool {
        self.target
            .as_ref()
            .is_some_and(|target| target.base_repo == target.head_repo && target.head_ref == base)
    }
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CheckOutcome {
    Passed,
    Failed,
    Pending,
}

#[derive(Deserialize, Clone, Debug)]
pub(crate) struct PrCheckRun {
    pub name: String,
    pub outcome: CheckOutcome,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ChecksState {
    None,
    Pending,
    Passing,
    Failing,
}

#[derive(Deserialize, Clone, Debug)]
pub(crate) struct PrChecks {
    pub state: ChecksState,
    pub passed: usize,
    pub failed: usize,
    pub pending: usize,
    #[serde(default)]
    pub runs: Vec<PrCheckRun>,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PrState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PrReview {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PrMergeable {
    Clean,
    Conflicting,
    Blocked,
    Unknown,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullRequestInfo {
    pub provider: HostingProvider,
    pub number: u64,
    pub title: String,
    pub state: PrState,
    pub head: String,
    pub base: String,
    pub author: Option<String>,
    pub review: Option<PrReview>,
    pub mergeable: PrMergeable,
    pub additions: usize,
    pub deletions: usize,
    pub changed_files: usize,
    #[serde(default)]
    pub canonical_url: Option<String>,
    pub checks: PrChecks,
}

impl PullRequestInfo {
    pub(crate) fn is_done(&self) -> bool {
        matches!(self.state, PrState::Merged | PrState::Closed)
    }

    pub(crate) fn first_failed_check(&self) -> Option<&str> {
        if self.is_done() {
            return None;
        }
        self.checks
            .runs
            .iter()
            .find(|run| run.outcome == CheckOutcome::Failed)
            .map(|run| run.name.as_str())
    }

    pub(crate) fn failed_check_handoff(&self, zh: bool) -> Option<String> {
        let name = self.first_failed_check()?;
        let prefix = match self.provider {
            HostingProvider::Github => "#",
            HostingProvider::Gitlab => "!",
        };
        Some(if zh {
            format!(
                "请检查 {prefix}{}（{} → {}）中失败的检查“{name}”，帮助定位原因并修复。",
                self.number, self.head, self.base
            )
        } else {
            format!(
                "Investigate and fix the failing check \"{name}\" on {prefix}{} ({} -> {}).",
                self.number, self.head, self.base
            )
        })
    }
}

#[derive(Deserialize, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum PullRequestView {
    Unsupported,
    #[serde(rename_all = "camelCase")]
    ToolUnavailable {
        provider: HostingProvider,
        state: ToolState,
        login_command: String,
    },
    None(Box<PrNone>),
    Pr(Box<PullRequestInfo>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CreatePrConfirmation {
    pub confirm_token: String,
    pub title: String,
    pub body: String,
    pub base: String,
    pub draft: bool,
    pub expected: PrExpected,
}

#[derive(Default)]
pub(crate) struct PrDraft {
    pub title_input: Option<Entity<InputState>>,
    pub title_subscription: Option<Subscription>,
    pub body_input: Option<Entity<TextareaState>>,
    pub body_subscription: Option<Subscription>,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub draft_pr: bool,
    pub base_menu_open: bool,
    pub verify_pending: bool,
    pub clear_inputs: bool,
}

impl PrDraft {
    pub(crate) fn sync_branch(&mut self, branch: Option<&str>) {
        if self.branch.as_deref() == branch {
            return;
        }
        if self.branch.is_some() {
            self.base = None;
            self.draft_pr = false;
            self.base_menu_open = false;
            self.verify_pending = false;
            self.clear_inputs = true;
        }
        self.branch = branch.map(str::to_owned);
    }

    pub(crate) fn reset_after_create(&mut self) {
        self.draft_pr = false;
        self.base_menu_open = false;
        self.verify_pending = false;
        self.clear_inputs = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_tool_unavailable_none_and_pr_views_with_handoff() {
        let tool: PullRequestView = serde_json::from_value(json!({
            "kind": "toolUnavailable",
            "provider": "github",
            "state": "signedOut",
            "loginCommand": "gh auth login"
        }))
        .unwrap();
        assert!(matches!(
            tool,
            PullRequestView::ToolUnavailable {
                provider: HostingProvider::Github,
                state: ToolState::SignedOut,
                ..
            }
        ));

        let none: PullRequestView = serde_json::from_value(json!({
            "kind": "none",
            "provider": "github",
            "canCreate": true,
            "blockReason": null,
            "defaultBase": "main",
            "baseChoices": ["main", "release", "feature"],
            "target": {
                "headBranch": "feature",
                "headOid": "a".repeat(40),
                "baseRepo": "octo/kettu",
                "headRepo": "octo/kettu",
                "headRef": "feature"
            },
            "confirmToken": "0123456789abcdef0123456789abcdef",
            "uncommittedCount": 2
        }))
        .unwrap();
        let PullRequestView::None(info) = none else {
            unreachable!()
        };
        assert_eq!(info.resolved_base(None), Some("main"));
        assert_eq!(info.resolved_base(Some("release")), Some("release"));
        assert_eq!(info.resolved_base(Some("missing")), Some("main"));
        assert!(info.is_same_branch("feature"));
        assert!(!info.is_same_branch("main"));

        let pr_view: PullRequestView = serde_json::from_value(json!({
            "kind": "pr",
            "provider": "github",
            "number": 42,
            "title": "Fix race",
            "state": "open",
            "head": "feat/fix",
            "base": "main",
            "author": "octocat",
            "review": "changes_requested",
            "mergeable": "clean",
            "additions": 5,
            "deletions": 2,
            "changedFiles": 1,
            "canonicalUrl": "https://github.com/octo/kettu/pull/42",
            "checks": {
                "state": "failing",
                "passed": 1,
                "failed": 1,
                "pending": 0,
                "runs": [
                    {"name": "clippy", "outcome": "failed"}
                ]
            }
        }))
        .unwrap();
        let PullRequestView::Pr(mut pr) = pr_view else {
            unreachable!()
        };
        assert!(!pr.is_done());
        assert_eq!(pr.first_failed_check(), Some("clippy"));
        assert!(
            pr.failed_check_handoff(false)
                .unwrap()
                .contains("#42 (feat/fix -> main)")
        );
        pr.state = PrState::Merged;
        assert!(pr.is_done());
        assert!(pr.failed_check_handoff(true).is_none());
    }

    #[test]
    fn branch_change_resets_pr_draft_while_initial_bind_preserves_state() {
        let mut draft = PrDraft {
            base: Some("main".into()),
            draft_pr: true,
            verify_pending: true,
            ..Default::default()
        };
        draft.sync_branch(Some("feat-a"));
        assert!(!draft.clear_inputs);
        assert!(draft.draft_pr);
        draft.sync_branch(Some("feat-a"));
        assert!(!draft.clear_inputs);
        draft.sync_branch(Some("feat-b"));
        assert!(draft.clear_inputs);
        assert!(draft.base.is_none());
        assert!(!draft.draft_pr);
        assert!(!draft.verify_pending);
    }
}
