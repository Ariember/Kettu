//! Live Git pull request models, form draft persistence, and validation helpers.
use gpui::{Entity, Subscription};
use gpui_component::input::{InputState, TextareaState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) const MAX_PR_TITLE_CHARS: usize = 256;
pub(crate) const MAX_PR_BODY_CHARS: usize = 65_536;

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MergeMethod {
    Squash,
    Merge,
    Rebase,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
impl MergeMethod {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Squash => "squash",
            Self::Merge => "merge",
            Self::Rebase => "rebase",
        }
    }
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MergeBlocker {
    NotOpen,
    Draft,
    Conflicts,
    ChecksFailed,
    ChecksPending,
    ChecksUnknown,
    ChangesRequested,
    ReviewRequired,
    Discussions,
    Behind,
    Permission,
    Queued,
    Queue,
    Methods,
    Blocked,
    Unknown,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MergeFailureReason {
    Stale,
    Blocked,
    Method,
    Permission,
    Rejected,
    Unconfirmed,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MergeOptions {
    #[serde(default)]
    pub head_oid: Option<String>,
    pub base: String,
    #[serde(default)]
    pub methods: Vec<MergeMethod>,
    #[serde(default)]
    pub default_method: Option<MergeMethod>,
    #[serde(default)]
    pub blocker: Option<MergeBlocker>,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum MergeOptionsResponse {
    Unsupported,
    #[serde(rename_all = "camelCase")]
    Options {
        #[serde(default)]
        head_oid: Option<String>,
        base: String,
        #[serde(default)]
        methods: Vec<MergeMethod>,
        #[serde(default)]
        default_method: Option<MergeMethod>,
        #[serde(default)]
        blocker: Option<MergeBlocker>,
    },
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Default, Clone, Debug)]
pub(crate) struct MergeState {
    pub options: Option<MergeOptions>,
    pub unsupported: bool,
    pub failed: bool,
    pub selected_method: Option<MergeMethod>,
    pub last_failure: Option<(MergeFailureReason, Option<MergeBlocker>)>,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
impl MergeState {
    pub(crate) fn resolved_method(&self) -> Option<MergeMethod> {
        let options = self.options.as_ref()?;
        if let Some(chosen) = self.selected_method
            && options.methods.contains(&chosen)
        {
            return Some(chosen);
        }
        if let Some(default) = options.default_method
            && options.methods.contains(&default)
        {
            return Some(default);
        }
        options.methods.first().copied()
    }

    pub(crate) fn can_merge(&self) -> bool {
        self.options.as_ref().is_some_and(|opts| {
            opts.blocker.is_none() && opts.head_oid.is_some() && self.resolved_method().is_some()
        })
    }
}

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

#[allow(dead_code)] // Exposed for UI pane wiring.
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
    #[serde(default)]
    pub committable_count: usize,
    #[serde(default)]
    pub ahead_count: usize,
    #[serde(default)]
    pub pushes_first: bool,
    #[serde(default)]
    pub default_branch: Option<String>,
    #[serde(default)]
    pub is_default_branch: bool,
    #[serde(default)]
    pub can_guide_default: bool,
    #[serde(default)]
    pub suggested_branch: Option<String>,
    #[serde(default)]
    pub remote_web_url: Option<String>,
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

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrCheckRun {
    pub name: String,
    pub outcome: CheckOutcome,
    #[serde(default)]
    pub started_at: Option<u64>,
    #[serde(default)]
    pub completed_at: Option<u64>,
    #[serde(default)]
    pub canonical_url: Option<String>,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ChecksState {
    None,
    Pending,
    Passing,
    Failing,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrChecks {
    pub state: ChecksState,
    #[serde(default)]
    pub unknown: bool,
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

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullRequestInfo {
    pub provider: HostingProvider,
    pub number: u64,
    pub title: String,
    pub state: PrState,
    pub head: String,
    pub base: String,
    #[serde(default)]
    pub head_oid: Option<String>,
    pub author: Option<String>,
    #[serde(default)]
    pub author_bot: bool,
    pub review: Option<PrReview>,
    pub mergeable: PrMergeable,
    pub additions: usize,
    pub deletions: usize,
    pub changed_files: usize,
    #[serde(default)]
    pub canonical_url: Option<String>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub merged_at: Option<u64>,
    #[serde(default)]
    pub closed_at: Option<u64>,
    pub checks: PrChecks,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrDraftResponse {
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub fallback_from: Option<String>,
}

impl PullRequestInfo {
    pub fn is_ready_to_merge(&self, blocker: Option<MergeBlocker>) -> bool {
        blocker.is_none()
            && self.state == PrState::Open
            && !self.checks.unknown
            && matches!(self.checks.state, ChecksState::Passing | ChecksState::None)
            && self.mergeable == PrMergeable::Clean
            && !matches!(
                self.review,
                Some(PrReview::ReviewRequired | PrReview::ChangesRequested)
            )
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DefaultBranchPrStep {
    CreateBranch,
    Commit,
    Push,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrBranchValidation {
    Ok,
    Empty,
    Invalid,
    Exists,
    SameAsBase,
}

pub(crate) fn validate_pr_branch_name(
    raw_name: &str,
    existing_branches: &[String],
    base_branch: Option<&str>,
) -> PrBranchValidation {
    let name = raw_name.trim();
    if name.is_empty() {
        return PrBranchValidation::Empty;
    }
    if !super::is_valid_branch_name(name) {
        return PrBranchValidation::Invalid;
    }
    if base_branch.is_some_and(|base| base == name) {
        return PrBranchValidation::SameAsBase;
    }
    if existing_branches.iter().any(|existing| existing == name) {
        return PrBranchValidation::Exists;
    }
    PrBranchValidation::Ok
}

pub(crate) fn plan_default_branch_pr_steps(
    on_default: bool,
    committable_count: usize,
    needs_push: bool,
) -> Vec<DefaultBranchPrStep> {
    let mut steps = Vec::new();
    if on_default {
        steps.push(DefaultBranchPrStep::CreateBranch);
    }
    if committable_count > 0 {
        steps.push(DefaultBranchPrStep::Commit);
    }
    if on_default || committable_count > 0 || needs_push {
        steps.push(DefaultBranchPrStep::Push);
    }
    steps
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Default)]
pub(crate) struct PrGuideState {
    pub branch_input: Option<Entity<InputState>>,
    pub branch_subscription: Option<Subscription>,
    pub commit_input: Option<Entity<TextareaState>>,
    pub commit_subscription: Option<Subscription>,
    pub pending_branch: Option<String>,
    pub pending_commit: Option<String>,
    pub prefilled_for_branch: Option<String>,
    pub active: bool,
    pub phase: Option<DefaultBranchPrStep>,
    pub done: Vec<DefaultBranchPrStep>,
    pub failed_step: Option<DefaultBranchPrStep>,
    pub error: Option<String>,
    pub writing_commit: bool,
    pub target_base: Option<String>,
}

impl PrGuideState {
    pub(crate) fn reset(&mut self) {
        self.active = false;
        self.phase = None;
        self.done.clear();
        self.failed_step = None;
        self.error = None;
        self.writing_commit = false;
        self.target_base = None;
        self.prefilled_for_branch = None;
    }

    pub(crate) fn mark_done(&mut self, step: DefaultBranchPrStep) {
        if !self.done.contains(&step) {
            self.done.push(step);
        }
    }
}

#[allow(dead_code)] // Exposed for UI pane wiring.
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
    pub drafting: bool,
    pub draft_error: Option<String>,
    pub drafted_for: Option<(String, String)>,
    pub draft_fallback: Option<(String, String)>,
    pub pending_fill_title: Option<String>,
    pub pending_fill_body: Option<String>,
    pub guide: PrGuideState,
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
            self.drafting = false;
            self.draft_error = None;
            self.drafted_for = None;
            self.draft_fallback = None;
            self.pending_fill_title = None;
            self.pending_fill_body = None;
            if !self.guide.active {
                self.guide.reset();
            }
        }
        self.branch = branch.map(str::to_owned);
    }

    pub(crate) fn reset_after_create(&mut self) {
        self.draft_pr = false;
        self.base_menu_open = false;
        self.verify_pending = false;
        self.clear_inputs = true;
        self.drafting = false;
        self.draft_error = None;
        self.drafted_for = None;
        self.draft_fallback = None;
        self.pending_fill_title = None;
        self.pending_fill_body = None;
        self.guide.reset();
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

        let existing = vec!["main".to_owned(), "feat/used".to_owned()];
        assert_eq!(
            validate_pr_branch_name("feat/new", &existing, Some("main")),
            PrBranchValidation::Ok
        );
        assert_eq!(
            validate_pr_branch_name("", &existing, Some("main")),
            PrBranchValidation::Empty
        );
        assert_eq!(
            validate_pr_branch_name("feat..bad", &existing, Some("main")),
            PrBranchValidation::Invalid
        );
        assert_eq!(
            validate_pr_branch_name("main", &existing, Some("main")),
            PrBranchValidation::SameAsBase
        );
        assert_eq!(
            validate_pr_branch_name("feat/used", &existing, Some("main")),
            PrBranchValidation::Exists
        );
        assert_eq!(
            plan_default_branch_pr_steps(true, 2, false),
            vec![
                DefaultBranchPrStep::CreateBranch,
                DefaultBranchPrStep::Commit,
                DefaultBranchPrStep::Push,
            ]
        );
        assert_eq!(
            plan_default_branch_pr_steps(true, 0, false),
            vec![DefaultBranchPrStep::CreateBranch, DefaultBranchPrStep::Push]
        );
        assert_eq!(
            plan_default_branch_pr_steps(false, 1, false),
            vec![DefaultBranchPrStep::Commit, DefaultBranchPrStep::Push]
        );
    }
}
