//! The live Git pane owns a project snapshot. Every follow-up refers to that
//! snapshot's token; changing project or session retires the entire view.
pub(crate) mod actions;
pub(crate) mod avatar;
pub(crate) mod graph;
pub(crate) mod pr;
pub(crate) mod references;
pub(crate) mod repositories;

#[allow(unused_imports)] // Exposed for UI pane wiring.
pub(crate) use actions::{
    DiffEncoding, DirtyConflictOp, FAILURE_LOG_PAGE_SIZE, FailureLogPage, FailureLogView,
    GitDialog, IncomingCommit, IncomingCommits, LastGitFailure, PushTag, RemoteChoice, RemoteMeta,
    RepoMeta, RepoVisibility, TEXT_ENCODINGS, encoding_display_name, is_valid_branch_name,
    is_valid_repo_name,
};
use actions::{FollowUpAction, PendingPushCheck, PrGuideFollowUpStage, QueuedWrite};
pub(crate) use graph::{GraphPage, GraphRefKind, GraphState};
#[allow(unused_imports)] // Exposed for UI pane wiring.
pub(crate) use pr::{
    CheckOutcome, ChecksState, DefaultBranchPrStep, HostingProvider, MAX_PR_BODY_CHARS,
    MAX_PR_TITLE_CHARS, MergeBlocker, MergeFailureReason, MergeMethod, MergeOptions,
    MergeOptionsResponse, MergeState, PrBlockReason, PrBranchValidation, PrDraft, PrDraftResponse,
    PrMergeable, PrReview, PrState, PullRequestView, ToolState, plan_default_branch_pr_steps,
    validate_pr_branch_name,
};
#[allow(unused_imports)] // Exposed for Git pane and composer `#` menu wiring.
pub(crate) use references::{
    GitHubRepoRef, ReferenceItem, ReferenceKind, ReferenceSearchResponse, ReferenceSearchState,
    ReferenceUnavailableReason,
};
#[allow(unused_imports)] // Exposed for UI pane wiring.
pub(crate) use repositories::{
    DeepScanProgress, DeepScanResult, RepoEntry, RepoSource, RepositoriesList, SubRepo,
    SubRepoSnapshot, SubRepoState,
};

use crate::Workbench;
use gpui::{
    AppContext as _, ClipboardItem, Context, Entity, Image, ListAlignment, ListState,
    PathPromptOptions, Pixels, Point, ScrollStrategy, Subscription, UniformListScrollHandle,
    Window, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

pub(crate) type PopoverCloseFn = dyn Fn(&mut Workbench, &mut Window, &mut Context<Workbench>);
pub(crate) type PopoverClose = Rc<PopoverCloseFn>;

const GRAPH_PAGE_LIMIT: usize = 80;
const MAX_STASH_MESSAGE_CHARS: usize = 500;

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Change {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Typechange,
    Untracked,
    Conflicted,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct File {
    pub path: String,
    pub old_path: Option<String>,
    pub status: Change,
    pub insertions: Option<usize>,
    pub deletions: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct ChangeKey {
    pub path: String,
    pub status: Change,
}

impl File {
    pub fn key(&self) -> ChangeKey {
        ChangeKey {
            path: self.path.clone(),
            status: self.status,
        }
    }
}

fn selectable(files: &[File]) -> impl Iterator<Item = ChangeKey> + '_ {
    files
        .iter()
        .filter(|file| file.status != Change::Conflicted)
        .map(File::key)
}

fn toggle_selection(files: &[File], selected: &mut BTreeSet<ChangeKey>, index: Option<usize>) {
    if let Some(index) = index {
        if let Some(file) = files.get(index)
            && file.status != Change::Conflicted
        {
            let key = file.key();
            if !selected.remove(&key) {
                selected.insert(key);
            }
        }
    } else if selected.len()
        == files
            .iter()
            .filter(|f| f.status != Change::Conflicted)
            .count()
    {
        selected.clear();
    } else {
        *selected = selectable(files).collect();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Commit {
    pub subject: String,
    pub oid: String,
    pub pushed: bool,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub author_initials: String,
    #[serde(default)]
    pub author_palette: usize,
    #[serde(default)]
    pub avatar_key: Option<String>,
    #[serde(default)]
    pub authored_at: Option<u64>,
}

pub(crate) struct CommitAuthorDisplay<'a> {
    pub name: &'a str,
    pub initials: String,
    pub palette: usize,
    pub image: Option<&'a Arc<Image>>,
}

#[derive(Deserialize, Clone, Debug)]
pub(crate) struct Upstream {
    pub name: String,
    pub ahead: usize,
    pub behind: usize,
}

#[allow(dead_code)] // Fields exposed for UI pane wiring.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteInfo {
    pub name: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub web_url: Option<String>,
    #[serde(default)]
    pub github: Option<GitHubRepoRef>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum PushTarget {
    #[serde(rename_all = "camelCase")]
    Remote {
        remote: String,
        branch: String,
        set_upstream: bool,
        allowed: bool,
    },
    NoRemote,
    UnknownRemote,
    LocalUpstream,
    OtherName {
        upstream: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Repo {
    #[serde(default)]
    pub workspace_prefix: Option<String>,
    pub branch: Option<String>,
    pub oid: Option<String>,
    pub detached: bool,
    pub upstream: Option<Upstream>,
    #[serde(default)]
    pub remote: Option<RemoteInfo>,
    #[serde(default)]
    pub push: Option<PushTarget>,
    pub operation: Option<String>,
    pub conflicts: usize,
    #[serde(default)]
    pub tracked: usize,
    #[serde(default)]
    pub untracked: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub files: Vec<File>,
    pub omitted: usize,
    pub commits: Vec<Commit>,
}

impl Repo {
    pub fn blocked(&self) -> bool {
        self.operation.is_some() || self.conflicts != 0
    }

    pub fn fetch_remote(&self) -> Option<String> {
        if let Some(remote) = &self.remote
            && !remote.name.is_empty()
        {
            return Some(remote.name.clone());
        }
        if let Some(PushTarget::Remote { remote, .. }) = &self.push
            && !remote.is_empty()
        {
            return Some(remote.clone());
        }
        if let Some(upstream) = &self.upstream
            && let Some((name, _)) = upstream.name.split_once('/')
            && !name.is_empty()
        {
            return Some(name.to_owned());
        }
        None
    }

    pub fn can_pull(&self) -> Option<(&str, usize)> {
        if self.blocked() || self.detached || self.branch.is_none() || self.oid.is_none() {
            return None;
        }
        let upstream = self.upstream.as_ref()?;
        if upstream.ahead > 0 && upstream.behind > 0 {
            return None;
        }
        Some((upstream.name.as_str(), upstream.behind))
    }

    pub fn can_push(&self) -> Option<(&str, &str, bool)> {
        if self.blocked() || self.detached || self.branch.is_none() || self.oid.is_none() {
            return None;
        }
        let PushTarget::Remote {
            remote,
            branch,
            set_upstream,
            allowed,
        } = self.push.as_ref()?
        else {
            return None;
        };
        if !*allowed {
            return None;
        }
        if let Some(upstream) = &self.upstream
            && upstream.name == format!("{remote}/{branch}")
            && upstream.behind > 0
        {
            return None;
        }
        Some((remote.as_str(), branch.as_str(), *set_upstream))
    }

    pub fn tracked_and_untracked(&self) -> (usize, usize) {
        if self.tracked > 0 || self.untracked > 0 {
            return (self.tracked, self.untracked);
        }
        let tracked = self
            .files
            .iter()
            .filter(|f| f.status != Change::Untracked && f.status != Change::Conflicted)
            .count();
        let untracked = self
            .files
            .iter()
            .filter(|f| f.status == Change::Untracked)
            .count();
        (tracked, untracked)
    }

    pub fn has_stashable_changes(&self, include_untracked: bool) -> bool {
        if self.blocked() || self.oid.is_none() {
            return false;
        }
        let (tracked, untracked) = self.tracked_and_untracked();
        tracked > 0 || (include_untracked && untracked > 0)
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Snapshot {
    Empty,
    Stale,
    Repo(Box<Repo>),
}

#[allow(dead_code)] // Fields exposed for UI pane wiring.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Branch {
    pub name: String,
    pub current: bool,
    pub remote: bool,
    pub selectable: bool,
    #[serde(default)]
    pub committed_at: Option<u64>,
    #[serde(default)]
    pub in_worktree: bool,
    #[serde(default)]
    pub worktree_action: Option<crate::composer::worktree::WorktreeBranchAction>,
}

#[allow(dead_code)] // Fields exposed for UI pane wiring.
#[derive(Deserialize)]
pub(crate) struct Branches {
    pub branches: Vec<Branch>,
    #[serde(default)]
    pub remotes: Vec<RemoteChoice>,
    pub omitted: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Details {
    pub author: String,
    #[serde(default)]
    pub author_initials: String,
    #[serde(default)]
    pub author_palette: usize,
    #[serde(default)]
    pub avatar_key: Option<String>,
    #[serde(default)]
    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub co_authors: Vec<graph::GraphCoAuthor>,
    pub subject: String,
    #[serde(default)]
    pub body: String,
    pub files: Vec<File>,
    pub omitted: usize,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StashEntry {
    #[serde(rename = "ref")]
    pub stash_ref: String,
    pub oid: String,
    pub branch: Option<String>,
    pub message: String,
}

#[derive(Deserialize)]
pub(crate) struct Stashes {
    pub entries: Vec<StashEntry>,
    #[serde(default)]
    pub omitted: usize,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Diff {
    Binary,
    Large,
    Renamed,
    EmptyAdded,
    EmptyDeleted,
    Same,
    Masked,
    Text {
        rows: Vec<(Option<usize>, Option<usize>, String)>,
        truncated: bool,
        masked: bool,
    },
}

#[derive(Default, Debug, PartialEq, Eq, Clone)]
pub(crate) enum Page {
    #[default]
    Changes,
    Commits,
    Graph,
    Branches,
    PullRequest,
    Commit {
        oid: String,
        from_graph: bool,
    },
}

#[allow(dead_code)] // Variants exposed for UI pane wiring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    Status,
    Repositories,
    RescanRepositories,
    DeepScanRepositories,
    CancelDeepScan,
    AddRepository,
    SubrepoStatus,
    SubrepoDetails,
    SubrepoDiff,
    Branches,
    Graph,
    Incoming,
    Stashes,
    PushTags,
    CommitMessage,
    PullRequest,
    PrDraft,
    MergeOptions,
    Details,
    Diff,
    PreviewDiff,
    SetEncoding,
    FailureLog,
    Commit,
    Discard,
    Switch,
    CreateBranch,
    StashPush,
    StashApply,
    StashPop,
    StashDrop,
    Fetch,
    Pull,
    Push,
    PublishBranch,
    PublishRepo,
    CreatePr,
    MergePr,
}

pub(crate) type Request = Operation;

impl Operation {
    fn is_write(self) -> bool {
        matches!(
            self,
            Self::Commit
                | Self::Discard
                | Self::Switch
                | Self::CreateBranch
                | Self::StashPush
                | Self::StashApply
                | Self::StashPop
                | Self::StashDrop
                | Self::Fetch
                | Self::Pull
                | Self::Push
                | Self::PublishBranch
                | Self::PublishRepo
                | Self::CreatePr
                | Self::MergePr
        )
    }

    fn is_subrepo(self) -> bool {
        matches!(
            self,
            Self::SubrepoStatus | Self::SubrepoDetails | Self::SubrepoDiff
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingCommitAsk {
    subrepo_handle: Option<String>,
    only_paths: Option<Vec<String>>,
    and_push: bool,
}

#[derive(Default)]
pub(crate) struct Draft {
    pub input: Option<Entity<TextareaState>>,
    subscription: Option<Subscription>,
    pub pending_commit_message: Option<String>,
    pub focus_commit_input: bool,
    pub commit_and_push: bool,
    pub stash_input: Option<Entity<InputState>>,
    stash_subscription: Option<Subscription>,
    pub branch_input: Option<Entity<InputState>>,
    branch_subscription: Option<Subscription>,
    pub clear_branch_input: bool,
    pub publish_repo_input: Option<Entity<InputState>>,
    publish_repo_subscription: Option<Subscription>,
    pub pending_publish_repo_name: Option<String>,
    pub ref_search_input: Option<Entity<InputState>>,
    ref_search_subscription: Option<Subscription>,
    pub branch_switcher_input: Option<Entity<InputState>>,
    branch_switcher_subscription: Option<Subscription>,
    pub stash_open: bool,
    pub stash_composing: bool,
    pub stash_include_untracked: bool,
    pub dirty_include_untracked: bool,
    pub incoming_open: bool,
    pub pr: PrDraft,
    pub selected: BTreeSet<ChangeKey>,
    initialized: bool,
}

pub(crate) fn continue_command_for(operation: &str) -> Option<&'static str> {
    match operation {
        "merge" => Some("git merge --continue"),
        "rebase" => Some("git rebase --continue"),
        "cherry-pick" => Some("git cherry-pick --continue"),
        "revert" => Some("git revert --continue"),
        _ => None,
    }
}

pub(crate) fn conflicts_handoff_text(repo: &ActiveRepoView<'_>, zh: bool) -> Option<String> {
    if repo.conflicts == 0 {
        return None;
    }
    let conflicted: Vec<&str> = repo
        .files
        .iter()
        .filter(|f| f.status == Change::Conflicted)
        .map(|f| f.path.as_str())
        .collect();
    let shown: Vec<&str> = conflicted.iter().copied().take(5).collect();
    let more = conflicted.len().saturating_sub(shown.len());
    let file_list = if shown.is_empty() {
        String::new()
    } else if more > 0 {
        if zh {
            format!("{} 等另外 {} 个文件", shown.join("、"), more)
        } else {
            format!("{} (+{} more)", shown.join(", "), more)
        }
    } else {
        shown.join(if zh { "、" } else { ", " })
    };
    let branch = repo.branch.unwrap_or("HEAD");
    let op_label = repo.operation.map(|op| match (op, zh) {
        ("merge", true) => "合并",
        ("rebase", true) => "变基",
        ("cherry-pick", true) => "拣选提交",
        ("revert", true) => "回退提交",
        (other, _) => other,
    });
    Some(match (op_label, file_list.is_empty(), zh) {
        (Some(op), false, true) => {
            format!("请帮我解决分支 {branch} 在{op}中的冲突文件（{file_list}），然后继续完成{op}。")
        }
        (Some(op), true, true) => {
            format!("请帮我解决分支 {branch} 在{op}中的冲突，然后继续完成{op}。")
        }
        (None, false, true) => {
            format!("请帮我解决分支 {branch} 中的冲突文件（{file_list}）。")
        }
        (None, true, true) => format!("请帮我解决分支 {branch} 中的合并冲突。"),
        (Some(op), false, false) => format!(
            "Help me resolve the {op} conflicts on branch {branch} in {file_list}, then finish the {op}."
        ),
        (Some(op), true, false) => {
            format!("Help me resolve the {op} conflicts on branch {branch}, then finish the {op}.")
        }
        (None, false, false) => {
            format!("Help me resolve the conflicts on branch {branch} in {file_list}.")
        }
        (None, true, false) => format!("Help me resolve the merge conflicts on branch {branch}."),
    })
}

pub(crate) fn rebase_handoff_text(repo: &ActiveRepoView<'_>, zh: bool) -> Option<String> {
    let upstream = repo.upstream?;
    if upstream.ahead == 0 || upstream.behind == 0 {
        return None;
    }
    let branch = repo.branch.unwrap_or("HEAD");
    Some(if zh {
        format!(
            "请帮我将分支 {branch} 变基到 {} 上，并解决可能出现的冲突。",
            upstream.name
        )
    } else {
        format!(
            "Rebase branch {branch} onto {} and resolve any conflicts.",
            upstream.name
        )
    })
}

/// Borrowed view over either the root `Repo` or the active `SubRepo` so the GPUI
/// pane renders full Git workflows uniformly for both without duplicating panels.
pub(crate) struct ActiveRepoView<'a> {
    pub branch: Option<&'a str>,
    pub oid: Option<&'a str>,
    pub detached: bool,
    pub upstream: Option<&'a Upstream>,
    pub remote: Option<&'a RemoteInfo>,
    pub push: Option<&'a PushTarget>,
    pub operation: Option<&'a str>,
    pub conflicts: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub files: &'a [File],
    pub omitted: usize,
    pub commits: &'a [Commit],
    pub location: Option<&'a str>,
    pub is_subrepo: bool,
    tracked: usize,
    untracked: usize,
}

impl<'a> ActiveRepoView<'a> {
    fn from_root(repo: &'a Repo) -> Self {
        let (tracked, untracked) = repo.tracked_and_untracked();
        Self {
            branch: repo.branch.as_deref(),
            oid: repo.oid.as_deref(),
            detached: repo.detached,
            upstream: repo.upstream.as_ref(),
            remote: repo.remote.as_ref(),
            push: repo.push.as_ref(),
            operation: repo.operation.as_deref(),
            conflicts: repo.conflicts,
            insertions: repo.insertions,
            deletions: repo.deletions,
            files: repo.files.as_slice(),
            omitted: repo.omitted,
            commits: repo.commits.as_slice(),
            location: None,
            is_subrepo: false,
            tracked,
            untracked,
        }
    }

    fn from_subrepo(repo: &'a SubRepo) -> Self {
        let (tracked, untracked) = repo.tracked_and_untracked();
        Self {
            branch: repo.branch.as_deref(),
            oid: repo.oid.as_deref(),
            detached: repo.detached,
            upstream: repo.upstream.as_ref(),
            remote: repo.remote.as_ref(),
            push: repo.push.as_ref(),
            operation: repo.operation.as_deref(),
            conflicts: repo.conflicts,
            insertions: repo.insertions,
            deletions: repo.deletions,
            files: repo.files.as_slice(),
            omitted: repo.omitted,
            commits: repo.commits.as_slice(),
            location: repo.location.as_deref(),
            is_subrepo: true,
            tracked,
            untracked,
        }
    }

    pub fn blocked(&self) -> bool {
        self.operation.is_some() || self.conflicts != 0
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn for_test(
        branch: Option<&'a str>,
        oid: Option<&'a str>,
        detached: bool,
        upstream: Option<&'a Upstream>,
        remote: Option<&'a RemoteInfo>,
        push: Option<&'a PushTarget>,
        files: &'a [File],
        commits: &'a [Commit],
    ) -> Self {
        Self {
            branch,
            oid,
            detached,
            upstream,
            remote,
            push,
            operation: None,
            conflicts: 0,
            insertions: 12,
            deletions: 3,
            files,
            omitted: 0,
            commits,
            location: None,
            is_subrepo: false,
            tracked: files.len(),
            untracked: 0,
        }
    }

    pub fn selectable_count(&self) -> usize {
        self.files
            .iter()
            .filter(|f| f.status != Change::Conflicted)
            .count()
    }

    // Commit accepts paths only. Even one checked row is ambiguous if another
    // change shares that path (e.g. a staged deletion and its replacement).
    pub fn ambiguous_commit(&self, selected: Option<&BTreeSet<ChangeKey>>) -> bool {
        let mut seen = HashSet::new();
        self.files.iter().any(|file| {
            !seen.insert(file.path.as_str())
                && selected.is_none_or(|keys| keys.iter().any(|k| k.path == file.path))
        })
    }

    fn commit_paths(&self, selected: Option<&BTreeSet<ChangeKey>>) -> Option<Vec<String>> {
        if self.blocked() || self.ambiguous_commit(selected) {
            return None;
        }
        Some(
            selectable(self.files)
                .filter(|key| selected.is_none_or(|keys| keys.contains(key)))
                .map(|key| key.path)
                .collect(),
        )
    }

    pub fn fetch_remote(&self) -> Option<String> {
        if let Some(remote) = self.remote
            && !remote.name.is_empty()
        {
            return Some(remote.name.clone());
        }
        if let Some(PushTarget::Remote { remote, .. }) = self.push
            && !remote.is_empty()
        {
            return Some(remote.clone());
        }
        if let Some(upstream) = self.upstream
            && let Some((name, _)) = upstream.name.split_once('/')
            && !name.is_empty()
        {
            return Some(name.to_owned());
        }
        None
    }

    pub fn can_pull(&self) -> Option<(&'a str, usize)> {
        if self.blocked() || self.detached || self.branch.is_none() || self.oid.is_none() {
            return None;
        }
        let upstream = self.upstream?;
        if upstream.ahead > 0 && upstream.behind > 0 {
            return None;
        }
        Some((upstream.name.as_str(), upstream.behind))
    }

    pub fn can_push(&self) -> Option<(&'a str, &'a str, bool)> {
        if self.blocked() || self.detached || self.branch.is_none() || self.oid.is_none() {
            return None;
        }
        let PushTarget::Remote {
            remote,
            branch,
            set_upstream,
            allowed,
        } = self.push?
        else {
            return None;
        };
        if !*allowed {
            return None;
        }
        if let Some(upstream) = self.upstream
            && upstream.name == format!("{remote}/{branch}")
            && upstream.behind > 0
        {
            return None;
        }
        Some((remote.as_str(), branch.as_str(), *set_upstream))
    }

    pub fn can_publish_repo(&self) -> bool {
        !self.blocked()
            && !self.detached
            && self.branch.is_some()
            && self.oid.is_some()
            && matches!(self.push, Some(PushTarget::NoRemote))
    }

    pub fn can_publish_unknown_remote(&self) -> bool {
        !self.blocked()
            && !self.detached
            && self.branch.is_some()
            && self.oid.is_some()
            && self.upstream.is_none()
            && matches!(self.push, Some(PushTarget::UnknownRemote))
    }

    pub fn has_stashable_changes(&self, include_untracked: bool) -> bool {
        self.tracked > 0 || (include_untracked && self.untracked > 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InFlightWrite {
    token: u32,
    id: usize,
    workspace: String,
    request: Request,
    subrepo_handle: Option<String>,
    dirty_retry_op: Option<DirtyConflictOp>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DiffPreviewResolution {
    Pending,
    Matched {
        repo_path: String,
        old_path: Option<String>,
        status: Change,
        insertions: Option<usize>,
        deletions: Option<usize>,
    },
    NotInWorkingTree,
    NotGitRepo,
}

pub(crate) struct DiffPreview {
    pub workspace_path: String,
    pub subrepo_handle: Option<String>,
    pub subrepo_location: Option<String>,
    pub subrepo_target_path: Option<String>,
    pub revision: u64,
    pub resolved_version: u32,
    pub resolution: DiffPreviewResolution,
    pub diff: Option<Diff>,
    pub diff_encoding: Option<DiffEncoding>,
    pub diff_failed: bool,
    notify_if_missing: bool,
}

impl DiffPreview {
    fn new(workspace_path: String, revision: u64, notify_if_missing: bool) -> Self {
        Self {
            workspace_path,
            subrepo_handle: None,
            subrepo_location: None,
            subrepo_target_path: None,
            revision,
            resolved_version: 0,
            resolution: DiffPreviewResolution::Pending,
            diff: None,
            diff_encoding: None,
            diff_failed: false,
            notify_if_missing,
        }
    }

    fn new_subrepo(
        workspace_path: String,
        handle: String,
        location: Option<String>,
        repo_path: String,
        revision: u64,
        notify_if_missing: bool,
    ) -> Self {
        Self {
            workspace_path,
            subrepo_handle: Some(handle),
            subrepo_location: location,
            subrepo_target_path: Some(repo_path),
            revision,
            resolved_version: 0,
            resolution: DiffPreviewResolution::Pending,
            diff: None,
            diff_encoding: None,
            diff_failed: false,
            notify_if_missing,
        }
    }

    fn reset_for_refresh(&mut self) {
        self.resolved_version = 0;
        self.resolution = DiffPreviewResolution::Pending;
        self.diff = None;
        self.diff_encoding = None;
        self.diff_failed = false;
    }

    pub(crate) fn matched_repo_path(&self) -> Option<&str> {
        match &self.resolution {
            DiffPreviewResolution::Matched { repo_path, .. } => Some(repo_path.as_str()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        workspace_path: &str,
        revision: u64,
        resolved_version: u32,
        resolution: DiffPreviewResolution,
    ) -> Self {
        Self {
            workspace_path: workspace_path.to_owned(),
            subrepo_handle: None,
            subrepo_location: None,
            subrepo_target_path: None,
            revision,
            resolved_version,
            resolution,
            diff: None,
            diff_encoding: None,
            diff_failed: false,
            notify_if_missing: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CommitContextMenu {
    pub oid: String,
    pub subject: String,
    pub pushed: bool,
    pub position: Point<Pixels>,
}

#[derive(Default)]
pub(crate) struct BranchSwitcherState {
    pub open: bool,
    pub creating: bool,
    pub clear_search: bool,
    pub focus_search: bool,
    pub picked_worktree: Option<crate::composer::worktree::PickedWorktreeBranch>,
    pub on_close: Option<PopoverClose>,
}

#[allow(dead_code)] // Fields exposed for UI pane wiring.
#[derive(Default)]
pub(crate) struct State {
    id: usize,
    workspace: String,
    pub version: u32,
    pending: Option<(u32, Request)>,
    active_write: Option<InFlightWrite>,
    queued_write: Option<QueuedWrite>,
    pending_read_request: Option<(Request, Value)>,
    pending_push_check: Option<PendingPushCheck>,
    pending_commit_ask: Option<PendingCommitAsk>,
    after_write: Option<FollowUpAction>,
    pub failure: Option<Request>,
    pub status: Option<Snapshot>,
    pub repo_meta: Option<RepoMeta>,
    want_repositories: bool,
    pub repositories: Option<RepositoriesList>,
    pub repositories_failed: bool,
    pub repo_menu_open: bool,
    pub active_subrepo: Option<SubRepoState>,
    pub deep_scan: Option<DeepScanProgress>,
    deep_scan_seq: u64,
    pub page: Page,
    pub branch_switcher: BranchSwitcherState,
    pub branches: Option<Branches>,
    pub graph: Option<GraphState>,
    pub incoming: Option<IncomingCommits>,
    pub stashes: Option<Stashes>,
    pub pr: Option<PullRequestView>,
    pub pr_merge: MergeState,
    pub pr_invalid_token_variable: Option<String>,
    pub references: ReferenceSearchState,
    avatars: avatar::AvatarCache,
    pending_ref_search: Option<(u32, u64)>,
    queued_ref_search: Option<(u64, Value)>,
    pending_avatar: Option<(u32, String)>,
    queued_avatar: Option<(String, Value)>,
    pending_commit_avatar: Option<(u32, String)>,
    queued_commit_avatar: Option<(String, Value)>,
    pending_copy_commit_msg: Option<(u32, String)>,
    pub commit_menu: Option<CommitContextMenu>,
    pub last_failure: Option<LastGitFailure>,
    pub failure_log: FailureLogView,
    pub commit_message_loading: bool,
    pub details: Option<Details>,
    pub expanded: Option<usize>,
    reopen: Option<String>,
    diff_target: Option<String>,
    pub diff: Option<Diff>,
    pub diff_encoding: Option<DiffEncoding>,
    pub encoding_menu_open: bool,
    pub preview_encoding_menu_open: bool,
    pub diff_split_mode: bool,
    pub diff_preview_scroll: UniformListScrollHandle,
    diff_change_cursor: Option<usize>,
    encoding_for_preview: bool,
    pub diff_preview: Option<DiffPreview>,
    diff_preview_seq: u64,
    saved_diff_previews: HashMap<(usize, String), String>,
    pub list: Option<ListState>,
    pub draft: Draft,
    saved: HashMap<(usize, String), Draft>,
    pub dialog: Option<GitDialog>,
}

impl State {
    fn bind(&mut self, id: usize, workspace: &str) {
        if self.id == id && self.workspace == workspace {
            return;
        }
        let active_write = self.active_write.take();
        let mut avatars = std::mem::take(&mut self.avatars);
        if let Some((_, login)) = self.pending_avatar.take() {
            avatars.clear_loading(&login);
        }
        if let Some((login, _)) = self.queued_avatar.take() {
            avatars.clear_loading(&login);
        }
        if let Some((_, key)) = self.pending_commit_avatar.take() {
            avatars.clear_loading(&avatar::commit_avatar_cache_key(&key));
        }
        if let Some((key, _)) = self.queued_commit_avatar.take() {
            avatars.clear_loading(&avatar::commit_avatar_cache_key(&key));
        }
        let mut saved = std::mem::take(&mut self.saved);
        let mut saved_diff_previews = std::mem::take(&mut self.saved_diff_previews);
        let mut diff_preview_seq = self.diff_preview_seq;
        let old_preview = self.diff_preview.take();
        if !self.workspace.is_empty() {
            let old_key = (self.id, std::mem::take(&mut self.workspace));
            saved.insert(old_key.clone(), std::mem::take(&mut self.draft));
            if let Some(preview) = old_preview {
                saved_diff_previews.insert(old_key, preview.workspace_path);
            } else {
                saved_diff_previews.remove(&old_key);
            }
        }
        let workspace = workspace.to_owned();
        let draft = if workspace.is_empty() {
            Draft::default()
        } else {
            saved.remove(&(id, workspace.clone())).unwrap_or_default()
        };
        let diff_preview = if workspace.is_empty() {
            None
        } else {
            saved_diff_previews
                .remove(&(id, workspace.clone()))
                .map(|path| {
                    diff_preview_seq = diff_preview_seq.wrapping_add(1).max(1);
                    DiffPreview::new(path, diff_preview_seq, false)
                })
        };
        *self = Self {
            id,
            draft,
            saved,
            diff_preview,
            diff_preview_seq,
            saved_diff_previews,
            active_write,
            avatars,
            workspace,
            ..Default::default()
        };
    }

    pub fn project_path(&self) -> &str {
        &self.workspace
    }

    pub(crate) fn matches_target(&self, id: usize, workspace: &str) -> bool {
        !workspace.is_empty() && self.id == id && self.workspace == workspace
    }

    pub(crate) fn is_bound_session(&self, id: usize) -> bool {
        self.id == id && !self.workspace.is_empty()
    }

    pub(crate) fn pending_status(&self) -> bool {
        matches!(self.pending, Some((_, Request::Status)))
    }

    #[cfg(test)]
    pub(crate) fn bind_for_board_test(&mut self, id: usize, workspace: &str) {
        self.bind(id, workspace);
    }

    pub(crate) fn has_protected_other_state(&self, id: usize, workspace: &str) -> bool {
        if self.writing() {
            return true;
        }
        if self.workspace.is_empty() || (self.id == id && self.workspace == workspace) {
            return false;
        }
        if self.dialog.is_some()
            || self.queued_write.is_some()
            || self.pending_read_request.is_some()
            || self.pending_push_check.is_some()
            || self.after_write.is_some()
            || self.commit_message_loading
            || self.draft.pr.drafting
            || self.pending.is_some()
            || self.active_subrepo.is_some()
            || self.repo_menu_open
            || self.page != Page::Changes
            || self.expanded.is_some()
            || self.diff.is_some()
            || self.diff_target.is_some()
            || self.diff_preview.is_some()
            || self.reopen.is_some()
            || self.branches.is_some()
            || self.graph.is_some()
            || self.stashes.is_some()
            || self.pr.is_some()
            || self.details.is_some()
            || self.draft.stash_open
            || self.draft.stash_composing
            || self.draft.pr.verify_pending
            || self.draft.pr.draft_pr
            || self.draft.pr.base.is_some()
            || self.draft.pr.guide.active
        {
            return true;
        }
        if self.draft.initialized {
            if let Some(repo) = self.repo() {
                if self.draft.selected != selectable(&repo.files).collect() {
                    return true;
                }
            } else if !self.draft.selected.is_empty() {
                return true;
            }
        }
        false
    }

    pub(crate) fn has_protected_other_work(
        &self,
        id: usize,
        workspace: &str,
        cx: &gpui::App,
    ) -> bool {
        if self.has_protected_other_state(id, workspace) {
            return true;
        }
        if self.workspace.is_empty() || (self.id == id && self.workspace == workspace) {
            return false;
        }
        self.draft
            .input
            .as_ref()
            .is_some_and(|input| !input.read(cx).value().trim().is_empty())
            || self
                .draft
                .stash_input
                .as_ref()
                .is_some_and(|input| !input.read(cx).value().trim().is_empty())
            || self
                .draft
                .pr
                .title_input
                .as_ref()
                .is_some_and(|input| !input.read(cx).value().trim().is_empty())
            || self
                .draft
                .pr
                .body_input
                .as_ref()
                .is_some_and(|input| !input.read(cx).value().trim().is_empty())
    }

    pub fn repo(&self) -> Option<&Repo> {
        match self.status.as_ref()? {
            Snapshot::Repo(repo) => Some(repo),
            _ => None,
        }
    }

    pub fn files(&self) -> &[File] {
        match self.page {
            Page::Commit { .. } => self.details.as_ref().map(|d| d.files.as_slice()),
            Page::Changes => self.repo().map(|r| r.files.as_slice()),
            _ => None,
        }
        .unwrap_or_default()
    }

    pub fn writing(&self) -> bool {
        self.active_write.is_some()
    }

    fn begin_write(&mut self, token: u32, request: Request) {
        self.begin_write_for(token, request, None, None);
    }

    fn begin_write_for(
        &mut self,
        token: u32,
        request: Request,
        subrepo_handle: Option<String>,
        dirty_retry_op: Option<DirtyConflictOp>,
    ) {
        self.active_write = Some(InFlightWrite {
            token,
            id: self.id,
            workspace: self.workspace.clone(),
            request,
            subrepo_handle,
            dirty_retry_op,
        });
        self.pending = None;
        self.failure = None;
    }

    fn take_queued_write(&mut self) -> Option<QueuedWrite> {
        if self.writing() {
            return None;
        }
        self.queued_write.take()
    }

    fn take_write(&mut self, id: usize, token: u32) -> Option<InFlightWrite> {
        let active = self.active_write.as_ref()?;
        if active.id == id && active.token == token && token != 0 {
            self.active_write.take()
        } else {
            None
        }
    }

    fn draft_for_mut(&mut self, id: usize, workspace: &str) -> Option<&mut Draft> {
        if self.id == id && self.workspace == workspace {
            Some(&mut self.draft)
        } else {
            self.saved.get_mut(&(id, workspace.to_owned()))
        }
    }

    fn finish_write(&mut self, write: &InFlightWrite, outcome: WriteOutcome) -> WriteCleanup {
        let mut cleanup = WriteCleanup::default();
        let is_subrepo_write = write.subrepo_handle.is_some();
        let mut guide_active = false;
        if let Some(draft) = self.draft_for_mut(write.id, &write.workspace) {
            guide_active = draft.pr.guide.active;
            if guide_active {
                match outcome {
                    WriteOutcome::Done => {
                        if let Some(step) = draft.pr.guide.phase {
                            draft.pr.guide.mark_done(step);
                        }
                    }
                    WriteOutcome::Failed | WriteOutcome::DirtyConflict => {
                        draft.pr.guide.failed_step = draft.pr.guide.phase.take();
                        draft.pr.guide.error = Some("step_failed".to_owned());
                    }
                    WriteOutcome::PrUncertain => {}
                }
            }
            match (write.request, outcome) {
                (Request::Commit, WriteOutcome::Done) => {
                    cleanup.clear_commit = draft.input.clone();
                    if !is_subrepo_write {
                        draft.selected.clear();
                        draft.initialized = false;
                    }
                }
                (Request::StashPush, WriteOutcome::Done) => {
                    cleanup.clear_stash = draft.stash_input.clone();
                    draft.stash_composing = false;
                    draft.stash_open = true;
                }
                (Request::CreatePr, WriteOutcome::Done) => {
                    cleanup.clear_pr_title = draft.pr.title_input.clone();
                    cleanup.clear_pr_body = draft.pr.body_input.clone();
                    draft.pr.reset_after_create();
                }
                (Request::CreatePr, WriteOutcome::PrUncertain) => {
                    draft.pr.verify_pending = true;
                }
                _ => {}
            }
        }
        let same_target = self.id == write.id && self.workspace == write.workspace;
        let same_workspace = !write.workspace.is_empty() && self.workspace == write.workspace;
        if outcome == WriteOutcome::Done {
            self.last_failure = None;
        }
        if outcome != WriteOutcome::Done {
            self.after_write = None;
        }
        if same_target {
            if outcome != WriteOutcome::DirtyConflict {
                self.dialog = None;
            }
            if let Some(handle) = write.subrepo_handle.as_deref() {
                if let Some(sub) = &mut self.active_subrepo
                    && sub.handle == handle
                {
                    if write.request == Request::Commit && outcome == WriteOutcome::Done {
                        sub.selected.clear();
                        sub.selection_initialized = false;
                    }
                    if !guide_active
                        && matches!(
                            write.request,
                            Request::Commit | Request::Switch | Request::CreateBranch
                        )
                        && outcome == WriteOutcome::Done
                    {
                        sub.view_page = Page::Changes;
                    }
                    if outcome != WriteOutcome::PrUncertain
                        && outcome != WriteOutcome::DirtyConflict
                    {
                        sub.refresh();
                    }
                }
                if outcome == WriteOutcome::Done {
                    self.repositories = None;
                    self.repositories_failed = false;
                }
            } else {
                if !guide_active
                    && matches!(
                        write.request,
                        Request::Commit | Request::Switch | Request::CreateBranch
                    )
                    && outcome == WriteOutcome::Done
                {
                    self.page = Page::Changes;
                }
                if outcome != WriteOutcome::PrUncertain && outcome != WriteOutcome::DirtyConflict {
                    self.refresh();
                }
            }
        } else if same_workspace
            && outcome != WriteOutcome::PrUncertain
            && outcome != WriteOutcome::DirtyConflict
        {
            if let Some(handle) = write.subrepo_handle.as_deref() {
                if let Some(sub) = &mut self.active_subrepo
                    && sub.handle == handle
                {
                    sub.refresh();
                }
            } else {
                self.refresh();
            }
        }
        cleanup
    }

    pub fn enable_repositories(&mut self) {
        self.want_repositories = true;
    }

    pub fn repositories_loading(&self) -> bool {
        self.want_repositories
            && self.repositories.is_none()
            && !self.repositories_failed
            && matches!(self.status, Some(Snapshot::Repo(_) | Snapshot::Empty))
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn default_branch(&self) -> Option<&str> {
        if let Some(sub) = &self.active_subrepo {
            return sub.repo().and_then(|r| r.default_branch.as_deref());
        }
        self.repo_meta
            .as_ref()
            .and_then(|meta| meta.default_branch.as_deref())
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn remote_web_url(&self) -> Option<&str> {
        if let Some(sub) = &self.active_subrepo {
            return sub
                .repo()
                .and_then(|r| r.remote.as_ref())
                .and_then(|r| r.web_url.as_deref());
        }
        self.repo_meta
            .as_ref()
            .and_then(|meta| meta.remote.as_ref())
            .and_then(|r| r.web_url.as_deref())
    }

    pub fn active_handle(&self) -> Option<&str> {
        self.active_subrepo.as_ref().map(|sub| sub.handle.as_str())
    }

    fn attach_handle(mut payload: Value, handle: Option<&str>) -> Value {
        if let (Some(h), Some(obj)) = (handle, payload.as_object_mut()) {
            obj.insert("handle".to_owned(), json!(h));
        }
        payload
    }

    fn active_pr_view(&self) -> Option<&PullRequestView> {
        if let Some(sub) = &self.active_subrepo {
            sub.pr.as_ref()
        } else {
            self.pr.as_ref()
        }
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn active_merge_state(&self) -> &MergeState {
        if let Some(sub) = &self.active_subrepo {
            &sub.merge
        } else {
            &self.pr_merge
        }
    }

    fn active_merge_state_mut(&mut self) -> &mut MergeState {
        if let Some(sub) = &mut self.active_subrepo {
            &mut sub.merge
        } else {
            &mut self.pr_merge
        }
    }

    pub fn active_page(&self) -> &Page {
        if let Some(sub) = &self.active_subrepo {
            &sub.view_page
        } else {
            &self.page
        }
    }

    pub fn pending_request(&self) -> Option<Request> {
        self.pending.map(|(_, req)| req)
    }

    pub fn active_repo_view(&self) -> Option<ActiveRepoView<'_>> {
        if let Some(sub) = &self.active_subrepo {
            sub.repo().map(ActiveRepoView::from_subrepo)
        } else {
            self.repo().map(ActiveRepoView::from_root)
        }
    }

    pub fn active_branches(&self) -> Option<&Branches> {
        if let Some(sub) = &self.active_subrepo {
            sub.branches.as_ref()
        } else {
            self.branches.as_ref()
        }
    }

    pub fn active_graph(&self) -> Option<&GraphState> {
        if let Some(sub) = &self.active_subrepo {
            sub.graph.as_ref()
        } else {
            self.graph.as_ref()
        }
    }

    pub fn active_stashes(&self) -> Option<&Stashes> {
        if let Some(sub) = &self.active_subrepo {
            sub.stashes.as_ref()
        } else {
            self.stashes.as_ref()
        }
    }

    pub fn active_pr(&self) -> Option<&PullRequestView> {
        self.active_pr_view()
    }

    pub fn active_details(&self) -> Option<&Details> {
        if let Some(sub) = &self.active_subrepo {
            sub.details.as_ref()
        } else {
            self.details.as_ref()
        }
    }

    pub fn active_files(&self) -> &[File] {
        if let Some(sub) = &self.active_subrepo {
            sub.files()
        } else {
            self.files()
        }
    }

    pub fn active_selected(&self) -> &BTreeSet<ChangeKey> {
        if let Some(sub) = &self.active_subrepo {
            &sub.selected
        } else {
            &self.draft.selected
        }
    }

    pub fn active_expanded(&self) -> Option<usize> {
        if let Some(sub) = &self.active_subrepo {
            sub.expanded
        } else {
            self.expanded
        }
    }

    pub fn active_diff(&self) -> Option<&Diff> {
        if let Some(sub) = &self.active_subrepo {
            sub.diff.as_ref()
        } else {
            self.diff.as_ref()
        }
    }

    pub fn active_diff_encoding(&self) -> Option<&DiffEncoding> {
        if let Some(sub) = &self.active_subrepo {
            sub.diff_encoding.as_ref()
        } else {
            self.diff_encoding.as_ref()
        }
    }

    fn remeasure_active_expanded(&self) {
        if let Some(sub) = &self.active_subrepo {
            if let (Some(index), Some(list)) = (sub.expanded, &sub.list) {
                list.remeasure_items(index..index + 1);
            }
        } else if let (Some(index), Some(list)) = (self.expanded, &self.list) {
            list.remeasure_items(index..index + 1);
        }
    }

    pub fn toggle_encoding_menu(&mut self) {
        self.encoding_menu_open = !self.encoding_menu_open;
        self.remeasure_active_expanded();
    }

    pub fn toggle_preview_encoding_menu(&mut self) {
        self.preview_encoding_menu_open = !self.preview_encoding_menu_open;
    }

    pub fn toggle_diff_split_mode(&mut self) {
        self.diff_split_mode = !self.diff_split_mode;
        self.diff_change_cursor = None;
    }

    /// Steps to the previous or next changed block in the active Diff preview pane.
    pub fn step_diff_change(&mut self, delta: isize) {
        let Some(Diff::Text { rows, .. }) =
            self.diff_preview.as_ref().and_then(|p| p.diff.as_ref())
        else {
            return;
        };
        let starts: Vec<usize> = if self.diff_split_mode {
            split_change_starts(rows)
        } else {
            unified_change_starts(rows)
        };
        if starts.is_empty() {
            return;
        }
        let next = match self.diff_change_cursor {
            Some(current) => {
                if delta >= 0 {
                    starts
                        .iter()
                        .copied()
                        .find(|&idx| idx > current)
                        .unwrap_or(starts[0])
                } else {
                    starts
                        .iter()
                        .rev()
                        .copied()
                        .find(|&idx| idx < current)
                        .unwrap_or(*starts.last().unwrap())
                }
            }
            None => {
                if delta >= 0 {
                    starts[0]
                } else {
                    *starts.last().unwrap()
                }
            }
        };
        self.diff_change_cursor = Some(next);
        self.diff_preview_scroll
            .scroll_to_item(next, ScrollStrategy::Center);
    }

    pub fn set_diff_encoding(&mut self, encoding: Option<&str>, for_preview: bool) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        if let Some(code) = encoding
            && encoding_display_name(code).is_none()
        {
            return;
        }
        if for_preview {
            self.preview_encoding_menu_open = false;
            let Some((repo_path, handle)) = self
                .diff_preview
                .as_ref()
                .filter(|p| p.resolved_version == self.version)
                .and_then(|p| Some((p.matched_repo_path()?.to_owned(), p.subrepo_handle.clone())))
            else {
                return;
            };
            self.encoding_for_preview = true;
            let data = Self::attach_handle(
                json!({
                    "action": "setEncoding",
                    "project": self.workspace,
                    "version": self.version,
                    "path": repo_path,
                    "oid": null,
                    "encoding": encoding,
                }),
                handle.as_deref(),
            );
            self.pending_read_request = Some((Request::SetEncoding, data));
            return;
        }
        self.encoding_menu_open = false;
        self.remeasure_active_expanded();
        let Some(index) = self.active_expanded() else {
            return;
        };
        let Some(path) = self.active_files().get(index).map(|f| f.path.clone()) else {
            return;
        };
        let oid = match self.active_page() {
            Page::Commit { oid, .. } => Some(oid.clone()),
            _ => None,
        };
        let handle = self.active_handle().map(str::to_owned);
        self.encoding_for_preview = false;
        let data = Self::attach_handle(
            json!({
                "action": "setEncoding",
                "project": self.workspace,
                "version": self.version,
                "path": path,
                "oid": oid,
                "encoding": encoding,
            }),
            handle.as_deref(),
        );
        self.pending_read_request = Some((Request::SetEncoding, data));
    }

    pub fn dismiss_last_failure(&mut self) {
        self.last_failure = None;
    }

    pub fn open_failure_log_dialog(&mut self) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        self.failure_log = FailureLogView {
            loading: true,
            ..Default::default()
        };
        self.dialog = Some(GitDialog::FailureLog);
        self.load_failure_log_page(0);
    }

    pub fn load_failure_log_page(&mut self, offset: usize) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let handle = self
            .last_failure
            .as_ref()
            .and_then(|f| f.subrepo_handle.as_deref())
            .or_else(|| self.active_handle())
            .map(str::to_owned);
        self.failure_log.loading = true;
        self.failure_log.failed = false;
        let data = Self::attach_handle(
            json!({
                "action": "failureLog",
                "project": self.workspace,
                "version": self.version,
                "offset": offset,
                "limit": FAILURE_LOG_PAGE_SIZE,
            }),
            handle.as_deref(),
        );
        self.pending_read_request = Some((Request::FailureLog, data));
    }

    pub fn request_pr_guide_commit_message(&mut self) {
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || self.draft.pr.guide.writing_commit
        {
            return;
        }
        let Some(repo) = self.active_repo_view() else {
            return;
        };
        let Some(paths) = repo.commit_paths(None) else {
            return;
        };
        if !(1..=1000).contains(&paths.len()) {
            return;
        }
        let handle = self.active_handle().map(str::to_owned);
        self.draft.pr.guide.writing_commit = true;
        self.commit_message_loading = true;
        let data = Self::attach_handle(
            json!({
                "action": "commitMessage",
                "project": self.workspace,
                "version": self.version,
                "paths": paths,
            }),
            handle.as_deref(),
        );
        self.pending_read_request = Some((Request::CommitMessage, data));
    }

    pub fn start_default_branch_pr_guide(&mut self, raw_branch: &str, raw_commit_message: &str) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let Some(repo) = self.active_repo_view() else {
            return;
        };
        if repo.blocked() {
            return;
        }
        let default_branch = self
            .default_branch()
            .map(str::to_owned)
            .or_else(|| self.draft.pr.guide.target_base.clone());
        let on_default = repo.branch.is_some() && repo.branch == default_branch.as_deref();
        let Some(committable) = repo.commit_paths(None) else {
            return;
        };
        let has_committable = !committable.is_empty();
        let needs_push = repo.can_push().is_some_and(|(_, _, set_up)| set_up)
            || repo.upstream.is_some_and(|up| up.ahead > 0);
        let steps = plan_default_branch_pr_steps(on_default, committable.len(), needs_push);
        let Some(base_branch) = default_branch else {
            return;
        };
        if steps.is_empty() {
            self.continue_pr_guide_to_form();
            return;
        }
        let existing_branches: Vec<String> = self
            .active_branches()
            .map(|b| b.branches.iter().map(|br| br.name.clone()).collect())
            .unwrap_or_default();
        let branch = raw_branch.trim().to_owned();
        if steps.contains(&DefaultBranchPrStep::CreateBranch)
            && validate_pr_branch_name(&branch, &existing_branches, Some(&base_branch))
                != PrBranchValidation::Ok
        {
            return;
        }
        let commit_msg = raw_commit_message.trim().to_owned();
        if steps.contains(&DefaultBranchPrStep::Commit)
            && (commit_msg.is_empty()
                || commit_msg.contains('\0')
                || commit_msg.encode_utf16().count() > 65_536)
        {
            return;
        }

        let handle = self.active_handle().map(str::to_owned);
        self.draft.pr.guide.active = true;
        self.draft.pr.guide.target_base = Some(base_branch.clone());
        self.draft.pr.guide.failed_step = None;
        self.draft.pr.guide.error = None;

        if steps.contains(&DefaultBranchPrStep::CreateBranch) {
            self.draft.pr.guide.phase = Some(DefaultBranchPrStep::CreateBranch);
            let stage = if has_committable {
                PrGuideFollowUpStage::CommitThenPush
            } else {
                PrGuideFollowUpStage::PushOnly
            };
            self.after_write = Some(FollowUpAction::DefaultBranchPrGuide {
                commit_message: has_committable.then_some(commit_msg),
                base_branch,
                subrepo_handle: handle,
                stage,
            });
            self.queue_switch(branch, true);
            return;
        }
        if steps.contains(&DefaultBranchPrStep::Commit) {
            self.draft.pr.guide.phase = Some(DefaultBranchPrStep::Commit);
            self.after_write = Some(FollowUpAction::DefaultBranchPrGuide {
                commit_message: None,
                base_branch,
                subrepo_handle: handle.clone(),
                stage: PrGuideFollowUpStage::PushOnly,
            });
            let data = Self::attach_handle(
                json!({
                    "action": "commit",
                    "project": self.workspace,
                    "version": self.version,
                    "paths": committable,
                    "message": commit_msg,
                }),
                handle.as_deref(),
            );
            self.queued_write = Some(QueuedWrite {
                request: Request::Commit,
                data,
                subrepo_handle: handle,
                dirty_retry_op: None,
            });
            return;
        }
        self.queue_pr_guide_push(base_branch, handle);
    }

    fn queue_pr_guide_push(&mut self, base_branch: String, handle: Option<String>) {
        let Some(repo) = self.active_repo_view() else {
            self.draft.pr.guide.failed_step = Some(DefaultBranchPrStep::Push);
            self.draft.pr.guide.phase = None;
            self.draft.pr.guide.error = Some("push_unavailable".to_owned());
            return;
        };
        let Some((remote, branch, set_upstream)) = repo.can_push() else {
            self.draft.pr.guide.failed_step = Some(DefaultBranchPrStep::Push);
            self.draft.pr.guide.phase = None;
            self.draft.pr.guide.error = Some("push_unavailable".to_owned());
            return;
        };
        let remote = remote.to_owned();
        let branch = branch.to_owned();
        self.draft.pr.guide.phase = Some(DefaultBranchPrStep::Push);
        self.after_write = Some(FollowUpAction::DefaultBranchPrGuide {
            commit_message: None,
            base_branch,
            subrepo_handle: handle.clone(),
            stage: PrGuideFollowUpStage::FinishAndDraft,
        });
        let (request, data) = if set_upstream {
            (
                Request::PublishBranch,
                Self::attach_handle(
                    json!({
                        "action": "publishBranch",
                        "project": self.workspace,
                        "version": self.version,
                        "confirmed": true,
                        "remote": remote,
                    }),
                    handle.as_deref(),
                ),
            )
        } else {
            (
                Request::Push,
                Self::attach_handle(
                    json!({
                        "action": "push",
                        "project": self.workspace,
                        "version": self.version,
                        "remote": remote,
                        "branch": branch,
                    }),
                    handle.as_deref(),
                ),
            )
        };
        self.queued_write = Some(QueuedWrite {
            request,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    pub fn continue_pr_guide_to_form(&mut self) {
        let target_base = self
            .draft
            .pr
            .guide
            .target_base
            .clone()
            .or_else(|| self.default_branch().map(str::to_owned));
        self.draft.pr.guide.reset();
        self.draft.pr.base = target_base.clone();
        self.draft.pr.drafted_for = None;
        self.draft.pr.draft_error = None;
        self.draft.pr.draft_fallback = None;
        if let Some(sub) = &mut self.active_subrepo {
            sub.pr = None;
        } else {
            self.pr = None;
        }
        if self.version != 0 && !self.workspace.is_empty() {
            self.request_pr_draft(target_base.as_deref());
        }
    }

    pub fn cancel_pr_guide(&mut self) {
        self.draft.pr.guide.reset();
        self.navigate(Page::Changes);
    }

    pub fn active_list(&self) -> Option<&ListState> {
        if let Some(sub) = &self.active_subrepo {
            sub.list.as_ref()
        } else {
            self.list.as_ref()
        }
    }

    pub fn toggle_active_diff(&mut self, index: usize) {
        if self.active_subrepo.is_some() {
            self.subrepo_toggle_diff(index);
        } else {
            self.toggle_diff(index);
        }
    }

    pub fn open_new_branch_dialog(&mut self) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        if self.active_repo_view().is_none_or(|r| r.blocked()) {
            return;
        }
        self.draft.clear_branch_input = true;
        self.dialog = Some(GitDialog::NewBranch);
    }

    pub fn set_publish_repo_visibility(&mut self, visibility: RepoVisibility) {
        if let Some(GitDialog::PublishRepo {
            visibility: current,
            ..
        }) = &mut self.dialog
        {
            *current = visibility;
        }
    }

    pub fn set_publish_branch_remote(&mut self, remote: String) {
        let mut branch_to_check: Option<String> = None;
        if let Some(GitDialog::PublishBranch {
            remote: current,
            branch,
            tags,
            ..
        }) = &mut self.dialog
            && *current != remote
        {
            *current = remote.clone();
            tags.clear();
            branch_to_check = Some(branch.clone());
        }
        if let Some(branch) = branch_to_check {
            self.request_dialog_push_tags(&remote, &branch);
        }
    }

    fn request_dialog_push_tags(&mut self, remote: &str, branch: &str) {
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || remote.is_empty()
            || branch.is_empty()
        {
            return;
        }
        let handle = self.active_handle().map(str::to_owned);
        let data = Self::attach_handle(
            json!({
                "action": "pushTags",
                "project": self.workspace,
                "version": self.version,
                "remote": remote,
                "branch": branch,
            }),
            handle.as_deref(),
        );
        self.pending_read_request = Some((Request::PushTags, data));
    }

    pub fn toggle_incoming_panel(&mut self) {
        self.draft.incoming_open = !self.draft.incoming_open;
        if self.draft.incoming_open && self.incoming.is_none() {
            self.request_incoming("upstream");
        }
    }

    pub fn add_repository(&mut self, repository_path: &str) {
        let trimmed = repository_path.trim();
        if self.writing()
            || self.dialog.is_some()
            || self.workspace.is_empty()
            || self.version == 0
            || trimmed.is_empty()
            || trimmed.contains('\0')
        {
            return;
        }
        self.repo_menu_open = false;
        self.pending_read_request = Some((
            Request::AddRepository,
            json!({
                "action": "addRepository",
                "project": self.workspace,
                "version": self.version,
                "repositoryPath": trimmed,
            }),
        ));
    }

    pub fn active_remote(&self) -> Option<&RemoteInfo> {
        if let Some(sub) = &self.active_subrepo {
            sub.repo().and_then(|r| r.remote.as_ref())
        } else {
            self.repo().and_then(|r| r.remote.as_ref())
        }
    }

    pub fn is_commit_pushed(&self, oid: &str) -> bool {
        let commits = if let Some(sub) = &self.active_subrepo {
            sub.repo().map(|r| r.commits.as_slice())
        } else {
            self.repo().map(|r| r.commits.as_slice())
        };
        if let Some(commit) = commits.and_then(|list| list.iter().find(|c| c.oid == oid)) {
            return commit.pushed;
        }
        true
    }

    pub fn open_commit_menu(&mut self, menu: CommitContextMenu) {
        self.commit_menu = Some(menu);
    }

    pub fn close_commit_menu(&mut self) {
        self.commit_menu = None;
    }

    pub fn active_github_repo(&self) -> Option<GitHubRepoRef> {
        if let Some(sub) = &self.active_subrepo {
            if let Some(gh) = sub
                .repo()
                .and_then(|r| r.remote.as_ref())
                .and_then(|r| r.github.clone())
            {
                return Some(gh);
            }
            if let Some(gh) = self
                .repositories
                .as_ref()
                .and_then(|list| list.find_subrepo(&sub.handle))
                .and_then(|entry| entry.github.clone())
            {
                return Some(gh);
            }
        }
        self.repo()
            .and_then(|r| r.remote.as_ref())
            .and_then(|r| r.github.clone())
            .or_else(|| {
                self.repo_meta
                    .as_ref()
                    .and_then(|m| m.remote.as_ref())
                    .and_then(|r| r.github.clone())
            })
            .or_else(|| {
                self.repositories
                    .as_ref()
                    .and_then(RepositoriesList::root_entry)
                    .and_then(|entry| entry.github.clone())
            })
    }

    pub fn github_repositories(&self) -> Vec<GitHubRepoRef> {
        let mut out = Vec::new();
        let mut push_unique = |cand: GitHubRepoRef| {
            if !out
                .iter()
                .any(|existing: &GitHubRepoRef| existing.same_repo(&cand.owner, &cand.repo))
            {
                out.push(cand);
            }
        };
        if let Some(active) = self.active_github_repo() {
            push_unique(active);
        }
        if let Some(list) = &self.repositories {
            for entry in &list.repositories {
                if let Some(gh) = &entry.github {
                    push_unique(gh.clone());
                }
            }
        }
        out
    }

    pub fn avatar_image(&self, login: &str) -> Option<&Arc<Image>> {
        self.avatars.image(login)
    }

    pub fn commit_avatar_image(&self, key: &str) -> Option<&Arc<Image>> {
        self.avatars.commit_image(key)
    }

    /// Resolves commit author name, initials, palette, and cached avatar image for
    /// commit lists, preferring inline commit metadata and falling back to loaded
    /// graph or commit-detail entries with the same OID.
    pub(crate) fn commit_author_display<'a>(
        &'a self,
        commit: &'a Commit,
    ) -> Option<CommitAuthorDisplay<'a>> {
        if !commit.author.is_empty() {
            let initials = if commit.author_initials.is_empty() {
                avatar::fallback_author_initials(&commit.author)
            } else {
                commit.author_initials.clone()
            };
            let palette = if commit.author_initials.is_empty() {
                avatar::fallback_palette_index(&commit.author)
            } else {
                commit.author_palette
            };
            let image = commit
                .avatar_key
                .as_deref()
                .and_then(|key| self.commit_avatar_image(key));
            return Some(CommitAuthorDisplay {
                name: &commit.author,
                initials,
                palette,
                image,
            });
        }
        if let Some(graph) = self.active_graph()
            && let Some(entry) = graph
                .commits
                .iter()
                .find(|entry| entry.oid == commit.oid && !entry.author.is_empty())
        {
            let initials = if entry.author_initials.is_empty() {
                avatar::fallback_author_initials(&entry.author)
            } else {
                entry.author_initials.clone()
            };
            let palette = if entry.author_initials.is_empty() {
                avatar::fallback_palette_index(&entry.author)
            } else {
                entry.author_palette
            };
            let image = entry
                .avatar_key
                .as_deref()
                .and_then(|key| self.commit_avatar_image(key));
            return Some(CommitAuthorDisplay {
                name: &entry.author,
                initials,
                palette,
                image,
            });
        }
        if let Some(detail) = self.active_details().filter(|detail| {
            matches!(self.active_page(), Page::Commit { oid, .. } if oid == &commit.oid)
                && !detail.author.is_empty()
        }) {
            let initials = if detail.author_initials.is_empty() {
                avatar::fallback_author_initials(&detail.author)
            } else {
                detail.author_initials.clone()
            };
            let palette = if detail.author_initials.is_empty() {
                avatar::fallback_palette_index(&detail.author)
            } else {
                detail.author_palette
            };
            let image = detail
                .avatar_key
                .as_deref()
                .and_then(|key| self.commit_avatar_image(key));
            return Some(CommitAuthorDisplay {
                name: &detail.author,
                initials,
                palette,
                image,
            });
        }
        None
    }

    pub fn request_commit_avatar(&mut self, key: &str) {
        if self.workspace.is_empty()
            || self.version == 0
            || !self.avatars.needs_fetch_commit_key(key)
            || self.pending_commit_avatar.is_some()
            || self.queued_commit_avatar.is_some()
        {
            return;
        }
        let cache_key = avatar::commit_avatar_cache_key(key);
        self.avatars.mark_loading(&cache_key);
        let handle = self.active_handle().map(str::to_owned);
        let data = Self::attach_handle(
            json!({
                "action": "commitAvatar",
                "project": self.workspace,
                "version": self.version,
                "key": key,
            }),
            handle.as_deref(),
        );
        self.queued_commit_avatar = Some((key.to_owned(), data));
    }

    fn queue_next_commit_avatar(&mut self) {
        let next_key = self
            .active_graph()
            .and_then(|graph| {
                graph.commits.iter().find_map(|c| {
                    c.avatar_key
                        .as_ref()
                        .filter(|k| self.avatars.needs_fetch_commit_key(k))
                        .cloned()
                })
            })
            .or_else(|| {
                let commits = if let Some(sub) = &self.active_subrepo {
                    sub.repo().map(|r| r.commits.as_slice())
                } else {
                    self.repo().map(|r| r.commits.as_slice())
                }?;
                commits.iter().find_map(|c| {
                    c.avatar_key
                        .as_ref()
                        .filter(|k| self.avatars.needs_fetch_commit_key(k))
                        .cloned()
                })
            })
            .or_else(|| {
                self.incoming.as_ref().and_then(|incoming| {
                    incoming.commits.iter().find_map(|c| {
                        c.avatar_key
                            .as_ref()
                            .filter(|k| self.avatars.needs_fetch_commit_key(k))
                            .cloned()
                    })
                })
            });
        if let Some(key) = next_key {
            self.request_commit_avatar(&key);
        }
    }

    pub fn request_avatar(&mut self, login: &str) {
        if self.workspace.is_empty()
            || !self.avatars.needs_fetch(login)
            || self.pending_avatar.is_some()
            || self.queued_avatar.is_some()
        {
            return;
        }
        self.avatars.mark_loading(login);
        self.queued_avatar = Some((
            login.to_owned(),
            json!({
                "action": "avatarUrl",
                "project": self.workspace,
                "login": login,
            }),
        ));
    }

    #[allow(dead_code)] // Exposed for Git pane and composer `#` menu wiring.
    pub fn reference_search(&self) -> &ReferenceSearchState {
        &self.references
    }

    pub fn toggle_references_panel(&mut self) {
        self.references.open = !self.references.open;
        if self.references.open && !self.references.loaded && !self.references.loading {
            let query = self.references.query.clone();
            self.search_references(&query);
        }
    }

    pub fn search_references(&mut self, query: &str) {
        let trimmed = query.trim();
        if self.workspace.is_empty() || trimmed.len() > 120 || trimmed.contains('\0') {
            return;
        }
        self.references.seq = self.references.seq.wrapping_add(1).max(1);
        let seq = self.references.seq;
        self.references.query = trimmed.to_owned();
        self.references.loading = true;
        self.references.unavailable = None;
        let handle = self.active_handle().map(str::to_owned);
        let payload = Self::attach_handle(
            json!({
                "action": "searchReferences",
                "project": self.workspace,
                "query": trimmed,
            }),
            handle.as_deref(),
        );
        self.queued_ref_search = Some((seq, payload));
    }

    #[allow(dead_code)] // Exposed for composer `#` menu wiring.
    pub fn search_references_for(&mut self, owner: &str, repo: &str, query: &str) {
        let trimmed = query.trim();
        if self.workspace.is_empty()
            || trimmed.len() > 120
            || trimmed.contains('\0')
            || !avatar::is_valid_github_login(owner)
            || !is_valid_repo_name(repo)
        {
            return;
        }
        self.references.seq = self.references.seq.wrapping_add(1).max(1);
        let seq = self.references.seq;
        self.references.query = trimmed.to_owned();
        self.references.loading = true;
        self.references.unavailable = None;
        self.queued_ref_search = Some((
            seq,
            json!({
                "action": "searchReferences",
                "project": self.workspace,
                "owner": owner,
                "repo": repo,
                "query": trimmed,
            }),
        ));
    }

    pub fn review_discard_path(&mut self, repo_path: &str, status: Change) {
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || status == Change::Conflicted
            || repo_path.is_empty()
        {
            return;
        }
        let blocked = self.active_repo_view().is_none_or(|r| r.blocked());
        if blocked {
            return;
        }
        self.dialog = Some(GitDialog::Discard {
            entries: vec![ChangeKey {
                path: repo_path.to_owned(),
                status,
            }],
        });
    }

    pub fn toggle_repo_menu(&mut self) {
        if self.writing() || self.dialog.is_some() {
            return;
        }
        self.repo_menu_open = !self.repo_menu_open;
    }

    pub fn refresh_repositories(&mut self) {
        if self.writing() || self.dialog.is_some() {
            return;
        }
        self.repositories = None;
        self.repositories_failed = false;
        if self
            .pending
            .is_some_and(|(_, r)| r == Request::Repositories)
        {
            self.pending = None;
        }
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn rescan_repositories(&mut self) {
        if self.writing() || self.dialog.is_some() || self.workspace.is_empty() || self.version == 0
        {
            return;
        }
        self.repositories_failed = false;
        self.pending_read_request = Some((
            Request::RescanRepositories,
            json!({
                "action": "rescanRepositories",
                "project": self.workspace,
                "version": self.version,
            }),
        ));
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn deep_scan_repositories(&mut self) {
        if self.writing()
            || self.dialog.is_some()
            || self.workspace.is_empty()
            || self.version == 0
            || self.deep_scan.is_some()
        {
            return;
        }
        self.deep_scan_seq = self.deep_scan_seq.wrapping_add(1).max(1);
        let scan_id = format!("gpui-deep-{}", self.deep_scan_seq);
        self.deep_scan = Some(DeepScanProgress {
            scan_id: scan_id.clone(),
            scanned_dirs: 0,
            max_dirs: 500,
            found_count: 0,
            current_depth: 0,
            max_depth: 6,
            done: false,
        });
        self.pending_read_request = Some((
            Request::DeepScanRepositories,
            json!({
                "action": "deepScanRepositories",
                "project": self.workspace,
                "version": self.version,
                "scanId": scan_id,
            }),
        ));
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn cancel_deep_scan(&mut self) {
        let Some(active) = &self.deep_scan else {
            return;
        };
        if self.workspace.is_empty() || self.version == 0 {
            return;
        }
        self.pending_read_request = Some((
            Request::CancelDeepScan,
            json!({
                "action": "cancelDeepScan",
                "project": self.workspace,
                "version": self.version,
                "scanId": active.scan_id,
            }),
        ));
    }

    pub fn select_subrepo(&mut self, handle: &str) {
        if self.writing() || self.dialog.is_some() {
            return;
        }
        let Some((handle, name, location)) = self
            .repositories
            .as_ref()
            .and_then(|list| list.find_subrepo(handle))
            .and_then(|entry| {
                Some((
                    entry.handle.clone()?,
                    entry.name.clone(),
                    entry.location.clone(),
                ))
            })
        else {
            return;
        };
        self.repo_menu_open = false;
        self.commit_menu = None;
        if self
            .active_subrepo
            .as_ref()
            .is_some_and(|sub| sub.handle == handle)
        {
            return;
        }
        if self.pending.is_some_and(|(_, r)| r != Request::Status) {
            self.pending = None;
        }
        self.pending_read_request = None;
        self.pending_push_check = None;
        self.failure = None;
        self.active_subrepo = Some(SubRepoState::new(handle, name, location));
    }

    pub fn return_to_root(&mut self) {
        if self.writing() || self.dialog.is_some() {
            return;
        }
        self.repo_menu_open = false;
        self.commit_menu = None;
        self.active_subrepo = None;
        self.pending_read_request = None;
        self.pending_push_check = None;
        if self.pending.is_some_and(|(_, r)| r.is_subrepo()) {
            self.pending = None;
        }
        if self.failure.is_some_and(Request::is_subrepo) {
            self.failure = None;
        }
    }

    pub fn refresh_subrepo(&mut self) {
        if self.writing() || self.dialog.is_some() {
            return;
        }
        let Some(sub) = &mut self.active_subrepo else {
            return;
        };
        let handle = sub.handle.clone();
        sub.refresh();
        self.commit_menu = None;
        if let Some(preview) = &mut self.diff_preview
            && preview.subrepo_handle.as_deref() == Some(handle.as_str())
        {
            preview.reset_for_refresh();
        }
        self.pending_read_request = None;
        self.pending_push_check = None;
        if self.pending.is_some_and(|(_, r)| r.is_subrepo()) {
            self.pending = None;
        }
        if self.failure.is_some_and(Request::is_subrepo) {
            self.failure = None;
        }
    }

    fn subrepo_navigate_full(&mut self, page: Page) {
        if self.writing() || self.dialog.is_some() {
            return;
        }
        let Some(sub) = &mut self.active_subrepo else {
            return;
        };
        sub.navigate_full(page);
        self.commit_menu = None;
        self.pending = None;
        self.failure = None;
    }

    /// Finds the deepest discovered/added sub-repository whose relative `location`
    /// contains `rel_path`, returning `(subrepo_handle, path_relative_to_subrepo)`.
    pub(crate) fn resolve_subrepo_for_workspace_path(
        &self,
        rel_path: &str,
    ) -> Option<(String, String)> {
        let norm = rel_path.replace('\\', "/");
        let norm = norm.trim_matches('/');
        if norm.is_empty() {
            return None;
        }
        let case_insensitive = is_windows_workspace(&self.workspace);
        let list = self.repositories.as_ref()?;
        let mut best: Option<(usize, String, String)> = None;
        for entry in &list.repositories {
            if entry.is_root || entry.failed {
                continue;
            }
            let Some(handle) = entry.handle.as_deref() else {
                continue;
            };
            let Some(raw_loc) = entry.location.as_deref() else {
                continue;
            };
            let loc = raw_loc.replace('\\', "/");
            let loc = loc.trim_matches('/');
            if loc.is_empty() || loc.len() >= norm.len() {
                continue;
            }
            let Some(head) = norm.get(..loc.len()) else {
                continue;
            };
            let Some(rest) = norm.get(loc.len()..) else {
                continue;
            };
            if working_path_eq(head, loc, case_insensitive)
                && let Some(sub_rel) = rest.strip_prefix('/')
                && !sub_rel.is_empty()
                && best.as_ref().is_none_or(|(len, _, _)| loc.len() > *len)
            {
                best = Some((loc.len(), handle.to_owned(), sub_rel.to_owned()));
            }
        }
        best.map(|(_, handle, sub_rel)| (handle, sub_rel))
    }

    /// Opens a specific changed file inside a sub-repository on `Page::Changes`.
    pub(crate) fn focus_subrepo_file(&mut self, handle: &str, sub_rel: &str) {
        self.select_subrepo(handle);
        let Some(sub) = &mut self.active_subrepo else {
            return;
        };
        if sub.handle != handle {
            return;
        }
        sub.navigate_full(Page::Changes);
        let case_insensitive = is_windows_workspace(&self.workspace);
        if let Some(repo) = sub.repo()
            && let Some(idx) = repo.files.iter().position(|f| {
                working_path_eq(&f.path, sub_rel, case_insensitive)
                    || f.old_path
                        .as_deref()
                        .is_some_and(|old| working_path_eq(old, sub_rel, case_insensitive))
            })
        {
            sub.expanded = Some(idx);
            sub.reopen = None;
            if let Some(list) = &sub.list
                && idx < list.item_count()
            {
                list.remeasure_items(idx..idx + 1);
                list.scroll_to_reveal_item(idx);
            }
        } else {
            sub.reopen = Some(sub_rel.to_owned());
        }
    }

    /// Mirrors upstream `openGitPane(..., { tab: 'changes', repoRoot, commit: { only, andPush } })`.
    /// Routes to the matching sub-repository when the files belong to one, pre-selects only
    /// those committable files once status is available, and focuses the commit box.
    pub(crate) fn request_commit_for_files(&mut self, workspace_paths: &[String], and_push: bool) {
        if self.writing() {
            return;
        }
        let mut matched_subrepo: Option<String> = None;
        let mut sub_paths: Vec<String> = Vec::new();
        let mut all_in_same_subrepo = !workspace_paths.is_empty();
        for path in workspace_paths {
            if let Some((handle, sub_rel)) = self.resolve_subrepo_for_workspace_path(path) {
                if let Some(prev) = &matched_subrepo {
                    if prev != &handle {
                        all_in_same_subrepo = false;
                        break;
                    }
                } else {
                    matched_subrepo = Some(handle);
                }
                sub_paths.push(sub_rel);
            } else {
                all_in_same_subrepo = false;
                break;
            }
        }
        let (target_handle, only_paths) =
            if all_in_same_subrepo && let Some(handle) = matched_subrepo {
                self.select_subrepo(&handle);
                (Some(handle), Some(sub_paths))
            } else {
                if self.active_subrepo.is_some() && !matches!(self.status, Some(Snapshot::Empty)) {
                    self.return_to_root();
                }
                let only = (!workspace_paths.is_empty()).then(|| workspace_paths.to_vec());
                (None, only)
            };
        if self.status.is_some() || self.active_subrepo.is_some() {
            self.navigate(Page::Changes);
        } else {
            self.page = Page::Changes;
        }
        self.draft.focus_commit_input = true;
        self.draft.commit_and_push = and_push;
        self.pending_commit_ask = Some(PendingCommitAsk {
            subrepo_handle: target_handle,
            only_paths,
            and_push,
        });
        self.apply_pending_commit_ask();
    }

    fn apply_pending_commit_ask(&mut self) {
        let Some(ask) = self.pending_commit_ask.clone() else {
            return;
        };
        let case_insensitive = is_windows_workspace(&self.workspace);
        if let Some(handle) = ask.subrepo_handle.as_deref() {
            let Some(sub) = &mut self.active_subrepo else {
                self.pending_commit_ask = None;
                return;
            };
            if sub.handle != handle {
                self.pending_commit_ask = None;
                return;
            }
            let Some(repo) = sub.repo() else {
                return;
            };
            let chosen = match &ask.only_paths {
                None => selectable(&repo.files).collect(),
                Some(only) => {
                    let matched: BTreeSet<_> = repo
                        .files
                        .iter()
                        .filter(|f| {
                            f.status != Change::Conflicted
                                && only.iter().any(|target| {
                                    working_path_eq(&f.path, target, case_insensitive)
                                        || f.old_path.as_deref().is_some_and(|old| {
                                            working_path_eq(old, target, case_insensitive)
                                        })
                                })
                        })
                        .map(File::key)
                        .collect();
                    if matched.is_empty() {
                        selectable(&repo.files).collect()
                    } else {
                        matched
                    }
                }
            };
            sub.selected = chosen;
            sub.selection_initialized = true;
            self.draft.commit_and_push = ask.and_push;
            self.pending_commit_ask = None;
            return;
        }
        let Some(repo) = self.repo() else {
            return;
        };
        let workspace = self.workspace.clone();
        let chosen = match &ask.only_paths {
            None => selectable(&repo.files).collect(),
            Some(only) => {
                let mut matched = BTreeSet::new();
                for target in only {
                    if let Some(idx) = find_working_file(repo, &workspace, target)
                        && let Some(file) = repo.files.get(idx)
                        && file.status != Change::Conflicted
                    {
                        matched.insert(file.key());
                    }
                }
                if matched.is_empty() {
                    selectable(&repo.files).collect()
                } else {
                    matched
                }
            }
        };
        self.draft.selected = chosen;
        self.draft.initialized = true;
        self.draft.commit_and_push = ask.and_push;
        self.pending_commit_ask = None;
    }

    pub fn subrepo_toggle_diff(&mut self, index: usize) {
        if self.writing() || self.dialog.is_some() {
            return;
        }
        let Some(sub) = &mut self.active_subrepo else {
            return;
        };
        if !sub.toggle_diff(index) {
            return;
        }
        self.encoding_menu_open = false;
        if self.pending.is_some_and(|(_, r)| r == Request::SubrepoDiff) {
            self.pending = None;
        }
        if self.failure == Some(Request::SubrepoDiff) {
            self.failure = None;
        }
    }

    pub fn retry_read(&mut self) {
        if self.writing() {
            return;
        }
        self.failure = None;
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn dismiss_dialog(&mut self) {
        if self.writing() {
            return;
        }
        self.dialog = None;
        self.pending_push_check = None;
    }

    pub fn refresh(&mut self) {
        if self.writing() {
            return;
        }
        if self.diff_target.is_none()
            && self.active_subrepo.is_none()
            && self.page == Page::Changes
            && let Some(file) = self.expanded.and_then(|ix| self.files().get(ix))
        {
            self.reopen = Some(file.path.clone());
        }
        self.pending = None;
        self.pending_read_request = None;
        self.pending_push_check = None;
        self.queued_write = None;
        self.status = None;
        self.repo_meta = None;
        self.version = 0;
        self.failure = None;
        self.repositories = None;
        self.repositories_failed = false;
        self.repo_menu_open = false;
        self.active_subrepo = None;
        self.branches = None;
        self.graph = None;
        self.incoming = None;
        self.draft.incoming_open = false;
        self.stashes = None;
        self.pr = None;
        self.pr_merge = MergeState::default();
        self.pr_invalid_token_variable = None;
        self.commit_message_loading = false;
        self.details = None;
        self.commit_menu = None;
        self.dialog = None;
        self.expanded = None;
        self.diff = None;
        self.diff_encoding = None;
        self.encoding_menu_open = false;
        self.preview_encoding_menu_open = false;
        if let Some(preview) = &mut self.diff_preview {
            preview.reset_for_refresh();
        }
        if let Page::Commit { from_graph, .. } = self.page {
            self.page = if from_graph {
                Page::Graph
            } else {
                Page::Commits
            };
        }
    }

    pub fn navigate(&mut self, page: Page) {
        if self.writing() || self.status.is_none() {
            return;
        }
        if self.active_subrepo.is_some() {
            self.subrepo_navigate_full(page);
            return;
        }
        if self.page != page {
            self.list = None;
        }
        self.page = page;
        self.commit_menu = None;
        self.dialog = None;
        self.pending = None;
        self.failure = None;
        self.details = None;
        self.expanded = None;
        self.diff_target = None;
        self.diff = None;
        if let Some(graph) = &mut self.graph {
            graph.loading_more = false;
        }
        self.reset_list();
    }

    pub fn toggle_stash_open(&mut self) {
        if self.writing() {
            return;
        }
        self.draft.stash_open = !self.draft.stash_open;
        if self.failure == Some(Request::Stashes) {
            self.failure = None;
        }
    }

    pub fn open_stash_composer(&mut self) {
        if self.writing() {
            return;
        }
        let (tracked, untracked) = if let Some(sub) = &self.active_subrepo {
            let Some(repo) = sub.repo() else { return };
            if repo.blocked() || repo.oid.is_none() || !repo.has_stashable_changes(true) {
                return;
            }
            repo.tracked_and_untracked()
        } else {
            let Some(repo) = self.repo() else { return };
            if repo.blocked() || repo.oid.is_none() || !repo.has_stashable_changes(true) {
                return;
            }
            repo.tracked_and_untracked()
        };
        self.draft.stash_open = true;
        self.draft.stash_composing = !self.draft.stash_composing;
        if self.draft.stash_composing {
            self.draft.stash_include_untracked = tracked == 0 && untracked > 0;
        }
        if self.failure == Some(Request::Stashes) {
            self.failure = None;
        }
    }

    pub fn refresh_stashes(&mut self) {
        if self.writing() {
            return;
        }
        if let Some(sub) = &mut self.active_subrepo {
            sub.stashes = None;
        } else {
            self.stashes = None;
        }
        if self.failure == Some(Request::Stashes) {
            self.failure = None;
        }
        if self.pending.is_some_and(|(_, r)| r == Request::Stashes) {
            self.pending = None;
        }
    }

    pub fn refresh_pr(&mut self) {
        if self.writing() {
            return;
        }
        if self.draft.pr.verify_pending {
            self.draft.pr.verify_pending = false;
            if self.active_subrepo.is_some() {
                self.refresh_subrepo();
            } else {
                self.refresh();
            }
            return;
        }
        if let Some(sub) = &mut self.active_subrepo {
            sub.pr = None;
            sub.merge = MergeState::default();
        } else {
            self.pr = None;
            self.pr_merge = MergeState::default();
        }
        self.pr_invalid_token_variable = None;
        if matches!(self.dialog, Some(GitDialog::MergePr { .. })) {
            self.dialog = None;
        }
        if self.failure == Some(Request::PullRequest) {
            self.failure = None;
        }
        if self
            .pending
            .is_some_and(|(_, r)| matches!(r, Request::PullRequest | Request::MergeOptions))
        {
            self.pending = None;
        }
    }

    pub fn toggle_pr_base_menu(&mut self) {
        if self.writing() {
            return;
        }
        self.draft.pr.base_menu_open = !self.draft.pr.base_menu_open;
    }

    pub fn select_pr_base(&mut self, base: String) {
        if self.writing() {
            return;
        }
        self.draft.pr.base = Some(base);
        self.draft.pr.base_menu_open = false;
    }

    pub fn toggle_pr_draft(&mut self) {
        if self.writing() {
            return;
        }
        self.draft.pr.draft_pr = !self.draft.pr.draft_pr;
    }

    /// Upstream CreatePullRequest submits directly (pushing the branch first when needed)
    /// without an extra GPUI confirmation screen.
    pub fn submit_create_pr(&mut self, title: &str, body: &str) {
        if *self.active_page() != Page::PullRequest
            || self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || self.draft.pr.verify_pending
        {
            return;
        }
        let handle = self.active_handle().map(str::to_owned);
        let (blocked, branch, oid, behind) = if let Some(sub) = &self.active_subrepo {
            let Some(repo) = sub.repo() else { return };
            (
                repo.blocked(),
                repo.branch.as_deref(),
                repo.oid.as_deref(),
                repo.upstream.as_ref().map_or(0, |up| up.behind),
            )
        } else {
            let Some(repo) = self.repo() else { return };
            (
                repo.blocked(),
                repo.branch.as_deref(),
                repo.oid.as_deref(),
                repo.upstream.as_ref().map_or(0, |up| up.behind),
            )
        };
        if blocked || behind > 0 {
            return;
        }
        let Some(PullRequestView::None(info)) = self.active_pr_view() else {
            return;
        };
        if !info.can_create || info.block_reason.is_some() {
            return;
        }
        let Some(expected) = info.target.clone() else {
            return;
        };
        if branch != Some(expected.head_branch.as_str()) || oid != Some(expected.head_oid.as_str())
        {
            return;
        }
        let Some(base) = info
            .resolved_base(self.draft.pr.base.as_deref())
            .map(str::to_owned)
        else {
            return;
        };
        if info.is_same_branch(&base) {
            return;
        }
        let trimmed_title = title.trim();
        if trimmed_title.is_empty()
            || trimmed_title.encode_utf16().count() > MAX_PR_TITLE_CHARS
            || title.contains(['\0', '\r', '\n'])
            || body.encode_utf16().count() > MAX_PR_BODY_CHARS
            || body.contains('\0')
        {
            return;
        }
        let confirm_token = info.confirm_token.clone();
        self.draft.pr.base_menu_open = false;
        let mut payload = json!({
            "action": "createPr",
            "project": self.workspace,
            "version": self.version,
            "title": trimmed_title,
            "body": body,
            "base": base,
            "draft": self.draft.pr.draft_pr,
            "expected": expected.to_json(),
        });
        if let (Some(tok), Some(obj)) = (confirm_token, payload.as_object_mut()) {
            obj.insert("confirmToken".to_owned(), json!(tok));
        }
        let data = Self::attach_handle(payload, handle.as_deref());
        self.queued_write = Some(QueuedWrite {
            request: Request::CreatePr,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn request_pr_draft(&mut self, base: Option<&str>) {
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || self.draft.pr.drafting
        {
            return;
        }
        let resolved_base = base.map(str::to_owned).or_else(|| {
            let PullRequestView::None(info) = self.active_pr_view()? else {
                return None;
            };
            info.resolved_base(self.draft.pr.base.as_deref())
                .map(str::to_owned)
        });
        let Some(base_branch) = resolved_base else {
            return;
        };
        let handle = self.active_handle().map(str::to_owned);
        let head_branch = if let Some(sub) = &self.active_subrepo {
            sub.repo().and_then(|r| r.branch.clone())
        } else {
            self.repo().and_then(|r| r.branch.clone())
        }
        .unwrap_or_default();
        self.draft.pr.drafting = true;
        self.draft.pr.draft_error = None;
        self.draft.pr.drafted_for = Some((head_branch, base_branch.clone()));
        let payload = Self::attach_handle(
            json!({
                "action": "prDraft",
                "project": self.workspace,
                "version": self.version,
                "base": base_branch,
            }),
            handle.as_deref(),
        );
        self.pending_read_request = Some((Request::PrDraft, payload));
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn request_merge_options(&mut self) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let Some(PullRequestView::Pr(pr)) = self.active_pr_view() else {
            return;
        };
        if pr.state != PrState::Open {
            return;
        }
        let handle = self.active_handle().map(str::to_owned);
        let merge = self.active_merge_state_mut();
        merge.options = None;
        merge.failed = false;
        merge.unsupported = false;
        let payload = Self::attach_handle(
            json!({
                "action": "mergeOptions",
                "project": self.workspace,
                "version": self.version,
            }),
            handle.as_deref(),
        );
        self.pending_read_request = Some((Request::MergeOptions, payload));
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn select_merge_method(&mut self, method: MergeMethod) {
        if self.writing() {
            return;
        }
        self.active_merge_state_mut().selected_method = Some(method);
    }

    /// Upstream MergeDialog: strictly requires user confirmation before merging a pull request.
    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn review_merge_pr(&mut self) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let Some(PullRequestView::Pr(pr)) = self.active_pr_view() else {
            return;
        };
        if pr.state != PrState::Open {
            return;
        }
        let number = pr.number;
        let is_merge_request = pr.provider == HostingProvider::Gitlab;
        let merge = self.active_merge_state();
        let Some(opts) = &merge.options else { return };
        if opts.blocker.is_some() {
            return;
        }
        let Some(head_oid) = opts.head_oid.clone() else {
            return;
        };
        let base = opts.base.clone();
        let Some(method) = merge.resolved_method() else {
            return;
        };
        self.dialog = Some(GitDialog::MergePr {
            number,
            head_oid,
            base,
            method,
            is_merge_request,
        });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn confirm_merge_pr(&mut self) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let Some(GitDialog::MergePr {
            head_oid,
            base,
            method,
            ..
        }) = self.dialog.clone()
        else {
            return;
        };
        let handle = self.active_handle().map(str::to_owned);
        let payload = Self::attach_handle(
            json!({
                "action": "mergePr",
                "project": self.workspace,
                "version": self.version,
                "confirmed": true,
                "headOid": head_oid,
                "base": base,
                "method": method.as_str(),
            }),
            handle.as_deref(),
        );
        self.dialog = None;
        self.queued_write = Some(QueuedWrite {
            request: Request::MergePr,
            data: payload,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    pub fn request_more_graph(&mut self) {
        if self.writing() || self.pending.is_some() || *self.active_page() != Page::Graph {
            return;
        }
        let graph = if let Some(sub) = &mut self.active_subrepo {
            &mut sub.graph
        } else {
            &mut self.graph
        };
        if let Some(graph) = graph
            && graph.has_more
            && !graph.loading_more
        {
            graph.loading_more = true;
            self.failure = None;
        }
    }

    fn reset_list(&mut self) {
        let len = self.files().len();
        let list = ListState::new(len, ListAlignment::Top, px(100.));
        list.reset_with_uniform_height(len, px(30.));
        if let Some(previous) = self.list.take() {
            list.scroll_to(previous.logical_scroll_top());
        }
        self.list = Some(list);
    }

    pub fn toggle_diff(&mut self, index: usize) {
        if self.writing() || self.active_subrepo.is_some() || self.files().get(index).is_none() {
            return;
        }
        self.diff_target = None;
        let previous = self.expanded;
        self.expanded = (previous != Some(index)).then_some(index);
        self.diff = None;
        self.diff_encoding = None;
        self.encoding_menu_open = false;
        self.pending = None;
        self.failure = None;
        if let Some(list) = &self.list {
            if let Some(old) = previous {
                list.remeasure_items(old..old + 1);
            }
            if self.expanded.is_some() {
                list.remeasure_items(index..index + 1);
            }
        }
    }

    fn focus_working_diff(&mut self, target: &str) -> Option<usize> {
        self.active_subrepo = None;
        self.repo_menu_open = false;
        if self.page != Page::Changes {
            self.list = None;
        }
        self.page = Page::Changes;
        self.details = None;
        self.dialog = None;
        self.reopen = None;

        if let Some(Snapshot::Repo(repo)) = &self.status
            && let Some(index) = find_working_file(repo, &self.workspace, target)
        {
            let previous = self.expanded;
            self.diff_target = None;
            self.expanded = Some(index);
            self.diff = None;
            self.pending = None;
            self.failure = None;
            if self.list.is_none() {
                self.reset_list();
            }
            if let Some(list) = &self.list {
                if let Some(old) = previous
                    && old != index
                    && old < list.item_count()
                {
                    list.remeasure_items(old..old + 1);
                }
                if index < list.item_count() {
                    list.remeasure_items(index..index + 1);
                    list.scroll_to_reveal_item(index);
                }
            }
            return Some(index);
        }

        // Refresh once so recent agent edits or renames are checked against
        // live Git status instead of trusting a stale cached snapshot.
        self.diff_target = Some(target.to_owned());
        self.refresh();
        None
    }

    pub(crate) fn open_diff_preview(&mut self, target: &str) {
        if self.writing() {
            return;
        }
        let ci = is_windows_workspace(&self.workspace);
        let revision = match &self.diff_preview {
            Some(existing) if working_path_eq(&existing.workspace_path, target, ci) => {
                existing.revision
            }
            _ => {
                self.diff_preview_seq = self.diff_preview_seq.wrapping_add(1).max(1);
                self.diff_preview_seq
            }
        };
        if self.pending.is_some_and(|(_, r)| r != Request::Status) {
            self.pending = None;
        }
        if let Some(Snapshot::Repo(repo)) = &self.status
            && self.version != 0
            && let Some(index) = find_working_file(repo, &self.workspace, target)
        {
            let file = &repo.files[index];
            let mut preview = DiffPreview::new(target.to_owned(), revision, false);
            preview.resolved_version = self.version;
            preview.resolution = DiffPreviewResolution::Matched {
                repo_path: file.path.clone(),
                old_path: file.old_path.clone(),
                status: file.status,
                insertions: file.insertions,
                deletions: file.deletions,
            };
            self.diff_preview = Some(preview);
            return;
        }
        self.diff_preview = Some(DiffPreview::new(target.to_owned(), revision, true));
        if self.status.is_some() {
            // Refresh once so recent agent edits or renames are checked against
            // live Git status instead of trusting a stale cached snapshot.
            self.refresh();
        } else if self.failure == Some(Request::Status) {
            self.failure = None;
        }
    }

    pub(crate) fn open_subrepo_diff_preview(&mut self, handle: &str, repo_path: &str) {
        if self.writing() || handle.is_empty() || repo_path.is_empty() {
            return;
        }
        self.select_subrepo(handle);
        let Some(sub) = &self.active_subrepo else {
            return;
        };
        if sub.handle != handle {
            return;
        }
        let location = sub.location.clone();
        let workspace_path = subrepo_file_in_workspace(location.as_deref(), repo_path)
            .unwrap_or_else(|| repo_path.to_owned());
        let ci = is_windows_workspace(&self.workspace);
        let revision = match &self.diff_preview {
            Some(existing)
                if existing.subrepo_handle.as_deref() == Some(handle)
                    && existing
                        .subrepo_target_path
                        .as_deref()
                        .is_some_and(|p| working_path_eq(p, repo_path, ci)) =>
            {
                existing.revision
            }
            _ => {
                self.diff_preview_seq = self.diff_preview_seq.wrapping_add(1).max(1);
                self.diff_preview_seq
            }
        };
        if self
            .pending
            .is_some_and(|(_, r)| !matches!(r, Request::Status | Request::SubrepoStatus))
        {
            self.pending = None;
        }
        if let Some(repo) = sub.repo()
            && self.version != 0
            && let Some(index) = find_subrepo_working_file(repo, &self.workspace, repo_path)
        {
            let file = &repo.files[index];
            let mut preview = DiffPreview::new_subrepo(
                workspace_path,
                handle.to_owned(),
                location,
                repo_path.to_owned(),
                revision,
                false,
            );
            preview.resolved_version = self.version;
            preview.resolution = DiffPreviewResolution::Matched {
                repo_path: file.path.clone(),
                old_path: file.old_path.clone(),
                status: file.status,
                insertions: file.insertions,
                deletions: file.deletions,
            };
            self.diff_preview = Some(preview);
            return;
        }
        self.diff_preview = Some(DiffPreview::new_subrepo(
            workspace_path,
            handle.to_owned(),
            location,
            repo_path.to_owned(),
            revision,
            true,
        ));
        if self
            .active_subrepo
            .as_ref()
            .is_some_and(|s| s.status.is_some())
        {
            self.refresh_subrepo();
        } else if self.failure == Some(Request::SubrepoStatus) {
            self.failure = None;
        }
    }

    pub(crate) fn retry_diff_preview(&mut self) {
        if self.writing() {
            return;
        }
        if let Some(preview) = &mut self.diff_preview {
            preview.diff_failed = false;
            preview.diff = None;
        }
        if self.pending.is_some_and(|(_, r)| r == Request::PreviewDiff) {
            self.pending = None;
        }
    }

    pub(crate) fn clear_diff_preview(&mut self, id: usize, workspace: &str) {
        if !workspace.is_empty() {
            self.saved_diff_previews.remove(&(id, workspace.to_owned()));
        }
        if self.id == id && self.workspace == workspace {
            self.diff_preview = None;
            if self.pending.is_some_and(|(_, r)| r == Request::PreviewDiff) {
                self.pending = None;
            }
        }
    }

    pub(crate) fn diff_preview_path_for(&self, id: usize, workspace: &str) -> Option<&str> {
        if workspace.is_empty() {
            return None;
        }
        if self.id == id && self.workspace == workspace {
            self.diff_preview
                .as_ref()
                .map(|preview| preview.workspace_path.as_str())
        } else {
            self.saved_diff_previews
                .get(&(id, workspace.to_owned()))
                .map(String::as_str)
        }
    }

    pub(crate) fn diff_preview_matched_workspace_path(&self) -> Option<String> {
        let preview = self.diff_preview.as_ref()?;
        matches!(preview.resolution, DiffPreviewResolution::Matched { .. })
            .then(|| preview.workspace_path.clone())
    }

    pub(crate) fn diff_preview_matched_subrepo_target(&self) -> Option<(String, String)> {
        let preview = self.diff_preview.as_ref()?;
        let handle = preview.subrepo_handle.as_ref()?;
        let target = preview
            .matched_repo_path()
            .or(preview.subrepo_target_path.as_deref())?;
        Some((handle.clone(), target.to_owned()))
    }

    fn prepare_for_pane(&mut self, for_diff_pane: bool) {
        if self.writing() {
            return;
        }
        if for_diff_pane {
            if self.pending.is_some_and(|(_, r)| {
                !matches!(
                    r,
                    Request::Status | Request::SubrepoStatus | Request::PreviewDiff
                )
            }) {
                self.pending = None;
            }
        } else if self.pending.is_some_and(|(_, r)| r == Request::PreviewDiff) {
            self.pending = None;
        }
    }

    fn read_for_diff(&self) -> Option<(Request, Value)> {
        if self.workspace.is_empty() || self.writing() || self.pending.is_some() {
            return None;
        }
        if let Some((request, data)) = &self.pending_read_request {
            return Some((*request, data.clone()));
        }
        let project = &self.workspace;
        if self.status.is_none() {
            if self.failure == Some(Request::Status) {
                return None;
            }
            return Some((
                Request::Status,
                json!({"action":"status","project":project}),
            ));
        }
        let preview = self.diff_preview.as_ref()?;
        if let Some(handle) = preview.subrepo_handle.as_deref() {
            let sub = self
                .active_subrepo
                .as_ref()
                .filter(|s| s.handle == handle)?;
            if sub.status.is_none() {
                if self.failure == Some(Request::SubrepoStatus) || self.version == 0 {
                    return None;
                }
                return Some((
                    Request::SubrepoStatus,
                    json!({
                        "action":"subrepoStatus",
                        "project":project,
                        "version":self.version,
                        "handle":handle
                    }),
                ));
            }
            if preview.diff.is_some()
                || preview.diff_failed
                || self.version == 0
                || preview.resolved_version != self.version
            {
                return None;
            }
            sub.repo()?;
            let repo_path = preview.matched_repo_path()?;
            return Some((
                Request::PreviewDiff,
                json!({
                    "action":"diff",
                    "project":project,
                    "version":self.version,
                    "handle":handle,
                    "path":repo_path,
                    "oid":null
                }),
            ));
        }
        if preview.diff.is_some()
            || preview.diff_failed
            || self.version == 0
            || preview.resolved_version != self.version
        {
            return None;
        }
        self.repo()?;
        let repo_path = preview.matched_repo_path()?;
        Some((
            Request::PreviewDiff,
            json!({
                "action":"diff",
                "project":project,
                "version":self.version,
                "path":repo_path,
                "oid":null
            }),
        ))
    }

    pub fn select(&mut self, index: Option<usize>) {
        if self.writing() || self.dialog.is_some() {
            return;
        }
        if let Some(sub) = &mut self.active_subrepo {
            if sub.view_page != Page::Changes {
                return;
            }
            sub.select(index);
            return;
        }
        if self.page != Page::Changes {
            return;
        }
        let Some(Snapshot::Repo(repo)) = &self.status else {
            return;
        };
        toggle_selection(&repo.files, &mut self.draft.selected, index);
    }

    fn selected_committable_paths(&self) -> Option<(Vec<String>, Option<String>)> {
        let paths = self
            .active_repo_view()?
            .commit_paths(Some(self.active_selected()))?;
        Some((paths, self.active_handle().map(str::to_owned)))
    }

    /// Upstream CommitBox submits immediately without an extra confirmation dialog.
    pub fn submit_commit(&mut self, message: &str) {
        let message = message.trim();
        if *self.active_page() != Page::Changes
            || self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || message.is_empty()
            || message.contains('\0')
            || message.encode_utf16().count() > 65_536
        {
            return;
        }
        let Some((paths, handle)) = self.selected_committable_paths() else {
            return;
        };
        if !(1..=1000).contains(&paths.len()) {
            return;
        }
        let data = Self::attach_handle(
            json!({
                "action": "commit",
                "project": self.workspace,
                "version": self.version,
                "message": message,
                "paths": paths,
            }),
            handle.as_deref(),
        );
        self.queued_write = Some(QueuedWrite {
            request: Request::Commit,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn submit_commit_and_push(&mut self, message: &str, open_pr_after: bool) {
        let handle = self.active_handle().map(str::to_owned);
        self.submit_commit(message);
        if self.queued_write.is_some() {
            self.after_write = Some(FollowUpAction::PushAfterCommit {
                open_pr: open_pr_after,
                subrepo_handle: handle,
            });
        }
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn request_commit_message(&mut self) {
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || self.commit_message_loading
        {
            return;
        }
        let Some((paths, handle)) = self.selected_committable_paths() else {
            return;
        };
        if !(1..=1000).contains(&paths.len()) {
            return;
        }
        self.commit_message_loading = true;
        let data = Self::attach_handle(
            json!({
                "action": "commitMessage",
                "project": self.workspace,
                "version": self.version,
                "paths": paths,
            }),
            handle.as_deref(),
        );
        self.pending_read_request = Some((Request::CommitMessage, data));
    }

    /// Upstream DiscardDialog: destructive discard strictly requires explicit confirmation.
    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn review_discard_selected(&mut self) {
        if *self.active_page() != Page::Changes
            || self.writing()
            || self.version == 0
            || self.workspace.is_empty()
        {
            return;
        }
        let Some(repo) = self.active_repo_view().filter(|r| !r.blocked()) else {
            return;
        };
        let entries: Vec<_> = selectable(repo.files)
            .filter(|key| self.active_selected().contains(key))
            .collect();
        if !(1..=1000).contains(&entries.len()) {
            return;
        }
        self.dialog = Some(GitDialog::Discard { entries });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn review_discard_file(&mut self, index: usize) {
        if *self.active_page() != Page::Changes
            || self.writing()
            || self.version == 0
            || self.workspace.is_empty()
        {
            return;
        }
        let entry = self
            .active_repo_view()
            .filter(|r| !r.blocked())
            .and_then(|r| r.files.get(index))
            .filter(|f| f.status != Change::Conflicted)
            .map(File::key);
        let Some(entry) = entry else { return };
        self.dialog = Some(GitDialog::Discard {
            entries: vec![entry],
        });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn confirm_discard(&mut self) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let Some(GitDialog::Discard { entries }) = self.dialog.clone() else {
            return;
        };
        if entries.is_empty() {
            return;
        }
        let handle = self.active_handle().map(str::to_owned);
        let data = Self::attach_handle(
            json!({
                "action": "discard",
                "project": self.workspace,
                "version": self.version,
                "confirmed": true,
                "entries": entries,
            }),
            handle.as_deref(),
        );
        self.dialog = None;
        self.queued_write = Some(QueuedWrite {
            request: Request::Discard,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    pub fn open_branch_switcher(&mut self) {
        self.branch_switcher.open = true;
        self.branch_switcher.creating = false;
        self.branch_switcher.clear_search = true;
        self.branch_switcher.focus_search = true;
        self.branch_switcher.picked_worktree = None;
        if self.failure == Some(Request::Branches) {
            self.failure = None;
        }
        if let Some(sub) = &mut self.active_subrepo {
            sub.branches = None;
        } else {
            self.branches = None;
        }
    }

    pub fn close_branch_switcher(&mut self) {
        self.branch_switcher.open = false;
        self.branch_switcher.creating = false;
        self.branch_switcher.clear_search = true;
        self.branch_switcher.focus_search = false;
        self.branch_switcher.picked_worktree = None;
        self.branch_switcher.on_close = None;
    }

    pub fn start_branch_switcher_create(&mut self) {
        self.branch_switcher.creating = true;
        self.branch_switcher.clear_search = true;
        self.branch_switcher.focus_search = true;
    }

    pub fn cancel_branch_switcher_create(&mut self) {
        self.branch_switcher.creating = false;
        self.branch_switcher.clear_search = true;
        self.branch_switcher.focus_search = true;
    }

    pub fn retry_branch_switcher_load(&mut self) {
        if self.failure == Some(Request::Branches) {
            self.failure = None;
        }
        if let Some(sub) = &mut self.active_subrepo {
            sub.branches = None;
        } else {
            self.branches = None;
        }
    }

    /// Switches directly to a selectable local branch from any view (e.g. top-bar
    /// `BranchSwitcher`) without requiring `Page::Branches` or opening the Git pane.
    pub fn switch_branch_by_name(&mut self, branch: &str) -> bool {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return false;
        }
        let (blocked, matched) = if let Some(sub) = &self.active_subrepo {
            let Some(repo) = sub.repo() else {
                return false;
            };
            let found = sub
                .branches
                .as_ref()
                .and_then(|list| {
                    list.branches
                        .iter()
                        .find(|b| b.name == branch && b.selectable && !b.current && !b.remote)
                })
                .map(|b| b.name.clone());
            (repo.blocked(), found)
        } else {
            let Some(repo) = self.repo() else {
                return false;
            };
            let found = self
                .branches
                .as_ref()
                .and_then(|list| {
                    list.branches
                        .iter()
                        .find(|b| b.name == branch && b.selectable && !b.current && !b.remote)
                })
                .map(|b| b.name.clone());
            (repo.blocked(), found)
        };
        if blocked {
            return false;
        }
        let Some(name) = matched else {
            return false;
        };
        self.queue_switch(name, false);
        true
    }

    /// Upstream BranchSwitcher switches branches immediately without a confirmation dialog.
    /// If local changes conflict, the host returns `dirtyConflict` and GPUI opens `DirtyConflict`.
    pub fn review_switch(&mut self, index: usize) {
        if *self.active_page() != Page::Branches
            || self.writing()
            || self.version == 0
            || self.workspace.is_empty()
        {
            return;
        }
        let (blocked, branch_name) = if let Some(sub) = &self.active_subrepo {
            let Some(repo) = sub.repo() else { return };
            let name = sub
                .branches
                .as_ref()
                .and_then(|b| b.branches.get(index))
                .filter(|b| b.selectable && !b.current && !b.remote)
                .map(|b| b.name.clone());
            (repo.blocked(), name)
        } else {
            let Some(repo) = self.repo() else { return };
            let name = self
                .branches
                .as_ref()
                .and_then(|b| b.branches.get(index))
                .filter(|b| b.selectable && !b.current && !b.remote)
                .map(|b| b.name.clone());
            (repo.blocked(), name)
        };
        if blocked {
            return;
        }
        let Some(branch) = branch_name else { return };
        self.queue_switch(branch, false);
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn create_branch(&mut self, branch: &str) {
        let branch = branch.trim();
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || !is_valid_branch_name(branch)
        {
            return;
        }
        let blocked = if let Some(sub) = &self.active_subrepo {
            sub.repo().is_none_or(SubRepo::blocked)
        } else {
            self.repo().is_none_or(Repo::blocked)
        };
        if blocked {
            return;
        }
        self.dialog = None;
        self.queue_switch(branch.to_owned(), true);
    }

    fn queue_switch(&mut self, branch: String, create: bool) {
        let handle = self.active_handle().map(str::to_owned);
        let request = if create {
            Request::CreateBranch
        } else {
            Request::Switch
        };
        let data = Self::attach_handle(
            json!({
                "action": "switch",
                "project": self.workspace,
                "version": self.version,
                "branch": branch,
                "create": create,
            }),
            handle.as_deref(),
        );
        self.queued_write = Some(QueuedWrite {
            request,
            data,
            subrepo_handle: handle,
            dirty_retry_op: Some(DirtyConflictOp::Switch { branch, create }),
        });
    }

    /// Upstream StashSection saves a stash immediately without an extra confirmation dialog.
    pub fn review_stash_push(&mut self, message: &str, include_untracked: bool) {
        if *self.active_page() != Page::Changes
            || self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || message.contains('\0')
            || message.contains('\r')
            || message.contains('\n')
            || message.encode_utf16().count() > MAX_STASH_MESSAGE_CHARS
        {
            return;
        }
        let eligible = if let Some(sub) = &self.active_subrepo {
            sub.repo()
                .is_some_and(|r| r.has_stashable_changes(include_untracked))
        } else {
            self.repo()
                .is_some_and(|r| r.has_stashable_changes(include_untracked))
        };
        if !eligible {
            return;
        }
        let trimmed = message.trim();
        let note = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        let handle = self.active_handle().map(str::to_owned);
        let data = Self::attach_handle(
            json!({
                "action": "stashPush",
                "project": self.workspace,
                "version": self.version,
                "message": note,
                "includeUntracked": include_untracked,
            }),
            handle.as_deref(),
        );
        self.queued_write = Some(QueuedWrite {
            request: Request::StashPush,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    /// Upstream StashSection applies a stash immediately without an extra confirmation dialog.
    pub fn review_stash_apply(&mut self, index: usize) {
        self.queue_stash_restore(index, false);
    }

    /// Upstream StashSection pops a stash immediately without an extra confirmation dialog.
    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn stash_pop(&mut self, index: usize) {
        self.queue_stash_restore(index, true);
    }

    fn queue_stash_restore(&mut self, index: usize, pop: bool) {
        if *self.active_page() != Page::Changes
            || self.writing()
            || self.version == 0
            || self.workspace.is_empty()
        {
            return;
        }
        let (blocked, entry, handle) = if let Some(sub) = &self.active_subrepo {
            let blocked = sub.repo().is_none_or(SubRepo::blocked);
            let entry = sub
                .stashes
                .as_ref()
                .and_then(|s| s.entries.get(index))
                .cloned();
            (blocked, entry, Some(sub.handle.clone()))
        } else {
            let blocked = self.repo().is_none_or(Repo::blocked);
            let entry = self
                .stashes
                .as_ref()
                .and_then(|s| s.entries.get(index))
                .cloned();
            (blocked, entry, None)
        };
        if blocked {
            return;
        }
        let Some(entry) = entry else { return };
        let (request, action) = if pop {
            (Request::StashPop, "stashPop")
        } else {
            (Request::StashApply, "stashApply")
        };
        let data = Self::attach_handle(
            json!({
                "action": action,
                "project": self.workspace,
                "version": self.version,
                "ref": entry.stash_ref,
                "oid": entry.oid,
            }),
            handle.as_deref(),
        );
        self.queued_write = Some(QueuedWrite {
            request,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    /// Upstream DropStashDialog: destructive stash drop strictly requires explicit confirmation.
    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn review_stash_drop(&mut self, index: usize) {
        if *self.active_page() != Page::Changes
            || self.writing()
            || self.version == 0
            || self.workspace.is_empty()
        {
            return;
        }
        let entry = if let Some(sub) = &self.active_subrepo {
            sub.stashes
                .as_ref()
                .and_then(|s| s.entries.get(index))
                .cloned()
        } else {
            self.stashes
                .as_ref()
                .and_then(|s| s.entries.get(index))
                .cloned()
        };
        let Some(entry) = entry else { return };
        self.dialog = Some(GitDialog::DropStash {
            stash_ref: entry.stash_ref,
            oid: entry.oid,
            message: entry.message,
        });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn confirm_stash_drop(&mut self) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let Some(GitDialog::DropStash { stash_ref, oid, .. }) = self.dialog.clone() else {
            return;
        };
        let handle = self.active_handle().map(str::to_owned);
        let data = Self::attach_handle(
            json!({
                "action": "stashDrop",
                "project": self.workspace,
                "version": self.version,
                "confirmed": true,
                "ref": stash_ref,
                "oid": oid,
            }),
            handle.as_deref(),
        );
        self.dialog = None;
        self.queued_write = Some(QueuedWrite {
            request: Request::StashDrop,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    /// Upstream FetchButton fetches immediately without an extra confirmation dialog.
    pub fn review_fetch(&mut self) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let (remote, handle) = if let Some(sub) = &self.active_subrepo {
            (
                sub.repo().and_then(SubRepo::fetch_remote),
                Some(sub.handle.clone()),
            )
        } else {
            (self.repo().and_then(Repo::fetch_remote), None)
        };
        let Some(remote) = remote else { return };
        let data = Self::attach_handle(
            json!({
                "action": "fetch",
                "project": self.workspace,
                "version": self.version,
                "remote": remote,
            }),
            handle.as_deref(),
        );
        self.queued_write = Some(QueuedWrite {
            request: Request::Fetch,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    /// Upstream Pull executes immediately; local-changes conflicts open `DirtyConflict`.
    pub fn review_pull(&mut self) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let (upstream, handle) = if let Some(sub) = &self.active_subrepo {
            (
                sub.repo()
                    .and_then(SubRepo::can_pull)
                    .map(|(u, _)| u.to_owned()),
                Some(sub.handle.clone()),
            )
        } else {
            (
                self.repo()
                    .and_then(Repo::can_pull)
                    .map(|(u, _)| u.to_owned()),
                None,
            )
        };
        let Some(upstream) = upstream else { return };
        self.queue_pull(upstream, handle);
    }

    fn queue_pull(&mut self, upstream: String, handle: Option<String>) {
        let data = Self::attach_handle(
            json!({
                "action": "pull",
                "project": self.workspace,
                "version": self.version,
                "upstream": upstream,
            }),
            handle.as_deref(),
        );
        self.queued_write = Some(QueuedWrite {
            request: Request::Pull,
            data,
            subrepo_handle: handle,
            dirty_retry_op: Some(DirtyConflictOp::Pull { upstream }),
        });
    }

    /// Upstream `pushNow`: opens PublishRepo when no remote exists; otherwise checks unpushed tags
    /// via `pushTags`, confirming only for default branch, tags, or branch publish, and pushing
    /// immediately on ordinary feature branches.
    pub fn push_now(&mut self) {
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || self.pending_push_check.is_some()
        {
            return;
        }
        let handle = self.active_handle().map(str::to_owned);
        if let Some(sub) = &self.active_subrepo {
            let Some(repo) = sub.repo() else { return };
            if matches!(repo.push, Some(PushTarget::NoRemote))
                && !repo.blocked()
                && !repo.detached
                && repo.branch.is_some()
                && repo.oid.is_some()
            {
                let suggested = sub.name.clone();
                self.draft.pending_publish_repo_name = Some(suggested.clone());
                self.dialog = Some(GitDialog::PublishRepo {
                    suggested_name: suggested,
                    visibility: RepoVisibility::Private,
                });
                return;
            }
            let Some((remote, branch, set_upstream)) = repo.can_push() else {
                if matches!(repo.push, Some(PushTarget::UnknownRemote))
                    && !repo.blocked()
                    && !repo.detached
                    && repo.upstream.is_none()
                    && repo.oid.is_some()
                    && let Some(branch) = repo.branch.clone()
                {
                    let remotes = sub
                        .branches
                        .as_ref()
                        .map(|b| b.remotes.clone())
                        .unwrap_or_default();
                    if let Some(first) = remotes.first().cloned() {
                        self.dialog = Some(GitDialog::PublishBranch {
                            remote: first.name.clone(),
                            branch: branch.clone(),
                            remotes,
                            tags: Vec::new(),
                        });
                        self.request_dialog_push_tags(&first.name, &branch);
                    }
                }
                return;
            };
            let ahead = repo
                .upstream
                .as_ref()
                .map_or(repo.commits.len(), |up| up.ahead);
            let to_default_branch = repo.pushes_to_default(branch);
            self.pending_push_check = Some(PendingPushCheck {
                remote: remote.to_owned(),
                branch: branch.to_owned(),
                ahead,
                set_upstream,
                to_default_branch,
                subrepo_handle: handle,
            });
            return;
        }

        let Some(repo) = self.repo() else { return };
        if matches!(repo.push, Some(PushTarget::NoRemote))
            && !repo.blocked()
            && !repo.detached
            && repo.branch.is_some()
            && repo.oid.is_some()
        {
            let suggested_name = self
                .workspace
                .rsplit(['/', '\\'])
                .find(|s| !s.is_empty())
                .unwrap_or("repository")
                .to_owned();
            self.draft.pending_publish_repo_name = Some(suggested_name.clone());
            self.dialog = Some(GitDialog::PublishRepo {
                suggested_name,
                visibility: RepoVisibility::Private,
            });
            return;
        }
        let Some((remote, branch, set_upstream)) = repo.can_push() else {
            if matches!(repo.push, Some(PushTarget::UnknownRemote))
                && !repo.blocked()
                && !repo.detached
                && repo.upstream.is_none()
                && repo.oid.is_some()
                && let Some(branch) = repo.branch.clone()
            {
                let remotes = self
                    .branches
                    .as_ref()
                    .map(|b| b.remotes.clone())
                    .unwrap_or_default();
                if let Some(first) = remotes.first().cloned() {
                    self.dialog = Some(GitDialog::PublishBranch {
                        remote: first.name.clone(),
                        branch: branch.clone(),
                        remotes,
                        tags: Vec::new(),
                    });
                    self.request_dialog_push_tags(&first.name, &branch);
                }
            }
            return;
        };
        let ahead = repo
            .upstream
            .as_ref()
            .map_or(repo.commits.len(), |up| up.ahead);
        let to_default_branch = self
            .repo_meta
            .as_ref()
            .and_then(|m| m.default_branch.as_deref())
            == Some(branch);
        self.pending_push_check = Some(PendingPushCheck {
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            ahead,
            set_upstream,
            to_default_branch,
            subrepo_handle: None,
        });
    }

    fn resolve_push_check(&mut self, check: PendingPushCheck, tags: Vec<PushTag>) {
        if check.set_upstream {
            let remotes = if let Some(sub) = &self.active_subrepo {
                sub.branches
                    .as_ref()
                    .map(|b| b.remotes.clone())
                    .unwrap_or_default()
            } else {
                self.branches
                    .as_ref()
                    .map(|b| b.remotes.clone())
                    .unwrap_or_default()
            };
            self.dialog = Some(GitDialog::PublishBranch {
                remote: check.remote,
                branch: check.branch,
                remotes,
                tags,
            });
            return;
        }
        if check.to_default_branch || !tags.is_empty() {
            self.dialog = Some(GitDialog::ConfirmPush {
                remote: check.remote,
                branch: check.branch,
                ahead: check.ahead,
                to_default_branch: check.to_default_branch,
                tags,
            });
            return;
        }
        // Ordinary non-default push with no unpushed tags executes immediately (upstream parity).
        let data = Self::attach_handle(
            json!({
                "action": "push",
                "project": self.workspace,
                "version": self.version,
                "remote": check.remote,
                "branch": check.branch,
            }),
            check.subrepo_handle.as_deref(),
        );
        self.queued_write = Some(QueuedWrite {
            request: Request::Push,
            data,
            subrepo_handle: check.subrepo_handle,
            dirty_retry_op: None,
        });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn confirm_push_dialog(&mut self, include_tags: bool) {
        if self.writing() || self.version == 0 || self.workspace.is_empty() {
            return;
        }
        let Some(GitDialog::ConfirmPush {
            remote,
            branch,
            tags,
            ..
        }) = self.dialog.clone()
        else {
            return;
        };
        let handle = self.active_handle().map(str::to_owned);
        let mut payload = json!({
            "action": "push",
            "project": self.workspace,
            "version": self.version,
            "confirmed": true,
            "remote": remote,
            "branch": branch,
        });
        if include_tags && !tags.is_empty() {
            let names: Vec<String> = tags.into_iter().map(|t| t.name).collect();
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("tags".to_owned(), json!(names));
            }
        }
        self.dialog = None;
        self.queued_write = Some(QueuedWrite {
            request: Request::Push,
            data: Self::attach_handle(payload, handle.as_deref()),
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn confirm_publish_branch(&mut self, remote: &str, include_tags: bool) {
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || remote.is_empty()
            || remote.starts_with('-')
        {
            return;
        }
        let Some(GitDialog::PublishBranch { tags, .. }) = self.dialog.clone() else {
            return;
        };
        let handle = self.active_handle().map(str::to_owned);
        let mut payload = json!({
            "action": "publishBranch",
            "project": self.workspace,
            "version": self.version,
            "confirmed": true,
            "remote": remote,
        });
        if include_tags && !tags.is_empty() {
            let names: Vec<String> = tags.into_iter().map(|t| t.name).collect();
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("tags".to_owned(), json!(names));
            }
        }
        self.dialog = None;
        self.queued_write = Some(QueuedWrite {
            request: Request::PublishBranch,
            data: Self::attach_handle(payload, handle.as_deref()),
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn confirm_publish_repo(&mut self, name: &str, visibility: RepoVisibility) {
        let name = name.trim();
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || !is_valid_repo_name(name)
        {
            return;
        }
        if !matches!(self.dialog, Some(GitDialog::PublishRepo { .. })) {
            return;
        }
        let handle = self.active_handle().map(str::to_owned);
        let data = Self::attach_handle(
            json!({
                "action": "publishRepo",
                "project": self.workspace,
                "version": self.version,
                "confirmed": true,
                "name": name,
                "visibility": visibility.as_str(),
            }),
            handle.as_deref(),
        );
        self.dialog = None;
        self.queued_write = Some(QueuedWrite {
            request: Request::PublishRepo,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    /// Upstream DirtyConflictForm: stashes changes and automatically continues the blocked
    /// switch or pull once the fresh repository status arrives.
    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn confirm_dirty_conflict(&mut self, message: &str, include_untracked: bool) {
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || message.contains('\0')
            || message.contains('\r')
            || message.contains('\n')
            || message.encode_utf16().count() > MAX_STASH_MESSAGE_CHARS
        {
            return;
        }
        let Some(GitDialog::DirtyConflict { operation, .. }) = self.dialog.clone() else {
            return;
        };
        let handle = self.active_handle().map(str::to_owned);
        let trimmed = message.trim();
        let note = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        self.dialog = None;
        self.after_write = Some(FollowUpAction::RetryAfterStash {
            operation,
            subrepo_handle: handle.clone(),
        });
        let data = Self::attach_handle(
            json!({
                "action": "stashPush",
                "project": self.workspace,
                "version": self.version,
                "message": note,
                "includeUntracked": include_untracked,
            }),
            handle.as_deref(),
        );
        self.queued_write = Some(QueuedWrite {
            request: Request::StashPush,
            data,
            subrepo_handle: handle,
            dirty_retry_op: None,
        });
    }

    #[allow(dead_code)] // Exposed for UI pane wiring.
    pub fn request_incoming(&mut self, from: &str) {
        if self.writing()
            || self.version == 0
            || self.workspace.is_empty()
            || !matches!(from, "upstream" | "base")
        {
            return;
        }
        let handle = self.active_handle().map(str::to_owned);
        let data = Self::attach_handle(
            json!({
                "action": "incoming",
                "project": self.workspace,
                "version": self.version,
                "from": from,
            }),
            handle.as_deref(),
        );
        self.pending_read_request = Some((Request::Incoming, data));
    }

    fn read(&self) -> Option<(Request, Value)> {
        if self.workspace.is_empty()
            || self.writing()
            || self.pending.is_some()
            || self.queued_write.is_some()
            || self.failure.is_some()
        {
            return None;
        }
        let project = &self.workspace;
        let version = self.version;
        if let Some((request, data)) = &self.pending_read_request {
            return Some((*request, data.clone()));
        }
        if let Some(check) = &self.pending_push_check
            && version != 0
        {
            return Some((
                Request::PushTags,
                Self::attach_handle(
                    json!({
                        "action": "pushTags",
                        "project": project,
                        "version": version,
                        "remote": check.remote,
                        "branch": check.branch,
                    }),
                    check.subrepo_handle.as_deref(),
                ),
            ));
        }
        if self.dialog.is_some() {
            return None;
        }
        if self.status.is_none() {
            return Some((
                Request::Status,
                json!({"action":"status","project":project}),
            ));
        }
        if self.want_repositories
            && self.repositories.is_none()
            && !self.repositories_failed
            && version != 0
            && matches!(self.status, Some(Snapshot::Repo(_) | Snapshot::Empty))
        {
            return Some((
                Request::Repositories,
                json!({"action":"repositories","project":project,"version":version}),
            ));
        }
        if let Some(sub) = &self.active_subrepo {
            if version == 0 {
                return None;
            }
            if sub.status.is_none() {
                return Some((
                    Request::SubrepoStatus,
                    json!({
                        "action":"subrepoStatus","project":project,
                        "version":version,"handle":sub.handle
                    }),
                ));
            }
            sub.repo()?;
            let handle = Some(sub.handle.as_str());
            if self.branch_switcher.open && sub.branches.is_none() {
                return Some((
                    Request::Branches,
                    Self::attach_handle(
                        json!({"action":"branches","project":project,"version":version}),
                        handle,
                    ),
                ));
            }
            return match &sub.view_page {
                Page::Branches if sub.branches.is_none() => Some((
                    Request::Branches,
                    Self::attach_handle(
                        json!({"action":"branches","project":project,"version":version}),
                        handle,
                    ),
                )),
                Page::Graph if sub.graph.is_none() => Some((
                    Request::Graph,
                    Self::attach_handle(
                        json!({
                            "action":"graph","project":project,"version":version,
                            "limit":GRAPH_PAGE_LIMIT,"skip":0
                        }),
                        handle,
                    ),
                )),
                Page::Graph
                    if sub
                        .graph
                        .as_ref()
                        .is_some_and(|g| g.loading_more && g.has_more) =>
                {
                    let skip = sub.graph.as_ref()?.next_skip;
                    Some((
                        Request::Graph,
                        Self::attach_handle(
                            json!({
                                "action":"graph","project":project,"version":version,
                                "limit":GRAPH_PAGE_LIMIT,"skip":skip
                            }),
                            handle,
                        ),
                    ))
                }
                Page::PullRequest if sub.pr.is_none() => Some((
                    Request::PullRequest,
                    Self::attach_handle(
                        json!({"action":"pr","project":project,"version":version}),
                        handle,
                    ),
                )),
                Page::PullRequest
                    if matches!(
                        &sub.pr,
                        Some(PullRequestView::Pr(pr)) if pr.state == PrState::Open
                    ) && sub.merge.options.is_none()
                        && !sub.merge.unsupported
                        && !sub.merge.failed =>
                {
                    Some((
                        Request::MergeOptions,
                        Self::attach_handle(
                            json!({"action":"mergeOptions","project":project,"version":version}),
                            handle,
                        ),
                    ))
                }
                Page::Commit { oid, .. } if sub.details.is_none() => Some((
                    Request::SubrepoDetails,
                    json!({
                        "action":"subrepoDetails","project":project,
                        "version":version,"handle":sub.handle,"oid":oid
                    }),
                )),
                Page::Changes if self.draft.stash_open && sub.stashes.is_none() => Some((
                    Request::Stashes,
                    Self::attach_handle(
                        json!({"action":"stashes","project":project,"version":version}),
                        handle,
                    ),
                )),
                _ if sub.diff.is_none() => {
                    let file = sub.files().get(sub.expanded?)?;
                    let oid = match &sub.view_page {
                        Page::Commit { oid, .. } => Some(oid),
                        _ => None,
                    };
                    Some((
                        Request::SubrepoDiff,
                        json!({
                            "action":"subrepoDiff","project":project,
                            "version":version,"handle":sub.handle,
                            "path":file.path,"oid":oid
                        }),
                    ))
                }
                _ => None,
            };
        }
        self.repo()?;
        if self.branch_switcher.open && self.branches.is_none() {
            return Some((
                Request::Branches,
                json!({"action":"branches","project":project,"version":version}),
            ));
        }
        match &self.page {
            Page::Branches if self.branches.is_none() => Some((
                Request::Branches,
                json!({"action":"branches","project":project,"version":version}),
            )),
            Page::Graph if self.graph.is_none() => Some((
                Request::Graph,
                json!({
                    "action":"graph","project":project,"version":version,
                    "limit":GRAPH_PAGE_LIMIT,"skip":0
                }),
            )),
            Page::Graph
                if self
                    .graph
                    .as_ref()
                    .is_some_and(|g| g.loading_more && g.has_more) =>
            {
                let skip = self.graph.as_ref()?.next_skip;
                Some((
                    Request::Graph,
                    json!({
                        "action":"graph","project":project,"version":version,
                        "limit":GRAPH_PAGE_LIMIT,"skip":skip
                    }),
                ))
            }
            Page::PullRequest if self.pr.is_none() => Some((
                Request::PullRequest,
                json!({"action":"pr","project":project,"version":version}),
            )),
            Page::PullRequest
                if matches!(
                    &self.pr,
                    Some(PullRequestView::Pr(pr)) if pr.state == PrState::Open
                ) && self.pr_merge.options.is_none()
                    && !self.pr_merge.unsupported
                    && !self.pr_merge.failed =>
            {
                Some((
                    Request::MergeOptions,
                    json!({"action":"mergeOptions","project":project,"version":version}),
                ))
            }
            Page::Commit { oid, .. } if self.details.is_none() => Some((
                Request::Details,
                json!({"action":"details","project":project,"version":version,"oid":oid}),
            )),
            Page::Changes if self.draft.stash_open && self.stashes.is_none() => Some((
                Request::Stashes,
                json!({"action":"stashes","project":project,"version":version}),
            )),
            _ if self.diff.is_none() => {
                let file = self.files().get(self.expanded?)?;
                let oid = match &self.page {
                    Page::Commit { oid, .. } => Some(oid),
                    _ => None,
                };
                Some((
                    Request::Diff,
                    json!({"action":"diff","project":project,
                    "version":version,"path":file.path,"oid":oid}),
                ))
            }
            _ => None,
        }
    }

    fn accepts(&self, id: usize, workspace: &str, token: u32) -> Option<Request> {
        let (pending, request) = self.pending?;
        (self.id == id && self.workspace == workspace && pending == token && token != 0)
            .then_some(request)
    }

    fn invalidate(&mut self, data: &Value) -> bool {
        if data["project"] != self.workspace {
            return false;
        }
        if data["action"] == "deepScanProgress" {
            if let Ok(progress) = serde_json::from_value::<DeepScanProgress>(data.clone()) {
                self.deep_scan = (!progress.done).then_some(progress);
                return true;
            }
            return false;
        }
        if self.writing() {
            return false;
        }
        if data["action"] == "prChanged" {
            if self.version != 0 && data["version"] == self.version {
                if let Some(handle) = data["handle"].as_str() {
                    if let Some(sub) = &mut self.active_subrepo
                        && sub.handle == handle
                    {
                        sub.pr = None;
                        sub.merge = MergeState::default();
                        return true;
                    }
                } else {
                    self.pr = None;
                    self.pr_merge = MergeState::default();
                    return true;
                }
            }
            return false;
        }
        if data["action"] == "subrepoChanged" {
            if self.version != 0
                && data["version"] == self.version
                && let Some(sub) = &mut self.active_subrepo
                && data["handle"] == sub.handle
            {
                sub.refresh();
                if matches!(self.dialog, Some(GitDialog::Discard { .. })) {
                    self.dialog = None;
                }
                if self.pending.is_some_and(|(_, r)| r.is_subrepo()) {
                    self.pending = None;
                }
                if self.failure.is_some_and(Request::is_subrepo) {
                    self.failure = None;
                }
                return true;
            }
            return false;
        }
        let current = self.version != 0 && data["version"] == self.version;
        let loading = self
            .pending
            .is_some_and(|(token, r)| r == Request::Status && data["version"] == token);
        if data["action"] != "changed" || (!current && !loading) {
            return false;
        }
        self.refresh();
        true
    }

    fn run_after_write(&mut self, expected_subrepo: Option<&str>) {
        let matches = match &self.after_write {
            Some(
                FollowUpAction::PushAfterCommit { subrepo_handle, .. }
                | FollowUpAction::RetryAfterStash { subrepo_handle, .. }
                | FollowUpAction::DefaultBranchPrGuide { subrepo_handle, .. },
            ) => subrepo_handle.as_deref() == expected_subrepo,
            None => false,
        };
        if !matches {
            return;
        }
        let Some(action) = self.after_write.take() else {
            return;
        };
        match action {
            FollowUpAction::PushAfterCommit { open_pr, .. } => {
                if open_pr {
                    if let Some(sub) = &mut self.active_subrepo {
                        sub.navigate_full(Page::PullRequest);
                    } else {
                        self.page = Page::PullRequest;
                    }
                }
                self.push_now();
            }
            FollowUpAction::RetryAfterStash {
                operation,
                subrepo_handle,
            } => match operation {
                DirtyConflictOp::Switch { branch, create } => {
                    self.queue_switch(branch, create);
                }
                DirtyConflictOp::Pull { upstream } => {
                    self.queue_pull(upstream, subrepo_handle);
                }
            },
            FollowUpAction::DefaultBranchPrGuide {
                commit_message,
                base_branch,
                subrepo_handle,
                stage,
            } => match stage {
                PrGuideFollowUpStage::CommitThenPush => {
                    let Some(committable) = self
                        .active_repo_view()
                        .and_then(|repo| repo.commit_paths(None))
                    else {
                        self.draft.pr.guide.phase = None;
                        self.draft.pr.guide.failed_step = Some(DefaultBranchPrStep::Commit);
                        self.draft.pr.guide.error = Some("step_failed".to_owned());
                        return;
                    };
                    if let Some(msg) = commit_message.filter(|m| !m.trim().is_empty())
                        && !committable.is_empty()
                    {
                        self.draft.pr.guide.phase = Some(DefaultBranchPrStep::Commit);
                        self.after_write = Some(FollowUpAction::DefaultBranchPrGuide {
                            commit_message: None,
                            base_branch,
                            subrepo_handle: subrepo_handle.clone(),
                            stage: PrGuideFollowUpStage::PushOnly,
                        });
                        let data = Self::attach_handle(
                            json!({
                                "action": "commit",
                                "project": self.workspace,
                                "version": self.version,
                                "paths": committable,
                                "message": msg,
                            }),
                            subrepo_handle.as_deref(),
                        );
                        self.queued_write = Some(QueuedWrite {
                            request: Request::Commit,
                            data,
                            subrepo_handle,
                            dirty_retry_op: None,
                        });
                    } else {
                        self.queue_pr_guide_push(base_branch, subrepo_handle);
                    }
                }
                PrGuideFollowUpStage::PushOnly => {
                    self.queue_pr_guide_push(base_branch, subrepo_handle);
                }
                PrGuideFollowUpStage::FinishAndDraft => {
                    self.draft.pr.guide.reset();
                    self.draft.pr.base = Some(base_branch.clone());
                    self.draft.pr.drafted_for = None;
                    self.draft.pr.draft_error = None;
                    self.draft.pr.draft_fallback = None;
                    if let Some(sub) = &mut self.active_subrepo {
                        sub.pr = None;
                    } else {
                        self.pr = None;
                    }
                    self.request_pr_draft(Some(&base_branch));
                }
            },
        }
    }

    fn apply(&mut self, token: u32, request: Request, data: ReadResult) -> Option<TargetNotice> {
        if self.pending != Some((token, request)) {
            return None;
        }
        self.pending = None;
        self.failure = None;
        let mut notice = None;
        match data {
            ReadResult::Status(status, meta) => {
                self.version = token;
                self.repo_meta = meta;
                let target = self.diff_target.take();
                let reopen = self.reopen.take();
                let mut reveal = None;
                match &status {
                    Snapshot::Repo(repo) => {
                        if let Some(target_path) = target {
                            self.page = Page::Changes;
                            if let Some(index) =
                                find_working_file(repo, &self.workspace, &target_path)
                            {
                                self.expanded = Some(index);
                                reveal = Some(index);
                            } else {
                                self.expanded = None;
                                notice = Some(TargetNotice::NoWorkingChanges);
                            }
                        } else {
                            self.expanded = reopen.and_then(|path| {
                                repo.files.iter().position(|file| file.path == path)
                            });
                        }
                        let draft = &mut self.draft;
                        draft.pr.sync_branch(repo.branch.as_deref());
                        draft.selected = selectable(&repo.files)
                            .filter(|key| !draft.initialized || draft.selected.contains(key))
                            .collect();
                        draft.initialized = true;
                    }
                    Snapshot::Empty => {
                        self.expanded = None;
                        if target.is_some() {
                            notice = Some(TargetNotice::NotGitRepo);
                        }
                    }
                    Snapshot::Stale => {
                        self.expanded = None;
                    }
                }
                if let Some(preview) = &mut self.diff_preview
                    && preview.subrepo_handle.is_none()
                {
                    let preview_notice =
                        resolve_diff_preview(preview, &self.workspace, &status, token);
                    if notice.is_none() {
                        notice = preview_notice;
                    }
                }
                self.status = Some(status);
                self.apply_pending_commit_ask();
                self.reset_list();
                self.queue_next_commit_avatar();
                if let (Some(index), Some(list)) = (reveal, &self.list)
                    && index < list.item_count()
                {
                    list.remeasure_items(index..index + 1);
                    list.scroll_to_reveal_item(index);
                }
                if self.repo().is_some() && self.active_subrepo.is_none() {
                    self.run_after_write(None);
                }
            }
            ReadResult::Repositories(list) => {
                if let Some(sub) = &self.active_subrepo
                    && list.find_subrepo(&sub.handle).is_none()
                {
                    self.active_subrepo = None;
                }
                self.repositories = Some(list);
                self.repositories_failed = false;
            }
            ReadResult::DeepScan(result) => {
                self.deep_scan = None;
                if let Some(list) = result.repositories {
                    if let Some(sub) = &self.active_subrepo
                        && list.find_subrepo(&sub.handle).is_none()
                    {
                        self.active_subrepo = None;
                    }
                    self.repositories = Some(list);
                    self.repositories_failed = false;
                }
            }
            ReadResult::CancelDeepScan => {
                self.deep_scan = None;
            }
            ReadResult::AddRepository {
                already_present,
                repositories,
            } => {
                if let Some(sub) = &self.active_subrepo
                    && repositories.find_subrepo(&sub.handle).is_none()
                {
                    self.active_subrepo = None;
                }
                self.repositories = Some(repositories);
                self.repositories_failed = false;
                notice = Some(if already_present {
                    TargetNotice::RepositoryAlreadyPresent
                } else {
                    TargetNotice::RepositoryAdded
                });
            }
            ReadResult::SubrepoStatus(snapshot) => {
                let mut follow_handle = None;
                let case_insensitive = is_windows_workspace(&self.workspace);
                let mut preview_handle = None;
                if let Some(sub) = &mut self.active_subrepo {
                    let reopen = sub.reopen.take();
                    let mut reveal = None;
                    if let SubRepoSnapshot::Repo(repo) = &snapshot {
                        if repo.handle != sub.handle {
                            return None;
                        }
                        self.draft.pr.sync_branch(repo.branch.as_deref());
                        if let Some(target_path) = reopen {
                            sub.expanded = repo.files.iter().position(|f| {
                                working_path_eq(&f.path, &target_path, case_insensitive)
                                    || f.old_path.as_deref().is_some_and(|old| {
                                        working_path_eq(old, &target_path, case_insensitive)
                                    })
                            });
                            reveal = sub.expanded;
                        }
                        follow_handle = Some(sub.handle.clone());
                    }
                    preview_handle = Some(sub.handle.clone());
                    sub.status = Some(snapshot);
                    sub.sync_selection();
                    sub.reset_list();
                    if let (Some(index), Some(list)) = (reveal, &sub.list)
                        && index < list.item_count()
                    {
                        list.remeasure_items(index..index + 1);
                        list.scroll_to_reveal_item(index);
                    }
                }
                if let Some(handle) = preview_handle.as_deref()
                    && let Some(preview) = &mut self.diff_preview
                    && preview.subrepo_handle.as_deref() == Some(handle)
                    && let Some(sub_snapshot) =
                        self.active_subrepo.as_ref().and_then(|s| s.status.as_ref())
                {
                    let preview_notice = resolve_subrepo_diff_preview(
                        preview,
                        &self.workspace,
                        sub_snapshot,
                        self.version,
                    );
                    if notice.is_none() {
                        notice = preview_notice;
                    }
                }
                self.apply_pending_commit_ask();
                self.queue_next_commit_avatar();
                if let Some(handle) = follow_handle {
                    self.run_after_write(Some(&handle));
                }
            }
            ReadResult::SubrepoDetails(details) => {
                let avatar_key = details.avatar_key.clone();
                if let Some(sub) = &mut self.active_subrepo {
                    sub.details = Some(details);
                    sub.reset_list();
                }
                if let Some(key) = avatar_key {
                    self.request_commit_avatar(&key);
                }
            }
            ReadResult::SubrepoDiff(diff, encoding) => {
                if let Some(sub) = &mut self.active_subrepo {
                    sub.diff = Some(diff);
                    sub.diff_encoding = encoding;
                    if let (Some(index), Some(list)) = (sub.expanded, &sub.list) {
                        list.remeasure_items(index..index + 1);
                    }
                }
            }
            ReadResult::Branches(branches) => {
                if let Some(sub) = &mut self.active_subrepo {
                    sub.branches = Some(branches);
                } else {
                    self.branches = Some(branches);
                }
            }
            ReadResult::Graph(page) => {
                let first_avatar_key = page
                    .commits
                    .iter()
                    .find_map(|c| {
                        c.avatar_key
                            .as_ref()
                            .filter(|k| self.avatars.needs_fetch_commit_key(k))
                    })
                    .cloned();
                let state = if let Some(sub) = &mut self.active_subrepo {
                    sub.graph.get_or_insert_with(GraphState::default)
                } else {
                    self.graph.get_or_insert_with(GraphState::default)
                };
                state.append_page(page);
                if let Some(key) = first_avatar_key {
                    self.request_commit_avatar(&key);
                }
            }
            ReadResult::Incoming(incoming) => {
                self.incoming = Some(incoming);
                self.queue_next_commit_avatar();
            }
            ReadResult::Stashes(stashes) => {
                if let Some(sub) = &mut self.active_subrepo {
                    sub.stashes = Some(stashes);
                } else {
                    self.stashes = Some(stashes);
                }
            }
            ReadResult::PushTags(tags) => {
                if let Some(check) = self.pending_push_check.take() {
                    self.resolve_push_check(check, tags);
                } else if let Some(GitDialog::PublishBranch {
                    tags: dialog_tags, ..
                }) = &mut self.dialog
                {
                    *dialog_tags = tags;
                }
            }
            ReadResult::CommitMessage(message) => {
                self.commit_message_loading = false;
                if self.draft.pr.guide.writing_commit {
                    self.draft.pr.guide.writing_commit = false;
                    if !message.trim().is_empty() {
                        self.draft.pr.guide.pending_commit = Some(message);
                    }
                } else if !message.trim().is_empty() {
                    self.draft.pending_commit_message = Some(message);
                }
            }
            ReadResult::PullRequest(pr, invalid_token_var) => {
                self.draft.pr.verify_pending = false;
                self.pr_invalid_token_variable = invalid_token_var;
                let avatar_login = match &pr {
                    PullRequestView::Pr(info) if info.provider == HostingProvider::Github => {
                        info.author.clone()
                    }
                    _ => None,
                };
                if let PullRequestView::None(info) = &pr {
                    if let Some(selected) = self.draft.pr.base.as_deref()
                        && !info.base_choices.iter().any(|choice| choice == selected)
                    {
                        self.draft.pr.base = None;
                    }
                    if info.can_guide_default
                        && self.draft.pr.guide.prefilled_for_branch.as_deref()
                            != info.default_branch.as_deref()
                    {
                        self.draft.pr.guide.prefilled_for_branch = info.default_branch.clone();
                        if let Some(suggested) = &info.suggested_branch {
                            self.draft.pr.guide.pending_branch = Some(suggested.clone());
                        }
                    }
                }
                if let Some(sub) = &mut self.active_subrepo {
                    sub.merge = MergeState::default();
                    sub.pr = Some(pr);
                } else {
                    self.pr_merge = MergeState::default();
                    self.pr = Some(pr);
                }
                if let Some(login) = avatar_login {
                    self.request_avatar(&login);
                }
            }
            ReadResult::PrDraft(draft) => {
                self.draft.pr.drafting = false;
                self.draft.pr.draft_error = None;
                self.draft.pr.draft_fallback = draft.agent.zip(draft.fallback_from);
                self.draft.pr.pending_fill_title = Some(draft.title);
                self.draft.pr.pending_fill_body = Some(draft.body);
            }
            ReadResult::MergeOptions(resp) => {
                let merge = self.active_merge_state_mut();
                merge.failed = false;
                match resp {
                    MergeOptionsResponse::Unsupported => {
                        merge.unsupported = true;
                        merge.options = None;
                    }
                    MergeOptionsResponse::Options {
                        head_oid,
                        base,
                        methods,
                        default_method,
                        blocker,
                    } => {
                        merge.unsupported = false;
                        merge.options = Some(MergeOptions {
                            head_oid,
                            base,
                            methods,
                            default_method,
                            blocker,
                        });
                    }
                }
            }
            ReadResult::Details(details) => {
                let avatar_key = details.avatar_key.clone();
                self.details = Some(details);
                self.reset_list();
                if let Some(key) = avatar_key {
                    self.request_commit_avatar(&key);
                }
            }
            ReadResult::Diff(diff, encoding) => {
                self.diff = Some(diff);
                self.diff_encoding = encoding;
            }
            ReadResult::PreviewDiff(diff, encoding) => {
                if let Some(preview) = &mut self.diff_preview
                    && preview.resolved_version == self.version
                    && matches!(preview.resolution, DiffPreviewResolution::Matched { .. })
                {
                    preview.diff = Some(diff);
                    preview.diff_encoding = encoding;
                    preview.diff_failed = false;
                }
            }
            ReadResult::SetEncoding => {
                if self.encoding_for_preview {
                    if let Some(preview) = &mut self.diff_preview {
                        preview.diff = None;
                        preview.diff_encoding = None;
                        preview.diff_failed = false;
                    }
                } else if let Some(sub) = &mut self.active_subrepo {
                    sub.diff = None;
                    sub.diff_encoding = None;
                } else {
                    self.diff = None;
                    self.diff_encoding = None;
                }
            }
            ReadResult::FailureLog(page) => {
                self.failure_log.apply_page(page);
            }
            ReadResult::Failed => {
                if request == Request::FailureLog {
                    self.failure_log.loading = false;
                    self.failure_log.failed = true;
                    return None;
                }
                if request == Request::SetEncoding {
                    return None;
                }
                if request == Request::PushTags {
                    // Match upstream: if pushTags lookup fails, fall back to empty tag list.
                    if let Some(check) = self.pending_push_check.take() {
                        self.resolve_push_check(check, Vec::new());
                    }
                    return None;
                }
                if request == Request::CommitMessage {
                    self.commit_message_loading = false;
                    self.draft.pr.guide.writing_commit = false;
                    return None;
                }
                if request == Request::PrDraft {
                    self.draft.pr.drafting = false;
                    self.draft.pr.draft_error = Some("draft_failed".to_owned());
                    return None;
                }
                if request == Request::MergeOptions {
                    self.active_merge_state_mut().failed = true;
                    return None;
                }
                if matches!(
                    request,
                    Request::Repositories
                        | Request::RescanRepositories
                        | Request::DeepScanRepositories
                ) {
                    self.deep_scan = None;
                    self.repositories_failed = true;
                    return None;
                }
                if request == Request::CancelDeepScan {
                    return None;
                }
                if request == Request::AddRepository {
                    return Some(TargetNotice::RepositoryAddFailed);
                }
                if request == Request::PreviewDiff {
                    if let Some(preview) = &mut self.diff_preview {
                        preview.diff_failed = true;
                    }
                    return None;
                }
                if request == Request::Status {
                    self.diff_target = None;
                    self.after_write = None;
                    if let Some(preview) = &mut self.diff_preview {
                        preview.notify_if_missing = false;
                    }
                }
                if request == Request::Graph {
                    let graph = if let Some(sub) = &mut self.active_subrepo {
                        &mut sub.graph
                    } else {
                        &mut self.graph
                    };
                    if let Some(graph) = graph {
                        graph.loading_more = false;
                    }
                }
                self.failure = Some(request);
            }
        }
        if request == Request::Diff
            && let (Some(index), Some(list)) = (self.expanded, &self.list)
        {
            list.remeasure_items(index..index + 1);
        }
        notice
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteOutcome {
    Done,
    Failed,
    PrUncertain,
    DirtyConflict,
}

#[derive(Default)]
struct WriteCleanup {
    clear_commit: Option<Entity<TextareaState>>,
    clear_stash: Option<Entity<InputState>>,
    clear_pr_title: Option<Entity<InputState>>,
    clear_pr_body: Option<Entity<TextareaState>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetNotice {
    NoWorkingChanges,
    NotGitRepo,
    RepositoryAdded,
    RepositoryAlreadyPresent,
    RepositoryAddFailed,
}

fn is_windows_workspace(workspace: &str) -> bool {
    workspace.as_bytes().get(1) == Some(&b':') || workspace.starts_with("\\\\")
}

fn working_path_eq(a: &str, b: &str, case_insensitive: bool) -> bool {
    a == b || (case_insensitive && a.eq_ignore_ascii_case(b))
}

pub(crate) fn workspace_relative_from_repo_path<'a>(
    workspace: &str,
    workspace_prefix: Option<&str>,
    repo_path: &'a str,
) -> Option<&'a str> {
    let Some(prefix) = workspace_prefix
        .map(|prefix| prefix.trim_matches('/'))
        .filter(|prefix| !prefix.is_empty())
    else {
        return (!repo_path.is_empty()).then_some(repo_path);
    };
    let head = repo_path.get(..prefix.len())?;
    let rest = repo_path.get(prefix.len()..)?;
    if working_path_eq(head, prefix, is_windows_workspace(workspace))
        && let Some(stripped) = rest.strip_prefix('/')
        && !stripped.is_empty()
    {
        return Some(stripped);
    }
    None
}

/// Mirrors upstream `repoFileInProject`: joins a nested sub-repository's workspace-relative
/// `location` with a repository-relative file path, returning `None` when the sub-repository
/// lives outside the workspace or either path attempts traversal.
pub(crate) fn subrepo_file_in_workspace(location: Option<&str>, repo_path: &str) -> Option<String> {
    let raw_loc = location?;
    let loc = raw_loc.replace('\\', "/");
    if loc.starts_with('/') || loc.contains(':') {
        return None;
    }
    let loc = loc.trim_matches('/');
    if loc.is_empty() || loc.split('/').any(|seg| seg.is_empty() || seg == "..") {
        return None;
    }
    let rel = repo_path.replace('\\', "/");
    if rel.starts_with('/') || rel.contains(':') {
        return None;
    }
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() || rel.split('/').any(|seg| seg.is_empty() || seg == "..") {
        return None;
    }
    Some(format!("{loc}/{rel}"))
}

/// Mirrors upstream `remoteCommitUrl` in `src/shared/git.ts`: returns the hosting provider
/// and canonical browser URL for a 40-hex commit OID on a recognized GitHub or GitLab remote.
pub(crate) fn remote_commit_url(
    remote: Option<&RemoteInfo>,
    oid: &str,
) -> Option<(HostingProvider, String)> {
    if oid.len() != 40 || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let remote = remote?;
    if let Some(gh) = &remote.github
        && !gh.owner.is_empty()
        && !gh.repo.is_empty()
        && !gh.owner.contains(['/', '?', '#', ' '])
        && !gh.repo.contains(['/', '?', '#', ' '])
    {
        return Some((
            HostingProvider::Github,
            format!("https://github.com/{}/{}/commit/{oid}", gh.owner, gh.repo),
        ));
    }
    let raw_web = remote.web_url.as_deref()?.trim();
    if !(raw_web.starts_with("https://") || raw_web.starts_with("http://"))
        || raw_web.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let base = raw_web.trim_end_matches('/');
    match remote.provider.as_deref() {
        Some("gitlab") => Some((HostingProvider::Gitlab, format!("{base}/-/commit/{oid}"))),
        Some("github") => Some((HostingProvider::Github, format!("{base}/commit/{oid}"))),
        _ => None,
    }
}

/// Mirrors upstream `CommitRow` copy-message formatting (`body ? `${subject}\n\n${body}` : subject`).
pub(crate) fn format_commit_message(subject: &str, body: &str) -> String {
    let trimmed_body = body.trim();
    if trimmed_body.is_empty() {
        subject.to_owned()
    } else {
        format!("{subject}\n\n{trimmed_body}")
    }
}

fn find_subrepo_working_file(repo: &SubRepo, workspace: &str, target: &str) -> Option<usize> {
    if target.is_empty() {
        return None;
    }
    let ci = is_windows_workspace(workspace);
    repo.files.iter().position(|f| {
        working_path_eq(&f.path, target, ci)
            || f.old_path
                .as_deref()
                .is_some_and(|old| working_path_eq(old, target, ci))
    })
}

fn resolve_subrepo_diff_preview(
    preview: &mut DiffPreview,
    workspace: &str,
    snapshot: &SubRepoSnapshot,
    version: u32,
) -> Option<TargetNotice> {
    let notify = std::mem::take(&mut preview.notify_if_missing);
    preview.diff = None;
    preview.diff_encoding = None;
    preview.diff_failed = false;
    let target = preview
        .subrepo_target_path
        .as_deref()
        .unwrap_or(preview.workspace_path.as_str());
    match snapshot {
        SubRepoSnapshot::Repo(repo) => {
            preview.resolved_version = version;
            if let Some(index) = find_subrepo_working_file(repo, workspace, target) {
                let file = &repo.files[index];
                preview.resolution = DiffPreviewResolution::Matched {
                    repo_path: file.path.clone(),
                    old_path: file.old_path.clone(),
                    status: file.status,
                    insertions: file.insertions,
                    deletions: file.deletions,
                };
                None
            } else {
                preview.resolution = DiffPreviewResolution::NotInWorkingTree;
                notify.then_some(TargetNotice::NoWorkingChanges)
            }
        }
        SubRepoSnapshot::Empty => {
            preview.resolved_version = version;
            preview.resolution = DiffPreviewResolution::NotGitRepo;
            notify.then_some(TargetNotice::NotGitRepo)
        }
        SubRepoSnapshot::Stale => {
            preview.resolved_version = 0;
            preview.resolution = DiffPreviewResolution::Pending;
            None
        }
    }
}

fn resolve_diff_preview(
    preview: &mut DiffPreview,
    workspace: &str,
    status: &Snapshot,
    version: u32,
) -> Option<TargetNotice> {
    let notify = std::mem::take(&mut preview.notify_if_missing);
    preview.diff = None;
    preview.diff_encoding = None;
    preview.diff_failed = false;
    match status {
        Snapshot::Repo(repo) => {
            preview.resolved_version = version;
            if let Some(index) = find_working_file(repo, workspace, &preview.workspace_path) {
                let file = &repo.files[index];
                preview.resolution = DiffPreviewResolution::Matched {
                    repo_path: file.path.clone(),
                    old_path: file.old_path.clone(),
                    status: file.status,
                    insertions: file.insertions,
                    deletions: file.deletions,
                };
                None
            } else {
                preview.resolution = DiffPreviewResolution::NotInWorkingTree;
                notify.then_some(TargetNotice::NoWorkingChanges)
            }
        }
        Snapshot::Empty => {
            preview.resolved_version = version;
            preview.resolution = DiffPreviewResolution::NotGitRepo;
            notify.then_some(TargetNotice::NotGitRepo)
        }
        Snapshot::Stale => {
            preview.resolved_version = 0;
            preview.resolution = DiffPreviewResolution::Pending;
            None
        }
    }
}

fn find_working_file(repo: &Repo, workspace: &str, target: &str) -> Option<usize> {
    if target.is_empty() {
        return None;
    }
    let prefixed = repo
        .workspace_prefix
        .as_deref()
        .map(|prefix| prefix.trim_matches('/'))
        .filter(|prefix| !prefix.is_empty())
        .map(|prefix| format!("{prefix}/{target}"));
    let expected = prefixed.as_deref().unwrap_or(target);
    if let Some(idx) = repo.files.iter().position(|f| f.path == expected) {
        return Some(idx);
    }
    if let Some(idx) = repo
        .files
        .iter()
        .position(|f| f.old_path.as_deref() == Some(expected))
    {
        return Some(idx);
    }
    if is_windows_workspace(workspace) {
        if let Some(idx) = repo
            .files
            .iter()
            .position(|f| f.path.eq_ignore_ascii_case(expected))
        {
            return Some(idx);
        }
        return repo.files.iter().position(|f| {
            f.old_path
                .as_deref()
                .is_some_and(|old| old.eq_ignore_ascii_case(expected))
        });
    }
    None
}

enum ReadResult {
    Status(Snapshot, Option<RepoMeta>),
    Repositories(RepositoriesList),
    DeepScan(DeepScanResult),
    CancelDeepScan,
    AddRepository {
        already_present: bool,
        repositories: RepositoriesList,
    },
    SubrepoStatus(SubRepoSnapshot),
    SubrepoDetails(Details),
    SubrepoDiff(Diff, Option<DiffEncoding>),
    Branches(Branches),
    Graph(GraphPage),
    Incoming(IncomingCommits),
    Stashes(Stashes),
    PushTags(Vec<PushTag>),
    CommitMessage(String),
    PullRequest(PullRequestView, Option<String>),
    PrDraft(PrDraftResponse),
    MergeOptions(MergeOptionsResponse),
    Details(Details),
    Diff(Diff, Option<DiffEncoding>),
    PreviewDiff(Diff, Option<DiffEncoding>),
    SetEncoding,
    FailureLog(FailureLogPage),
    Failed,
}

impl ReadResult {
    fn decode(request: Request, result: Result<Value, String>) -> Self {
        let Ok(data) = result else {
            return Self::Failed;
        };
        match request {
            Request::Status => {
                let meta = if data["kind"] == "repo" {
                    serde_json::from_value::<RepoMeta>(data.clone()).ok()
                } else {
                    None
                };
                serde_json::from_value::<Snapshot>(data)
                    .map(|snap| Self::Status(snap, meta))
                    .unwrap_or(Self::Failed)
            }
            Request::Repositories | Request::RescanRepositories => serde_json::from_value(data)
                .map(Self::Repositories)
                .unwrap_or(Self::Failed),
            Request::DeepScanRepositories => serde_json::from_value(data)
                .map(Self::DeepScan)
                .unwrap_or(Self::Failed),
            Request::CancelDeepScan => Self::CancelDeepScan,
            Request::AddRepository => {
                let already_present = data["alreadyPresent"].as_bool().unwrap_or(false);
                serde_json::from_value::<RepositoriesList>(data["repositories"].clone())
                    .map(|repositories| Self::AddRepository {
                        already_present,
                        repositories,
                    })
                    .unwrap_or(Self::Failed)
            }
            Request::SubrepoStatus => serde_json::from_value(data)
                .map(Self::SubrepoStatus)
                .unwrap_or(Self::Failed),
            Request::SubrepoDetails => serde_json::from_value(data)
                .map(Self::SubrepoDetails)
                .unwrap_or(Self::Failed),
            Request::SubrepoDiff => {
                let encoding =
                    serde_json::from_value::<DiffEncoding>(data["encoding"].clone()).ok();
                serde_json::from_value::<Diff>(data)
                    .map(|diff| Self::SubrepoDiff(diff, encoding))
                    .unwrap_or(Self::Failed)
            }
            Request::Branches => serde_json::from_value(data)
                .map(Self::Branches)
                .unwrap_or(Self::Failed),
            Request::Graph => serde_json::from_value(data)
                .map(Self::Graph)
                .unwrap_or(Self::Failed),
            Request::Incoming => serde_json::from_value(data)
                .map(Self::Incoming)
                .unwrap_or(Self::Failed),
            Request::Stashes => serde_json::from_value(data)
                .map(Self::Stashes)
                .unwrap_or(Self::Failed),
            Request::PushTags => serde_json::from_value::<Vec<PushTag>>(data["tags"].clone())
                .map(Self::PushTags)
                .unwrap_or(Self::Failed),
            Request::CommitMessage => data["message"]
                .as_str()
                .map(|s| Self::CommitMessage(s.to_owned()))
                .unwrap_or(Self::Failed),
            Request::PullRequest => {
                let invalid_token = data["invalidTokenVariable"].as_str().map(str::to_owned);
                serde_json::from_value::<PullRequestView>(data)
                    .map(|pr| Self::PullRequest(pr, invalid_token))
                    .unwrap_or(Self::Failed)
            }
            Request::PrDraft => serde_json::from_value(data)
                .map(Self::PrDraft)
                .unwrap_or(Self::Failed),
            Request::MergeOptions => serde_json::from_value(data)
                .map(Self::MergeOptions)
                .unwrap_or(Self::Failed),
            Request::Details => serde_json::from_value(data)
                .map(Self::Details)
                .unwrap_or(Self::Failed),
            Request::Diff => {
                let encoding =
                    serde_json::from_value::<DiffEncoding>(data["encoding"].clone()).ok();
                serde_json::from_value::<Diff>(data)
                    .map(|diff| Self::Diff(diff, encoding))
                    .unwrap_or(Self::Failed)
            }
            Request::PreviewDiff => {
                let encoding =
                    serde_json::from_value::<DiffEncoding>(data["encoding"].clone()).ok();
                serde_json::from_value::<Diff>(data)
                    .map(|diff| Self::PreviewDiff(diff, encoding))
                    .unwrap_or(Self::Failed)
            }
            Request::SetEncoding => {
                if data["kind"] == "done" {
                    Self::SetEncoding
                } else {
                    Self::Failed
                }
            }
            Request::FailureLog => serde_json::from_value::<FailureLogPage>(data)
                .map(Self::FailureLog)
                .unwrap_or(Self::Failed),
            _ => Self::Failed,
        }
    }
}

impl Workbench {
    pub(crate) fn open_live_git_diff(
        &mut self,
        session_ix: usize,
        raw_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none()
            || self.page != crate::Page::Chat
            || self.overlay.is_some()
            || (session_ix != self.active && !self.split.contains(session_ix))
        {
            return false;
        }
        let t = self.theme;
        if !self.sessions.get(session_ix).is_some_and(|s| !s.archived) {
            return false;
        }
        self.focus_split(session_ix, window, cx);
        if self.active != session_ix {
            return false;
        }
        let Some(session) = self.sessions.get(session_ix) else {
            return false;
        };
        let Some(workspace) = session.workspace_folder().map(str::to_owned) else {
            self.notice(
                t.tr(
                    "Workspace is unavailable for this session.",
                    "当前会话的工作区不可用。",
                ),
                cx,
            );
            return false;
        };
        if !self.live.as_ref().is_some_and(|live| {
            live.projects
                .iter()
                .any(|p| p.path == session.project && !p.missing)
        }) {
            return false;
        }
        let Some(rel_path) = crate::files_live::relative_path(&workspace, raw_path) else {
            self.notice(
                t.tr(
                    "That path is outside this workspace.",
                    "该路径不在当前工作区内。",
                ),
                cx,
            );
            return false;
        };
        if !self.services_ready() {
            self.notice(
                t.tr(
                    "Git is disconnected. Refresh and try again.",
                    "Git 服务已断开，请刷新后重试。",
                ),
                cx,
            );
            return false;
        }
        self.close_turn_review(cx);
        self.live_git.bind(self.active, &workspace);
        if self.live_git.writing() {
            self.notice(
                t.tr(
                    "Waiting for Git operation to finish…",
                    "等待当前 Git 操作完成…",
                ),
                cx,
            );
            return false;
        }
        if let Some((handle, sub_rel)) = self.live_git.resolve_subrepo_for_workspace_path(&rel_path)
        {
            self.live_git.open_subrepo_diff_preview(&handle, &sub_rel);
            self.show_pane(Some(crate::Pane::Diff), cx);
            self.ensure_git(window, cx);
            cx.notify();
            return true;
        }
        self.live_git.open_diff_preview(&rel_path);
        self.show_pane(Some(crate::Pane::Diff), cx);
        self.ensure_git(window, cx);
        cx.notify();
        true
    }

    pub(crate) fn open_live_subrepo_diff(
        &mut self,
        handle: &str,
        repo_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() || self.page != crate::Page::Chat || self.overlay.is_some() {
            return false;
        }
        let t = self.theme;
        let Some(workspace) = self
            .sessions
            .get(self.active)
            .filter(|s| !s.archived)
            .and_then(|s| s.workspace_folder())
            .map(str::to_owned)
        else {
            return false;
        };
        if !self.services_ready() {
            self.notice(
                t.tr(
                    "Git is disconnected. Refresh and try again.",
                    "Git 服务已断开，请刷新后重试。",
                ),
                cx,
            );
            return false;
        }
        self.close_turn_review(cx);
        self.live_git.bind(self.active, &workspace);
        if self.live_git.writing() {
            self.notice(
                t.tr(
                    "Waiting for Git operation to finish…",
                    "等待当前 Git 操作完成…",
                ),
                cx,
            );
            return false;
        }
        self.live_git.open_subrepo_diff_preview(handle, repo_path);
        self.show_pane(Some(crate::Pane::Diff), cx);
        self.ensure_git(window, cx);
        cx.notify();
        true
    }

    /// Mirrors upstream `ChangesCard` Commit button (`openGitPane` with `{ tab: 'changes', commit }`):
    /// switches to the matching sub-repository when applicable, selects only the turn's files,
    /// focuses the commit box, and opens the Git pane.
    pub(crate) fn open_live_git_commit_for_files(
        &mut self,
        session_ix: usize,
        raw_paths: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none()
            || self.page != crate::Page::Chat
            || self.overlay.is_some()
            || (session_ix != self.active && !self.split.contains(session_ix))
        {
            return false;
        }
        let t = self.theme;
        if !self.sessions.get(session_ix).is_some_and(|s| !s.archived) {
            return false;
        }
        self.focus_split(session_ix, window, cx);
        if self.active != session_ix {
            return false;
        }
        let Some(workspace) = self
            .sessions
            .get(session_ix)
            .and_then(|s| s.workspace_folder())
            .map(str::to_owned)
        else {
            self.notice(
                t.tr(
                    "Workspace is unavailable for this session.",
                    "当前会话的工作区不可用。",
                ),
                cx,
            );
            return false;
        };
        if !self.services_ready() {
            self.notice(
                t.tr(
                    "Git is disconnected. Refresh and try again.",
                    "Git 服务已断开，请刷新后重试。",
                ),
                cx,
            );
            return false;
        }
        self.close_turn_review(cx);
        self.live_git.bind(self.active, &workspace);
        if self.live_git.writing() {
            self.notice(
                t.tr(
                    "Waiting for Git operation to finish…",
                    "等待当前 Git 操作完成…",
                ),
                cx,
            );
            return false;
        }
        let rel_paths: Vec<String> = raw_paths
            .iter()
            .filter_map(|raw| crate::files_live::relative_path(&workspace, raw))
            .collect();
        self.live_git.request_commit_for_files(&rel_paths, false);
        self.show_pane(Some(crate::Pane::Git), cx);
        self.ensure_git_pane(window, cx);
        cx.notify();
        true
    }

    pub(crate) fn open_git_from_live_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.live_git.writing() {
            if let Some((handle, target)) = self.live_git.diff_preview_matched_subrepo_target() {
                self.live_git.focus_subrepo_file(&handle, &target);
            } else if let Some(target) = self.live_git.diff_preview_matched_workspace_path() {
                let _ = self.live_git.focus_working_diff(&target);
            }
        }
        self.show_pane(Some(crate::Pane::Git), cx);
        self.ensure_git_pane(window, cx);
        cx.notify();
    }

    /// Copies the full commit message (`subject` + optional `body`), loading `details`
    /// in the background when triggered from Commits or Branch Graph rows.
    pub(crate) fn copy_git_commit_message(
        &mut self,
        oid: &str,
        fallback_subject: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(detail) = self.live_git.active_details().filter(
            |_| matches!(self.live_git.active_page(), Page::Commit { oid: cur, .. } if cur == oid),
        ) {
            let msg = format_commit_message(&detail.subject, &detail.body);
            cx.write_to_clipboard(ClipboardItem::new_string(msg));
            self.notice(self.theme.tr("Commit message copied", "已复制提交说明"), cx);
            return;
        }
        if self.services_ready()
            && self.live_git.version != 0
            && !self.live_git.workspace.is_empty()
            && oid.len() == 40
            && oid.bytes().all(|b| b.is_ascii_hexdigit())
        {
            let payload = if let Some(handle) = self.live_git.active_handle() {
                json!({
                    "action": "subrepoDetails",
                    "project": self.live_git.workspace,
                    "version": self.live_git.version,
                    "handle": handle,
                    "oid": oid,
                })
            } else {
                json!({
                    "action": "details",
                    "project": self.live_git.workspace,
                    "version": self.live_git.version,
                    "oid": oid,
                })
            };
            if let Some(token) = self.send_service("git", self.active, payload, cx) {
                self.live_git.pending_copy_commit_msg = Some((token, fallback_subject.to_owned()));
                return;
            }
        }
        cx.write_to_clipboard(ClipboardItem::new_string(fallback_subject.to_owned()));
        self.notice(self.theme.tr("Commit message copied", "已复制提交说明"), cx);
    }

    pub(crate) fn live_diff_title(&self) -> Option<&str> {
        self.live.as_ref()?;
        let workspace = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())?;
        self.live_git
            .diff_preview_path_for(self.active, workspace)?
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
    }

    pub(crate) fn clear_live_diff(&mut self) {
        if let Some(workspace) = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .map(str::to_owned)
        {
            self.live_git.clear_diff_preview(self.active, &workspace);
        }
    }

    pub(crate) fn ensure_git_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .unwrap_or("");
        self.live_git.bind(self.active, workspace);
        if self.pane != Some(crate::Pane::Diff) {
            self.live_git.enable_repositories();
            if self.active_session_has_worktree() {
                self.ensure_worktree_loaded(cx);
            }
        }
        self.ensure_git(window, cx);
    }

    pub(crate) fn ensure_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let for_diff_pane =
            self.pane == Some(crate::Pane::Diff) && !self.live_git.branch_switcher.open;
        let workspace = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .unwrap_or("");
        self.live_git.bind(self.active, workspace);
        if !self.services_ready() || workspace.is_empty() {
            return;
        }
        self.live_git.prepare_for_pane(for_diff_pane);
        if for_diff_pane {
            if let Some(queued) = self.live_git.take_queued_write() {
                self.send_git_write(queued, cx);
                return;
            }
            if let Some((request, data)) = self.live_git.read_for_diff() {
                if self
                    .live_git
                    .pending_read_request
                    .as_ref()
                    .is_some_and(|(r, _)| *r == request)
                {
                    self.live_git.pending_read_request = None;
                }
                self.send_git(request, data, cx);
            }
            return;
        }
        if self.live_git.draft.input.is_none() {
            let placeholder = self.theme.tr(
                "What changed, in one line\n\nWhy it changed",
                "用一行说明改了什么\n\n为什么改",
            );
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 4)
                    .submit_on_enter(false)
                    .indent_with_tab(false)
                    .placeholder(placeholder)
            });
            let sub = cx.subscribe(&input, |this, state, event: &InputEvent, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter {
                    secondary: true,
                    shift: false,
                } if !state.read(cx).is_composing() => {
                    let message = state.read(cx).value().to_string();
                    let and_push = this.live_git.draft.commit_and_push
                        && this
                            .live_git
                            .active_repo_view()
                            .is_some_and(|r| r.can_push().is_some());
                    if and_push {
                        this.live_git.submit_commit_and_push(&message, false);
                    } else {
                        this.live_git.submit_commit(&message);
                    }
                    cx.notify();
                }
                _ => {}
            });
            self.live_git.draft.input = Some(input);
            self.live_git.draft.subscription = Some(sub);
        }
        if self.live_git.draft.stash_input.is_none() {
            let placeholder = self.theme.tr("Optional stash note…", "暂存备注（可选）…");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let sub = cx.subscribe(&input, |this, state, event: &InputEvent, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    let message = state.read(cx).value().to_string();
                    if matches!(this.live_git.dialog, Some(GitDialog::DirtyConflict { .. })) {
                        let include = this.live_git.draft.dirty_include_untracked;
                        this.live_git.confirm_dirty_conflict(&message, include);
                        cx.notify();
                    } else if this.live_git.draft.stash_composing {
                        let include = this.live_git.draft.stash_include_untracked;
                        this.live_git.review_stash_push(&message, include);
                        cx.notify();
                    }
                }
                _ => {}
            });
            self.live_git.draft.stash_input = Some(input);
            self.live_git.draft.stash_subscription = Some(sub);
        }
        if *self.live_git.active_page() == Page::PullRequest {
            let pr_author = match self.live_git.active_pr() {
                Some(PullRequestView::Pr(pr)) if pr.provider == HostingProvider::Github => {
                    pr.author.clone()
                }
                _ => None,
            };
            if let Some(login) = pr_author {
                self.ensure_git_avatar(&login, cx);
            }
            if self.live_git.draft.pr.title_input.is_none() {
                let placeholder = self.theme.tr("Pull request title", "拉取请求标题");
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                let sub = cx.subscribe(&input, |this, state, event: &InputEvent, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter {
                        secondary: true,
                        shift: false,
                    } if !state.read(cx).is_composing() => {
                        let title = state.read(cx).value().to_string();
                        let body = this
                            .live_git
                            .draft
                            .pr
                            .body_input
                            .as_ref()
                            .map(|inp| inp.read(cx).value().to_string())
                            .unwrap_or_default();
                        this.live_git.submit_create_pr(&title, &body);
                        cx.notify();
                    }
                    _ => {}
                });
                self.live_git.draft.pr.title_input = Some(input);
                self.live_git.draft.pr.title_subscription = Some(sub);
            }
            if self.live_git.draft.pr.body_input.is_none() {
                let placeholder = self.theme.tr(
                    "Describe what changed and how it was verified (optional)",
                    "说明改动内容与验证方式（可选）",
                );
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(3, 8)
                        .submit_on_enter(false)
                        .indent_with_tab(false)
                        .placeholder(placeholder)
                });
                let sub = cx.subscribe(&input, |this, state, event: &InputEvent, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter {
                        secondary: true,
                        shift: false,
                    } if !state.read(cx).is_composing() => {
                        let title = this
                            .live_git
                            .draft
                            .pr
                            .title_input
                            .as_ref()
                            .map(|inp| inp.read(cx).value().to_string())
                            .unwrap_or_default();
                        let body = state.read(cx).value().to_string();
                        this.live_git.submit_create_pr(&title, &body);
                        cx.notify();
                    }
                    _ => {}
                });
                self.live_git.draft.pr.body_input = Some(input);
                self.live_git.draft.pr.body_subscription = Some(sub);
            }
            if self.live_git.draft.pr.guide.branch_input.is_none() {
                let placeholder = self.theme.tr("feat/my-changes", "feat/新分支名");
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                let sub = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                });
                self.live_git.draft.pr.guide.branch_input = Some(input);
                self.live_git.draft.pr.guide.branch_subscription = Some(sub);
            }
            if self.live_git.draft.pr.guide.commit_input.is_none() {
                let placeholder = self.theme.tr("Describe your changes…", "填写本次提交说明…");
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(2, 5)
                        .submit_on_enter(false)
                        .indent_with_tab(false)
                        .placeholder(placeholder)
                });
                let sub = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                });
                self.live_git.draft.pr.guide.commit_input = Some(input);
                self.live_git.draft.pr.guide.commit_subscription = Some(sub);
            }
        }
        if matches!(self.live_git.dialog, Some(GitDialog::NewBranch))
            && self.live_git.draft.branch_input.is_none()
        {
            let placeholder = self.theme.tr("feat/my-branch", "feat/新分支名");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let sub = cx.subscribe(&input, |this, state, event: &InputEvent, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    if matches!(this.live_git.dialog, Some(GitDialog::NewBranch)) {
                        let name = state.read(cx).value().to_string();
                        if is_valid_branch_name(name.trim()) {
                            this.live_git.create_branch(&name);
                            cx.notify();
                        }
                    }
                }
                _ => {}
            });
            self.live_git.draft.branch_input = Some(input);
            self.live_git.draft.branch_subscription = Some(sub);
        }
        if self.live_git.draft.clear_branch_input {
            self.live_git.draft.clear_branch_input = false;
            if let Some(input) = &self.live_git.draft.branch_input {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
        if matches!(self.live_git.dialog, Some(GitDialog::PublishRepo { .. }))
            && self.live_git.draft.publish_repo_input.is_none()
        {
            let placeholder = self.theme.tr("repository-name", "仓库名称");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let sub = cx.subscribe(&input, |this, state, event: &InputEvent, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    if let Some(GitDialog::PublishRepo { visibility, .. }) = &this.live_git.dialog {
                        let visibility = *visibility;
                        let name = state.read(cx).value().to_string();
                        if is_valid_repo_name(name.trim()) {
                            this.live_git.confirm_publish_repo(&name, visibility);
                            cx.notify();
                        }
                    }
                }
                _ => {}
            });
            self.live_git.draft.publish_repo_input = Some(input);
            self.live_git.draft.publish_repo_subscription = Some(sub);
        }
        if self.live_git.references.open && self.live_git.draft.ref_search_input.is_none() {
            let placeholder = self.theme.tr(
                "Search issues & PRs by # or title…",
                "按编号或标题搜索 Issue / PR…",
            );
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let sub = cx.subscribe(&input, |this, state, event: &InputEvent, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                    let query = state.read(cx).value().to_string();
                    this.live_git.search_references(&query);
                    cx.notify();
                }
                _ => {}
            });
            self.live_git.draft.ref_search_input = Some(input);
            self.live_git.draft.ref_search_subscription = Some(sub);
        }
        if self.live_git.branch_switcher.open && self.live_git.draft.branch_switcher_input.is_none()
        {
            let placeholder = self.theme.tr("Search or create branch…", "搜索或新建分支…");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let sub = cx.subscribe_in(
                &input,
                window,
                |this, state, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } if !state.read(cx).is_composing() => {
                        this.submit_live_branch_switcher_input(window, cx);
                    }
                    _ => {}
                },
            );
            self.live_git.draft.branch_switcher_input = Some(input);
            self.live_git.draft.branch_switcher_subscription = Some(sub);
        }
        if self.live_git.branch_switcher.clear_search {
            self.live_git.branch_switcher.clear_search = false;
            if let Some(input) = &self.live_git.draft.branch_switcher_input {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
        if self.live_git.branch_switcher.focus_search {
            self.live_git.branch_switcher.focus_search = false;
            if let Some(input) = &self.live_git.draft.branch_switcher_input {
                input.update(cx, |state, cx| state.focus(window, cx));
            }
        }
        if let Some(name) = self.live_git.draft.pending_publish_repo_name.take()
            && let Some(input) = &self.live_git.draft.publish_repo_input
        {
            input.update(cx, |state, cx| state.set_value(name, window, cx));
        }
        if self.live_git.draft.pr.clear_inputs {
            self.live_git.draft.pr.clear_inputs = false;
            if let Some(input) = &self.live_git.draft.pr.title_input {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
            if let Some(input) = &self.live_git.draft.pr.body_input {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
        if let Some(message) = self.live_git.draft.pending_commit_message.take()
            && let Some(input) = &self.live_git.draft.input
        {
            input.update(cx, |state, cx| state.set_value(message, window, cx));
        }
        if self.live_git.draft.focus_commit_input {
            self.live_git.draft.focus_commit_input = false;
            if let Some(input) = &self.live_git.draft.input {
                input.update(cx, |state, cx| state.focus(window, cx));
            }
        }
        if let Some(title) = self.live_git.draft.pr.pending_fill_title.take()
            && let Some(input) = &self.live_git.draft.pr.title_input
        {
            input.update(cx, |state, cx| state.set_value(title, window, cx));
        }
        if let Some(body) = self.live_git.draft.pr.pending_fill_body.take()
            && let Some(input) = &self.live_git.draft.pr.body_input
        {
            input.update(cx, |state, cx| state.set_value(body, window, cx));
        }
        if let Some(branch) = self.live_git.draft.pr.guide.pending_branch.take()
            && let Some(input) = &self.live_git.draft.pr.guide.branch_input
        {
            input.update(cx, |state, cx| state.set_value(branch, window, cx));
        }
        if let Some(commit_msg) = self.live_git.draft.pr.guide.pending_commit.take()
            && let Some(input) = &self.live_git.draft.pr.guide.commit_input
        {
            input.update(cx, |state, cx| state.set_value(commit_msg, window, cx));
        }
        if let Some(queued) = self.live_git.take_queued_write() {
            self.send_git_write(queued, cx);
            return;
        }
        self.flush_git_aux_requests(cx);
        if let Some((request, data)) = self.live_git.read() {
            if self
                .live_git
                .pending_read_request
                .as_ref()
                .is_some_and(|(r, _)| *r == request)
            {
                self.live_git.pending_read_request = None;
            }
            self.send_git(request, data, cx);
        }
    }

    fn flush_git_aux_requests(&mut self, cx: &mut Context<Self>) {
        if !self.services_ready() {
            return;
        }
        if let Some((seq, data)) = self.live_git.queued_ref_search.take() {
            if let Some(token) = self.send_service("git", self.active, data, cx) {
                self.live_git.pending_ref_search = Some((token, seq));
            } else {
                self.live_git.references.loading = false;
                self.live_git.references.unavailable = Some(ReferenceUnavailableReason::Failed);
            }
        }
        if self.live_git.pending_avatar.is_none()
            && let Some((login, data)) = self.live_git.queued_avatar.take()
        {
            if let Some(token) = self.send_service("git", self.active, data, cx) {
                self.live_git.pending_avatar = Some((token, login));
            } else {
                self.live_git.avatars.mark_failed(&login);
            }
        }
        if self.live_git.pending_commit_avatar.is_none()
            && let Some((key, data)) = self.live_git.queued_commit_avatar.take()
        {
            if let Some(token) = self.send_service("git", self.active, data, cx) {
                self.live_git.pending_commit_avatar = Some((token, key));
            } else {
                self.live_git
                    .avatars
                    .mark_failed(&avatar::commit_avatar_cache_key(&key));
            }
        }
    }

    /// Reusable entry points for composer `#` reference picker and chat GitHub chips.
    #[allow(dead_code)] // Exposed for composer `#` menu wiring.
    pub(crate) fn git_github_repositories(&self) -> Vec<GitHubRepoRef> {
        self.live_git.github_repositories()
    }

    #[allow(dead_code)] // Exposed for composer `#` menu wiring.
    pub(crate) fn git_reference_search(&self) -> &ReferenceSearchState {
        self.live_git.reference_search()
    }

    #[allow(dead_code)] // Exposed for composer `#` menu wiring.
    pub(crate) fn search_git_references(&mut self, query: &str, cx: &mut Context<Self>) {
        let workspace = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .unwrap_or("");
        self.live_git.bind(self.active, workspace);
        self.live_git.search_references(query);
        self.flush_git_aux_requests(cx);
        cx.notify();
    }

    #[allow(dead_code)] // Exposed for composer `#` menu wiring.
    pub(crate) fn search_git_references_for(
        &mut self,
        owner: &str,
        repo: &str,
        query: &str,
        cx: &mut Context<Self>,
    ) {
        let workspace = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .unwrap_or("");
        self.live_git.bind(self.active, workspace);
        self.live_git.search_references_for(owner, repo, query);
        self.flush_git_aux_requests(cx);
        cx.notify();
    }

    pub(crate) fn ensure_git_avatar(&mut self, login: &str, cx: &mut Context<Self>) {
        let workspace = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .unwrap_or("");
        self.live_git.bind(self.active, workspace);
        self.live_git.request_avatar(login);
        self.flush_git_aux_requests(cx);
    }

    pub(crate) fn git_avatar_image(&self, login: &str) -> Option<&Arc<Image>> {
        self.live_git.avatar_image(login)
    }

    pub(crate) fn insert_git_reference_into_composer(
        &mut self,
        item: &ReferenceItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.composer.is_composing(cx) {
            self.notice(
                t.tr("Finish composition first.", "请先完成输入法组词。"),
                cx,
            );
            return;
        }
        let current = self.live_git.active_github_repo();
        let token = item.insertion_text(current.as_ref());
        let existing = self.composer.value(cx);
        let next = if existing.is_empty() {
            format!("{token} ")
        } else if existing.ends_with(char::is_whitespace) {
            format!("{existing}{token} ")
        } else {
            format!("{existing} {token} ")
        };
        self.composer.focus(window, cx);
        self.composer.set_value(next, window, cx);
        self.notice(
            t.tr(
                "Inserted GitHub reference into composer",
                "已将 GitHub 引用插入输入框",
            ),
            cx,
        );
        cx.notify();
    }

    pub(crate) fn pick_git_repository(&mut self, cx: &mut Context<Self>) {
        if self.is_remote_workspace() || !self.services_ready() || self.live_git.writing() {
            return;
        }
        let Some(workspace) = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
            .map(str::to_owned)
        else {
            return;
        };
        let live = self.live.is_some();
        let active = self.active;
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let result = dialog.await;
            let _ = this.update(cx, |this, cx| {
                if live != this.live.is_some()
                    || this.is_remote_workspace()
                    || this.active != active
                    || this.sessions.get(active).and_then(|s| s.workspace_folder())
                        != Some(workspace.as_str())
                {
                    return;
                }
                match result {
                    Ok(Ok(None)) => (),
                    Ok(Ok(Some(paths))) if paths.len() == 1 => {
                        if let Some(selected) = paths[0].to_str() {
                            this.live_git.add_repository(selected);
                            cx.notify();
                        }
                    }
                    _ => {
                        this.notice(
                            this.theme
                                .tr("Could not open folder picker.", "无法打开目录选择器。"),
                            cx,
                        );
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn prefill_git_conflicts_handoff(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.composer.is_composing(cx) {
            self.notice(
                t.tr("Finish composition first.", "请先完成输入法组词。"),
                cx,
            );
            return;
        }
        if !self.composer.value(cx).trim().is_empty() {
            self.notice(
                t.tr(
                    "Composer already has a draft. Clear or send it first.",
                    "输入框已有草稿，未覆盖；请先清空或发送。",
                ),
                cx,
            );
            return;
        }
        let Some(repo) = self.live_git.active_repo_view() else {
            return;
        };
        let Some(handoff) = conflicts_handoff_text(&repo, t.zh) else {
            return;
        };
        self.composer.focus(window, cx);
        self.composer.set_value(handoff, window, cx);
        self.notice(
            t.tr(
                "Prefilled conflict resolution prompt into composer",
                "已将冲突处理提示预填至输入框",
            ),
            cx,
        );
        cx.notify();
    }

    pub(crate) fn prefill_git_rebase_handoff(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.theme;
        if self.composer.is_composing(cx) {
            self.notice(
                t.tr("Finish composition first.", "请先完成输入法组词。"),
                cx,
            );
            return;
        }
        if !self.composer.value(cx).trim().is_empty() {
            self.notice(
                t.tr(
                    "Composer already has a draft. Clear or send it first.",
                    "输入框已有草稿，未覆盖；请先清空或发送。",
                ),
                cx,
            );
            return;
        }
        let Some(repo) = self.live_git.active_repo_view() else {
            return;
        };
        let Some(handoff) = rebase_handoff_text(&repo, t.zh) else {
            return;
        };
        self.composer.focus(window, cx);
        self.composer.set_value(handoff, window, cx);
        self.notice(
            t.tr(
                "Prefilled rebase prompt into composer",
                "已将变基处理提示预填至输入框",
            ),
            cx,
        );
        cx.notify();
    }

    pub(crate) fn prefill_failed_pr_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.theme;
        if self.composer.is_composing(cx) {
            self.notice(
                t.tr("Finish composition first.", "请先完成输入法组词。"),
                cx,
            );
            return;
        }
        if !self.composer.value(cx).trim().is_empty() {
            self.notice(
                t.tr(
                    "Composer already has a draft. Clear or send it first.",
                    "输入框已有草稿，未覆盖；请先清空或发送。",
                ),
                cx,
            );
            return;
        }
        let Some(PullRequestView::Pr(pr)) = self.live_git.active_pr_view() else {
            return;
        };
        let Some(handoff) = pr.failed_check_handoff(t.zh) else {
            return;
        };
        self.composer.focus(window, cx);
        self.composer.set_value(handoff, window, cx);
        self.notice(
            t.tr(
                "Prefilled failed check into composer",
                "已将失败检查预填至输入框",
            ),
            cx,
        );
        cx.notify();
    }

    fn send_git_write(&mut self, queued: QueuedWrite, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service("git", self.active, queued.data, cx) {
            self.live_git.begin_write_for(
                token,
                queued.request,
                queued.subrepo_handle,
                queued.dirty_retry_op,
            );
        } else {
            self.live_git.pending = None;
            self.live_git.dialog = None;
            self.live_git.after_write = None;
            self.live_git.active_write = None;
            self.notice(
                self.theme.tr(
                    "Git is disconnected. Refresh and try again.",
                    "Git 服务已断开，请刷新后重试。",
                ),
                cx,
            );
        }
    }

    fn send_git(&mut self, request: Request, data: Value, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service("git", self.active, data, cx) {
            if request.is_write() {
                self.live_git.begin_write(token, request);
            } else {
                self.live_git.pending = Some((token, request));
                self.live_git.failure = None;
            }
        } else {
            self.live_git.pending = None;
            self.live_git.diff_target = None;
            if request.is_write() {
                self.live_git.active_write = None;
                self.notice(
                    self.theme.tr(
                        "Git is disconnected. Refresh and try again.",
                        "Git 服务已断开，请刷新后重试。",
                    ),
                    cx,
                );
            } else if request == Request::Repositories {
                self.live_git.repositories_failed = true;
            } else if request == Request::PreviewDiff {
                if let Some(preview) = &mut self.live_git.diff_preview {
                    preview.diff_failed = true;
                }
            } else if request == Request::PushTags {
                self.live_git.pending_push_check = None;
            } else if request == Request::CommitMessage {
                self.live_git.commit_message_loading = false;
                self.live_git.draft.pr.guide.writing_commit = false;
            } else if request == Request::FailureLog {
                self.live_git.failure_log.loading = false;
                self.live_git.failure_log.failed = true;
            } else if request == Request::SetEncoding {
                // Keep existing diff visible on transport error.
            } else if request == Request::PrDraft {
                self.live_git.draft.pr.drafting = false;
            } else if request == Request::MergeOptions {
                self.live_git.active_merge_state_mut().failed = true;
            } else {
                self.live_git.failure = Some(request);
            }
        }
    }

    pub(crate) fn receive_git(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if token == 0
            && let Ok(data) = &result
            && data["action"] == "workspaceChanged"
        {
            self.receive_composer_git_event(data, cx);
            return;
        }
        if self.composer.worktree.handles_token(token) {
            self.receive_composer_git(token, result, window, cx);
            return;
        }
        if let Some(write) = self.live_git.take_write(id, token) {
            let t = self.theme;
            let (outcome, message) = if write.request == Request::CreatePr {
                match result {
                    Ok(data) if data["kind"] == "created" => {
                        let existing = data["existing"].as_bool().unwrap_or(false);
                        (
                            WriteOutcome::Done,
                            if existing {
                                t.tr(
                                    "Pull request already exists for this branch",
                                    "当前分支已存在该拉取请求",
                                )
                            } else {
                                t.tr("Pull request created", "已创建拉取请求")
                            },
                        )
                    }
                    Ok(data) if data["kind"] == "uncertain" => (
                        WriteOutcome::PrUncertain,
                        t.tr(
                            "Pull request result is unknown. Refresh PR status to verify before retrying.",
                            "拉取请求创建结果未知，请先刷新 PR 状态核实后再决定是否重试，避免重复创建。",
                        ),
                    ),
                    Err(code) if code == "auth_required" => (
                        WriteOutcome::Failed,
                        t.tr(
                            "GitHub CLI is not signed in. Sign in with gh auth login and refresh.",
                            "GitHub CLI 未登录，请先运行 gh auth login 后刷新。",
                        ),
                    ),
                    Err(code) if code == "conflict" => (
                        WriteOutcome::Failed,
                        t.tr(
                            "A pull request already exists for this branch. Refreshed status.",
                            "当前分支已存在拉取请求，已刷新状态。",
                        ),
                    ),
                    Err(code) if code == "operation_restricted" => (
                        WriteOutcome::Failed,
                        t.tr(
                            "Pull request was not created because branch, base, or sync state changed. Refresh and review again.",
                            "分支、目标分支或同步状态已变化，未创建拉取请求，请刷新后重新核对。",
                        ),
                    ),
                    _ => (
                        WriteOutcome::PrUncertain,
                        t.tr(
                            "Pull request result is unknown. Refresh PR status to verify before retrying.",
                            "拉取请求创建结果未知，请先刷新 PR 状态核实后再决定是否重试，避免重复创建。",
                        ),
                    ),
                }
            } else if write.request == Request::MergePr {
                match result {
                    Ok(data) if data["kind"] == "merged" => (
                        WriteOutcome::Done,
                        t.tr("Pull request merged", "已合并拉取请求"),
                    ),
                    Ok(data) if data["kind"] == "failed" => {
                        let reason =
                            serde_json::from_value::<MergeFailureReason>(data["reason"].clone())
                                .unwrap_or(MergeFailureReason::Unconfirmed);
                        let blocker =
                            serde_json::from_value::<Option<MergeBlocker>>(data["blocker"].clone())
                                .unwrap_or(None);
                        if self.live_git.id == write.id
                            && self.live_git.workspace == write.workspace
                        {
                            self.live_git.active_merge_state_mut().last_failure =
                                Some((reason, blocker));
                        }
                        let msg = match reason {
                            MergeFailureReason::Stale => t.tr(
                                "Pull request changed before merge. Review the latest state and try again.",
                                "合并前拉取请求已更新，请核对最新状态后重试。",
                            ),
                            MergeFailureReason::Blocked => t.tr(
                                "Pull request cannot be merged right now due to repository rules or checks.",
                                "由于仓库规则或检查限制，当前无法合并此拉取请求。",
                            ),
                            MergeFailureReason::Method => t.tr(
                                "Selected merge method is not allowed by this repository.",
                                "该仓库不允许使用所选合并方式。",
                            ),
                            MergeFailureReason::Permission => t.tr(
                                "You do not have permission to merge this pull request.",
                                "你没有权限合并此拉取请求。",
                            ),
                            MergeFailureReason::Rejected => t.tr(
                                "Merge was rejected by the remote host.",
                                "远程仓库拒绝了此次合并。",
                            ),
                            MergeFailureReason::Unconfirmed => t.tr(
                                "Merge result is unknown. Refresh PR status to verify.",
                                "合并结果未知，请刷新 PR 状态确认。",
                            ),
                        };
                        (WriteOutcome::Failed, msg)
                    }
                    _ => (
                        WriteOutcome::Failed,
                        t.tr(
                            "Could not merge pull request. Refresh PR status and try again.",
                            "无法合并拉取请求，请刷新 PR 状态后重试。",
                        ),
                    ),
                }
            } else if write.request == Request::Discard
                && result
                    .as_ref()
                    .is_err_and(|code| code == "discard_unverified")
            {
                (
                    WriteOutcome::Failed,
                    t.tr(
                        "Nothing discarded. Some files could not be verified. Check read access and exclude files over 20 MiB.",
                        "未还原任何更改。部分文件无法核验，请检查读取权限并排除超过 20 MiB 的文件。",
                    ),
                )
            } else if let Ok(data) = &result
                && data["kind"] == "dirtyConflict"
                && let Some(op) = write.dirty_retry_op.clone()
            {
                let files = data["files"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let mentions_untracked = data["mentionsUntracked"].as_bool().unwrap_or(false);
                if self.live_git.id == write.id && self.live_git.workspace == write.workspace {
                    self.live_git.draft.dirty_include_untracked = mentions_untracked;
                    self.live_git.dialog = Some(GitDialog::DirtyConflict {
                        operation: op,
                        files,
                        mentions_untracked,
                    });
                    if self.active == write.id && self.pane != Some(crate::Pane::Git) {
                        self.show_pane(Some(crate::Pane::Git), cx);
                    }
                }
                (
                    WriteOutcome::DirtyConflict,
                    t.tr(
                        "Local changes would be overwritten. Stash and continue, or resolve them first.",
                        "本地更改会被覆盖，可暂存后继续或先处理本地更改。",
                    ),
                )
            } else {
                let done = result.is_ok_and(|data| data["kind"] == "done");
                let outcome = if done {
                    WriteOutcome::Done
                } else {
                    WriteOutcome::Failed
                };
                let msg = match (write.request, done) {
                    (Request::Commit, true) => t.tr("Changes committed", "已提交更改"),
                    (Request::Commit, false) => t.tr(
                        "Commit failed. Review the changes and try again.",
                        "提交失败，请核对更改后重试。",
                    ),
                    (Request::Discard, true) => t.tr("Changes discarded", "已还原更改"),
                    (Request::Discard, false) => t.tr(
                        "Could not discard changes. Refresh and review the files again.",
                        "还原更改失败，请刷新并重新核对文件。",
                    ),
                    (Request::Switch, true) => t.tr("Branch switched", "已切换分支"),
                    (Request::Switch, false) => t.tr(
                        "Could not switch branches. Check your local changes.",
                        "无法切换分支，请检查本地更改。",
                    ),
                    (Request::CreateBranch, true) => t.tr("Branch created", "已创建并切换分支"),
                    (Request::CreateBranch, false) => t.tr(
                        "Could not create branch. Check the branch name and local changes.",
                        "无法创建分支，请检查分支名称与本地更改。",
                    ),
                    (Request::StashPush, true) => t.tr("Changes stashed", "已保存暂存"),
                    (Request::StashPush, false) => t.tr(
                        "Could not create stash. Review the changes and try again.",
                        "创建暂存失败，请核对更改后重试。",
                    ),
                    (Request::StashApply, true) => t.tr("Stash applied", "已应用暂存"),
                    (Request::StashApply, false) => t.tr(
                        "Could not apply stash. Check for local conflicts.",
                        "应用暂存失败，请检查本地更改或冲突。",
                    ),
                    (Request::StashPop, true) => t.tr("Stash popped", "已弹出并应用暂存"),
                    (Request::StashPop, false) => t.tr(
                        "Could not pop stash. Check for local conflicts.",
                        "弹出暂存失败，请检查本地更改或冲突。",
                    ),
                    (Request::StashDrop, true) => t.tr("Stash dropped", "已删除暂存"),
                    (Request::StashDrop, false) => t.tr(
                        "Could not drop stash. Refresh and try again.",
                        "删除暂存失败，请刷新后重试。",
                    ),
                    (Request::Fetch, true) => t.tr("Fetched from remote", "已从远端获取更新"),
                    (Request::Fetch, false) => t.tr(
                        "Fetch failed. Check your remote connection and try again.",
                        "远端获取失败，请检查远端连接后重试。",
                    ),
                    (Request::Pull, true) => t.tr("Pulled from upstream", "已从上游拉取更新"),
                    (Request::Pull, false) => t.tr(
                        "Pull failed. Check local changes or diverged history.",
                        "拉取失败，请检查本地更改或分支分叉状态。",
                    ),
                    (Request::Push, true) => t.tr("Pushed to remote", "已推送到远端"),
                    (Request::Push, false) => t.tr(
                        "Push failed. Fetch remote changes and try again.",
                        "推送失败，请先获取远端更新后重试。",
                    ),
                    (Request::PublishBranch, true) => {
                        t.tr("Branch published to remote", "已发布分支到远端")
                    }
                    (Request::PublishBranch, false) => t.tr(
                        "Could not publish branch. Check remote settings and try again.",
                        "发布分支失败，请检查远程仓库设置后重试。",
                    ),
                    (Request::PublishRepo, true) => {
                        t.tr("Repository published to GitHub", "已发布仓库到 GitHub")
                    }
                    (Request::PublishRepo, false) => t.tr(
                        "Could not publish repository. Check GitHub CLI login and repository name.",
                        "发布仓库失败，请检查 GitHub CLI 登录状态与仓库名称。",
                    ),
                    (_, true) => t.tr("Git operation completed", "Git 操作已完成"),
                    (_, false) => t.tr("Git operation failed", "Git 操作失败"),
                };
                (outcome, msg)
            };
            if outcome == WriteOutcome::Failed
                && !matches!(write.request, Request::CreatePr | Request::MergePr)
                && self.live_git.id == write.id
                && self.live_git.workspace == write.workspace
            {
                self.live_git.last_failure = Some(LastGitFailure {
                    operation: write.request,
                    subrepo_handle: write.subrepo_handle.clone(),
                });
            }
            let cleanup = self.live_git.finish_write(&write, outcome);
            if let Some(input) = cleanup.clear_commit {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
            if let Some(input) = cleanup.clear_stash {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
            if let Some(input) = cleanup.clear_pr_title {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
            if let Some(input) = cleanup.clear_pr_body {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
            if outcome == WriteOutcome::DirtyConflict
                && self.pane != Some(crate::Pane::Git)
                && self.live_git.id == write.id
                && self.live_git.workspace == write.workspace
            {
                self.show_pane(Some(crate::Pane::Git), cx);
            }
            if self.live_git.id == write.id && self.live_git.workspace == write.workspace {
                self.ensure_git(window, cx);
            }
            self.notice(message, cx);
            cx.notify();
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        let Some(workspace) = session.workspace_folder() else {
            return;
        };
        if self.live_git.id != id || self.live_git.workspace != workspace {
            return;
        }
        if token == 0 {
            let reviewing = self.live_git.dialog.is_some() && self.active == id;
            if let Ok(data) = result
                && self.live_git.invalidate(&data)
            {
                if reviewing {
                    self.notice(
                        self.theme.tr(
                            "Files changed. Review your selection again.",
                            "工作区有变化，请重新核对所选文件。",
                        ),
                        cx,
                    );
                }
                cx.notify();
            }
            return;
        }
        if token != 0
            && self
                .live_git
                .pending_copy_commit_msg
                .as_ref()
                .is_some_and(|(pending_token, _)| *pending_token == token)
            && let Some((_, fallback_subject)) = self.live_git.pending_copy_commit_msg.take()
        {
            let msg = result
                .ok()
                .and_then(|data| serde_json::from_value::<Details>(data).ok())
                .map(|detail| format_commit_message(&detail.subject, &detail.body))
                .unwrap_or(fallback_subject);
            cx.write_to_clipboard(ClipboardItem::new_string(msg));
            self.notice(self.theme.tr("Commit message copied", "已复制提交说明"), cx);
            return;
        }
        if token != 0
            && self
                .live_git
                .pending_ref_search
                .is_some_and(|(pending_token, _)| pending_token == token)
            && let Some((_, seq)) = self.live_git.pending_ref_search.take()
        {
            if seq == self.live_git.references.seq {
                let parsed = result
                    .ok()
                    .and_then(|v| serde_json::from_value::<ReferenceSearchResponse>(v).ok())
                    .unwrap_or(ReferenceSearchResponse::Unavailable {
                        reason: ReferenceUnavailableReason::Failed,
                    });
                self.live_git.references.apply(parsed);
                cx.notify();
            }
            return;
        }
        if token != 0
            && self
                .live_git
                .pending_avatar
                .as_ref()
                .is_some_and(|(pending_token, _)| *pending_token == token)
            && let Some((_, login)) = self.live_git.pending_avatar.take()
        {
            match result {
                Ok(data) => {
                    if let Some(encoded) = data["avatar"].as_str().map(str::to_owned) {
                        let background = cx.background_executor().clone();
                        cx.spawn(async move |this, cx| {
                            let decoded = background
                                .spawn(async move { avatar::decode_avatar(&encoded) })
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                this.live_git.avatars.finish_decoded(&login, true, decoded);
                                cx.notify();
                            });
                        })
                        .detach();
                    } else {
                        self.live_git.avatars.finish_decoded(&login, false, None);
                        cx.notify();
                    }
                }
                Err(_) => {
                    self.live_git.avatars.mark_failed(&login);
                    cx.notify();
                }
            }
            return;
        }
        if token != 0
            && self
                .live_git
                .pending_commit_avatar
                .as_ref()
                .is_some_and(|(pending_token, _)| *pending_token == token)
            && let Some((_, key)) = self.live_git.pending_commit_avatar.take()
        {
            let cache_key = avatar::commit_avatar_cache_key(&key);
            match result {
                Ok(data) => {
                    if let Some(encoded) = data["avatar"].as_str().map(str::to_owned) {
                        let background = cx.background_executor().clone();
                        cx.spawn(async move |this, cx| {
                            let decoded = background
                                .spawn(async move { avatar::decode_avatar(&encoded) })
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                this.live_git
                                    .avatars
                                    .finish_decoded(&cache_key, true, decoded);
                                this.live_git.queue_next_commit_avatar();
                                this.flush_git_aux_requests(cx);
                                cx.notify();
                            });
                        })
                        .detach();
                    } else {
                        self.live_git
                            .avatars
                            .finish_decoded(&cache_key, false, None);
                        self.live_git.queue_next_commit_avatar();
                        self.flush_git_aux_requests(cx);
                        cx.notify();
                    }
                }
                Err(_) => {
                    self.live_git.avatars.mark_failed(&cache_key);
                    self.live_git.queue_next_commit_avatar();
                    self.flush_git_aux_requests(cx);
                    cx.notify();
                }
            }
            return;
        }
        let Some(request) = self.live_git.accepts(id, workspace, token) else {
            return;
        };
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let data = background
                .spawn(async move { ReadResult::decode(request, result) })
                .await;
            _ = this.update(cx, |this, cx| {
                if this
                    .sessions
                    .get(id)
                    .and_then(|s| s.workspace_folder())
                    .and_then(|w| this.live_git.accepts(id, w, token))
                    == Some(request)
                {
                    let had_dialog = this.live_git.dialog.is_some();
                    let target_notice = this.live_git.apply(token, request, data);
                    this.flush_git_aux_requests(cx);
                    if !had_dialog
                        && this.live_git.dialog.is_some()
                        && this.active == id
                        && this.pane != Some(crate::Pane::Git)
                    {
                        this.show_pane(Some(crate::Pane::Git), cx);
                    }
                    if let Some(notice) = target_notice
                        && this.active == id
                        && matches!(this.pane, Some(crate::Pane::Git | crate::Pane::Diff))
                    {
                        let t = this.theme;
                        this.notice(
                            match notice {
                                TargetNotice::NoWorkingChanges => t.tr(
                                    "No working tree changes for this file.",
                                    "该文件当前在工作区没有未提交改动。",
                                ),
                                TargetNotice::NotGitRepo => {
                                    t.tr("Not a Git repository.", "当前工作区不是 Git 仓库。")
                                }
                                TargetNotice::RepositoryAdded => {
                                    t.tr("Repository added", "已添加子仓库")
                                }
                                TargetNotice::RepositoryAlreadyPresent => t.tr(
                                    "Repository is already in this project",
                                    "该仓库已在当前项目中",
                                ),
                                TargetNotice::RepositoryAddFailed => t.tr(
                                    "Choose a Git repository folder inside this project.",
                                    "请选择此项目目录内有效的 Git 仓库文件夹。",
                                ),
                            },
                            cx,
                        );
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

pub(crate) struct SplitDiffRow<'a> {
    pub left: Option<(usize, &'a str)>,
    pub right: Option<(usize, &'a str)>,
    pub paired_edit: bool,
    pub marker: Option<&'a str>,
}

/// Pairs consecutive deleted and added diff rows into aligned side-by-side rows.
pub(crate) fn build_split_diff_rows(
    rows: &[(Option<usize>, Option<usize>, String)],
) -> Vec<SplitDiffRow<'_>> {
    let mut out = Vec::with_capacity(rows.len());
    let mut i = 0;
    while i < rows.len() {
        let (a, b, line) = &rows[i];
        match (a, b) {
            (Some(_), None) | (None, Some(_)) => {
                let mut dels: Vec<(usize, &str)> = Vec::new();
                let mut adds: Vec<(usize, &str)> = Vec::new();
                while i < rows.len() {
                    match &rows[i] {
                        (Some(old_ln), None, text) => {
                            dels.push((*old_ln, text.as_str()));
                            i += 1;
                        }
                        (None, Some(new_ln), text) => {
                            adds.push((*new_ln, text.as_str()));
                            i += 1;
                        }
                        _ => break,
                    }
                }
                let paired = !dels.is_empty() && !adds.is_empty();
                let count = dels.len().max(adds.len());
                for idx in 0..count {
                    out.push(SplitDiffRow {
                        left: dels.get(idx).copied(),
                        right: adds.get(idx).copied(),
                        paired_edit: paired && idx < dels.len() && idx < adds.len(),
                        marker: None,
                    });
                }
            }
            (Some(old_ln), Some(new_ln)) => {
                out.push(SplitDiffRow {
                    left: Some((*old_ln, line.as_str())),
                    right: Some((*new_ln, line.as_str())),
                    paired_edit: false,
                    marker: None,
                });
                i += 1;
            }
            (None, None) => {
                out.push(SplitDiffRow {
                    left: None,
                    right: None,
                    paired_edit: false,
                    marker: Some(line.as_str()),
                });
                i += 1;
            }
        }
    }
    out
}

fn unified_change_starts(rows: &[(Option<usize>, Option<usize>, String)]) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut in_change = false;
    for (idx, (a, b, _)) in rows.iter().enumerate() {
        let changed = a.is_some() != b.is_some();
        if changed && !in_change {
            starts.push(idx);
        }
        in_change = changed;
    }
    starts
}

fn split_change_starts(rows: &[(Option<usize>, Option<usize>, String)]) -> Vec<usize> {
    let paired = build_split_diff_rows(rows);
    let mut starts = Vec::new();
    let mut in_change = false;
    for (idx, row) in paired.iter().enumerate() {
        let changed = row.paired_edit || (row.left.is_some() != row.right.is_some());
        if changed && !in_change {
            starts.push(idx);
        }
        in_change = changed;
    }
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_diff_pairs_deletions_and_additions_and_tracks_change_starts() {
        let rows = vec![
            (Some(1), Some(1), "ctx".to_owned()),
            (Some(2), None, "old a".to_owned()),
            (Some(3), None, "old b".to_owned()),
            (None, Some(2), "new a".to_owned()),
            (Some(4), Some(3), "ctx2".to_owned()),
            (None, Some(4), "added".to_owned()),
        ];
        let paired = build_split_diff_rows(&rows);
        assert_eq!(paired.len(), 5);
        assert_eq!(paired[0].left, Some((1, "ctx")));
        assert_eq!(paired[0].right, Some((1, "ctx")));
        assert!(!paired[0].paired_edit);
        assert_eq!(paired[1].left, Some((2, "old a")));
        assert_eq!(paired[1].right, Some((2, "new a")));
        assert!(paired[1].paired_edit);
        assert_eq!(paired[2].left, Some((3, "old b")));
        assert_eq!(paired[2].right, None);
        assert!(!paired[2].paired_edit);
        assert_eq!(paired[4].left, None);
        assert_eq!(paired[4].right, Some((4, "added")));
        assert_eq!(unified_change_starts(&rows), vec![1, 5]);
        assert_eq!(split_change_starts(&rows), vec![1, 4]);
    }

    fn load(state: &mut State, version: u32, files: &[&str]) {
        let changes: Vec<_> = files
            .iter()
            .map(|path| json!({"path":path,"status":"modified","insertions":1,"deletions":0}))
            .collect();
        let data = json!({
            "kind":"repo","branch":"local","oid":null,"detached":false,"operation":null,
            "conflicts":0,"insertions":files.len(),"deletions":0,"commits":[],
            "files":changes,"omitted":0
        });
        state.pending = Some((version, Request::Status));
        state.apply(
            version,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(data)),
        );
        assert!(state.repo().is_some());
    }

    #[test]
    fn reads_once_and_rejects_superseded_file_and_project_responses() {
        let mut state = State::default();
        state.bind(4, "/work");
        assert_eq!(
            state.read().unwrap().1,
            json!({"action":"status","project":"/work"})
        );
        state.pending = Some((11, Request::Status));
        assert!(state.read().is_none());
        assert!(state.accepts(5, "/work", 11).is_none());
        assert!(state.accepts(4, "/other", 11).is_none());
        assert!(state.accepts(4, "/work", 12).is_none());
        load(&mut state, 11, &["a", "b"]);
        assert!(state.read().is_none());
        state.toggle_diff(1);
        assert_eq!(
            state.read().unwrap().1,
            json!({
                "action":"diff","project":"/work","path":"b","oid":null,"version":11
            })
        );
        state.pending = Some((12, Request::Diff));
        state.toggle_diff(0);
        state.pending = Some((13, Request::Diff));
        state.apply(12, Request::Diff, ReadResult::Diff(Diff::Binary, None));
        assert!(state.diff.is_none());
        state.bind(4, "/other");
        assert!(state.accepts(4, "/work", 13).is_none());
        assert!(state.repo().is_none() && state.draft.selected.is_empty());
    }

    #[test]
    fn refresh_follows_the_expanded_path_and_drops_in_flight_snapshots() {
        let mut state = State::default();
        state.bind(4, "/work");
        load(&mut state, 1, &["a", "b"]);
        state.toggle_diff(1);
        state.refresh();
        state.pending = Some((2, Request::Status));
        assert!(!state.invalidate(&json!({"action":"changed","version":0,"project":"/work"})));
        assert!(state.invalidate(&json!({"action":"changed","version":2,"project":"/work"})));
        state.apply(
            2,
            Request::Status,
            ReadResult::Status(Snapshot::Empty, None),
        );
        assert!(state.status.is_none());
        load(&mut state, 3, &["b", "a"]);
        assert_eq!(state.expanded, Some(0));
        assert_eq!(state.read().unwrap().1["path"], "b");
        state.refresh();
        load(&mut state, 4, &["a"]);
        assert!(state.expanded.is_none() && state.read().is_none());
    }

    #[test]
    fn duplicate_path_rows_are_independent_for_discard_and_block_path_only_commits() {
        for subrepo in [false, true] {
            let mut state = State::default();
            state.bind(2, "/work");
            let data = json!({
                "handle":"child",
                "kind":"repo","branch":"local","oid":null,"detached":false,"operation":null,
                "conflicts":0,"insertions":2,"deletions":1,"commits":[],"omitted":0,
                "files":[
                    {"path":"a","status":"deleted","insertions":0,"deletions":1},
                    {"path":"a","status":"untracked","insertions":1,"deletions":0},
                    {"path":"b","status":"modified","insertions":1,"deletions":0}
                ]
            });
            if subrepo {
                load(&mut state, 4, &["root"]);
                let mut sub = SubRepoState::new("child".into(), "child".into(), None);
                sub.status = Some(serde_json::from_value(data).unwrap());
                sub.sync_selection();
                state.active_subrepo = Some(sub);
            } else {
                state.pending = Some((4, Request::Status));
                state.apply(
                    4,
                    Request::Status,
                    ReadResult::decode(Request::Status, Ok(data)),
                );
            }
            assert_eq!(state.active_selected().len(), 3);
            state.submit_commit("both");
            assert!(state.take_queued_write().is_none());
            state.select(None);
            assert!(state.active_selected().is_empty());
            state.select(Some(2));
            state.submit_commit("unrelated");
            assert_eq!(
                state.take_queued_write().unwrap().data["paths"],
                json!(["b"])
            );
            state.select(Some(2));
            state.select(Some(0));
            assert_eq!(state.active_selected().len(), 1);
            state.submit_commit("deletion");
            assert!(state.take_queued_write().is_none());
            state.request_commit_message();
            assert!(!state.commit_message_loading);
            state.review_discard_selected();
            state.confirm_discard();
            let write = state.take_queued_write().unwrap();
            assert_eq!(
                write.data["entries"],
                json!([{"path":"a","status":"deleted"}])
            );
            assert_eq!(write.data["handle"].as_str(), subrepo.then_some("child"));
        }
    }

    #[test]
    fn commit_executes_immediately_bound_to_selected_files_and_version() {
        let mut state = State::default();
        state.bind(2, "/work");
        load(&mut state, 4, &["a", "b"]);
        state.select(Some(0));
        assert!(state.take_queued_write().is_none());
        state.submit_commit("   ");
        assert!(state.dialog.is_none());
        assert!(state.take_queued_write().is_none());
        state.submit_commit("  修正文件  ");
        assert!(state.dialog.is_none());
        assert!(state.read().is_none());
        let queued = state.take_queued_write().expect("immediate commit write");
        assert_eq!(queued.request, Request::Commit);
        assert_eq!(
            queued.data,
            json!({
                "action":"commit","version":4,"project":"/work",
                "paths":["b"],"message":"修正文件"
            })
        );
        assert!(!state.invalidate(&json!({"action":"changed","version":3,"project":"/work"})));
        assert!(!state.invalidate(&json!({"action":"changed","version":4,"project":"/other"})));
        assert!(state.invalidate(&json!({"action":"changed","version":4,"project":"/work"})));
        load(&mut state, 5, &["a", "b", "new"]);
        assert!(state.take_queued_write().is_none());
        assert_eq!(
            state.draft.selected,
            BTreeSet::from([ChangeKey {
                path: "b".into(),
                status: Change::Modified
            }])
        );
        state.submit_commit("ok");
        assert!(state.take_queued_write().is_some());
        state.begin_write(6, Request::Commit);
        assert!(state.take_queued_write().is_none());
        assert!(!state.invalidate(&json!({"action":"changed","version":5,"project":"/work"})));
        assert!(state.writing());
    }

    #[test]
    fn invalid_or_failed_loads_do_not_turn_into_empty_repositories_or_retry_loops() {
        for result in [Err("request_failed".into()), Ok(json!({"kind":"repo"}))] {
            let mut state = State::default();
            state.bind(3, "/work");
            state.pending = Some((1, Request::Status));
            state.apply(
                1,
                Request::Status,
                ReadResult::decode(Request::Status, result),
            );
            assert!(state.failure == Some(Request::Status));
            assert!(state.status.is_none() && state.read().is_none());
            state.refresh();
            assert!(state.read().is_some());
        }
        assert!(matches!(
            ReadResult::decode(Request::Status, Ok(json!({"kind":"empty"}))),
            ReadResult::Status(Snapshot::Empty, None)
        ));
        assert!(matches!(
            ReadResult::decode(Request::Status, Ok(json!({"kind":"stale"}))),
            ReadResult::Status(Snapshot::Stale, None)
        ));
    }

    #[test]
    fn conflict_and_remote_branches_never_produce_a_write_request() {
        let mut state = State::default();
        state.bind(1, "/work");
        load(&mut state, 8, &["one"]);
        let Some(Snapshot::Repo(repo)) = &mut state.status else {
            unreachable!()
        };
        repo.conflicts = 1;
        state.submit_commit("cannot commit");
        assert!(state.take_queued_write().is_none());
        let Some(Snapshot::Repo(repo)) = &mut state.status else {
            unreachable!()
        };
        repo.conflicts = 0;
        state.navigate(Page::Branches);
        state.branches = Some(Branches {
            omitted: 0,
            remotes: Vec::new(),
            branches: vec![
                Branch {
                    name: "origin/a".into(),
                    current: false,
                    remote: true,
                    selectable: false,
                    committed_at: None,
                    in_worktree: false,
                    worktree_action: None,
                },
                Branch {
                    name: "a".into(),
                    current: false,
                    remote: false,
                    selectable: true,
                    committed_at: None,
                    in_worktree: false,
                    worktree_action: None,
                },
            ],
        });
        state.review_switch(0);
        assert!(state.take_queued_write().is_none());
        state.review_switch(1);
        assert!(state.dialog.is_none());
        let queued = state.take_queued_write().expect("immediate branch switch");
        assert_eq!(queued.request, Request::Switch);
        assert_eq!(
            queued.data,
            json!({
                "action":"switch","project":"/work","version":8,"branch":"a","create":false
            })
        );
        state.bind(2, "/work");
        assert!(state.dialog.is_none());
        assert!(state.take_queued_write().is_none());
    }

    #[test]
    fn graph_pagination_and_commit_navigation_preserve_return_route() {
        let mut state = State::default();
        state.bind(1, "/work");
        load(&mut state, 5, &[]);
        state.navigate(Page::Graph);
        assert_eq!(
            state.read().unwrap().1,
            json!({
                "action":"graph","project":"/work","version":5,"limit":80,"skip":0
            })
        );
        state.pending = Some((6, Request::Graph));
        state.apply(
            6,
            Request::Graph,
            ReadResult::decode(
                Request::Graph,
                Ok(json!({
                    "commits":[{
                        "oid":"a".repeat(40),
                        "shortOid":"aaaaaaa",
                        "parents":[],
                        "subject":"init",
                        "author":"Dev",
                        "refs":[{"name":"main","kind":"local","current":true}]
                    }],
                    "hasMore":true,
                    "nextSkip":1,
                    "omitted":0
                })),
            ),
        );
        assert!(state.read().is_none());
        state.request_more_graph();
        assert_eq!(
            state.read().unwrap().1,
            json!({
                "action":"graph","project":"/work","version":5,"limit":80,"skip":1
            })
        );
        state.navigate(Page::Commit {
            oid: "a".repeat(40),
            from_graph: true,
        });
        assert_eq!(state.read().unwrap().0, Request::Details);
        state.refresh();
        assert_eq!(state.page, Page::Graph);
    }

    #[test]
    fn stash_and_remote_actions_match_upstream_confirmation_rules_and_guards() {
        let mut state = State::default();
        state.bind(1, "/work");
        let data = json!({
            "kind":"repo","branch":"main","defaultBranch":"main","oid":"a".repeat(40),"detached":false,
            "upstream":{"name":"origin/main","ahead":2,"behind":0},
            "remote":{"name":"origin","provider":"github"},
            "push":{"kind":"remote","remote":"origin","branch":"main","setUpstream":false,"allowed":true},
            "operation":null,"conflicts":0,"tracked":1,"untracked":0,
            "insertions":2,"deletions":1,"commits":[],
            "files":[{"path":"a.txt","status":"modified","insertions":2,"deletions":1}],
            "omitted":0
        });
        state.pending = Some((9, Request::Status));
        state.apply(
            9,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(data)),
        );

        state.toggle_stash_open();
        assert_eq!(
            state.read().unwrap().1,
            json!({"action":"stashes","project":"/work","version":9})
        );
        state.pending = Some((10, Request::Stashes));
        state.apply(
            10,
            Request::Stashes,
            ReadResult::decode(
                Request::Stashes,
                Ok(json!({
                    "entries":[{
                        "ref":"stash@{0}",
                        "oid":"b".repeat(40),
                        "branch":"main",
                        "message":"wip"
                    }],
                    "omitted":0
                })),
            ),
        );

        // Stash push, apply, pop, and fetch execute immediately without redundant confirmation.
        state.review_stash_push("line1\nline2", false);
        assert!(state.take_queued_write().is_none());
        state.review_stash_push("  save work  ", true);
        assert!(state.dialog.is_none());
        assert_eq!(
            state.take_queued_write().unwrap().data,
            json!({
                "action":"stashPush","project":"/work","version":9,
                "message":"save work","includeUntracked":true
            })
        );

        state.review_stash_apply(0);
        assert_eq!(
            state.take_queued_write().unwrap().data,
            json!({
                "action":"stashApply","project":"/work","version":9,
                "ref":"stash@{0}","oid":"b".repeat(40)
            })
        );

        state.stash_pop(0);
        assert_eq!(
            state.take_queued_write().unwrap().data,
            json!({
                "action":"stashPop","project":"/work","version":9,
                "ref":"stash@{0}","oid":"b".repeat(40)
            })
        );

        // Destructive stashDrop requires upstream confirmation dialog.
        state.review_stash_drop(0);
        assert!(matches!(state.dialog, Some(GitDialog::DropStash { .. })));
        assert!(state.take_queued_write().is_none());
        state.confirm_stash_drop();
        assert_eq!(
            state.take_queued_write().unwrap().data,
            json!({
                "action":"stashDrop","project":"/work","version":9,
                "confirmed":true,"ref":"stash@{0}","oid":"b".repeat(40)
            })
        );

        // Destructive discard requires upstream confirmation dialog.
        state.review_discard_file(0);
        assert!(matches!(state.dialog, Some(GitDialog::Discard { .. })));
        assert!(state.take_queued_write().is_none());
        state.confirm_discard();
        assert_eq!(
            state.take_queued_write().unwrap().data,
            json!({
                "action":"discard","project":"/work","version":9,
                "confirmed":true,"entries":[{"path":"a.txt","status":"modified"}]
            })
        );

        state.review_fetch();
        assert_eq!(
            state.take_queued_write().unwrap().data,
            json!({"action":"fetch","project":"/work","version":9,"remote":"origin"})
        );

        // A push to the default branch has a single confirmation, including optional tags.
        state.push_now();
        assert_eq!(
            state.read().unwrap(),
            (
                Request::PushTags,
                json!({"action":"pushTags","project":"/work","version":9,"remote":"origin","branch":"main"})
            )
        );
        state.pending = Some((11, Request::PushTags));
        state.apply(
            11,
            Request::PushTags,
            ReadResult::decode(Request::PushTags, Ok(json!({"tags":[]}))),
        );
        assert!(matches!(
            state.dialog,
            Some(GitDialog::ConfirmPush {
                to_default_branch: true,
                ..
            })
        ));
        assert!(state.take_queued_write().is_none());
        state.confirm_push_dialog(false);
        assert_eq!(
            state.take_queued_write().unwrap().data,
            json!({
                "action":"push","project":"/work","version":9,
                "confirmed":true,"remote":"origin","branch":"main"
            })
        );

        // Diverged branch cannot pull and behind branch cannot push.
        let Some(Snapshot::Repo(repo)) = &mut state.status else {
            unreachable!()
        };
        repo.upstream = Some(Upstream {
            name: "origin/main".into(),
            ahead: 1,
            behind: 1,
        });
        state.review_pull();
        assert!(state.take_queued_write().is_none());
        state.push_now();
        assert!(state.pending_push_check.is_none());
    }

    #[test]
    fn in_flight_write_survives_session_switch_and_scopes_draft_cleanup() {
        let mut state = State::default();
        state.bind(1, "/repo/.kettu/worktrees/feat-a");
        load(&mut state, 10, &["a.rs", "b.rs"]);
        state.select(Some(0));
        state.submit_commit("commit worktree");
        assert!(state.take_queued_write().is_some());
        state.begin_write(42, Request::Commit);

        // Switching to another session keeps writing() active and prevents concurrent reads/writes.
        state.bind(2, "/repo");
        assert!(state.writing());
        assert!(state.read().is_none());
        state.draft.selected = BTreeSet::from([ChangeKey {
            path: "other.rs".into(),
            status: Change::Modified,
        }]);
        state.draft.initialized = true;

        // Wrong token or wrong row id never completes the in-flight write.
        assert!(state.take_write(2, 42).is_none());
        assert!(state.take_write(1, 99).is_none());
        assert!(state.writing());

        // Completing the original write with success cleans only session 1's saved draft.
        let completed = state.take_write(1, 42).expect("write should resolve");
        assert!(!state.writing());
        let _ = state.finish_write(&completed, WriteOutcome::Done);
        assert_eq!(
            state.draft.selected,
            BTreeSet::from([ChangeKey {
                path: "other.rs".into(),
                status: Change::Modified
            }])
        );
        assert!(state.draft.initialized);
        // Session 2 can now load its own workspace.
        assert_eq!(
            state.read().unwrap().1,
            json!({"action":"status","project":"/repo"})
        );

        // Returning to session 1 shows its committed selection was reset.
        state.bind(1, "/repo/.kettu/worktrees/feat-a");
        assert!(state.draft.selected.is_empty());
        assert!(!state.draft.initialized);
    }

    #[test]
    fn failed_in_flight_write_across_row_switch_preserves_draft_and_unavailable_workspace_blocks_io()
     {
        let mut state = State::default();
        state.bind(3, "/repo/.kettu/worktrees/feat-b");
        load(&mut state, 20, &["x.rs"]);
        state.draft.stash_composing = true;
        state.review_stash_push("wip", false);
        state.begin_write(77, Request::StashPush);

        // Worktree becomes unavailable (empty workspace folder) while write is in flight.
        state.bind(3, "");
        assert!(state.writing());
        assert!(state.read().is_none());
        assert!(
            state
                .accepts(3, "/repo/.kettu/worktrees/feat-b", 77)
                .is_none()
        );

        // Failure still resolves via take_write and preserves the original workspace's draft.
        let failed = state.take_write(3, 77).expect("failed write must not drop");
        assert!(!state.writing());
        let _ = state.finish_write(&failed, WriteOutcome::Failed);
        // Empty workspace still never issues status or reuses old directory.
        assert!(state.read().is_none());
        state.bind(3, "/repo/.kettu/worktrees/feat-b");
        assert!(state.draft.stash_composing);
    }

    #[test]
    fn focus_working_diff_matches_exact_and_prefixed_without_suffix_guessing() {
        let mut state = State::default();
        state.bind(1, "/repo");

        // Initial load at repo root: only a nested same-suffix file and a renamed file have changes.
        let data = json!({
            "kind":"repo","workspacePrefix":null,"branch":"main","oid":"abc","detached":false,
            "operation":null,"conflicts":0,"insertions":2,"deletions":1,"commits":[],
            "files":[
                {"path":"src/new.rs","oldPath":"src/old.rs","status":"renamed","insertions":1,"deletions":1},
                {"path":"samples/src/config.json","status":"modified","insertions":1,"deletions":0}
            ],
            "omitted":0
        });
        state.pending = Some((10, Request::Status));
        assert_eq!(
            state.apply(
                10,
                Request::Status,
                ReadResult::decode(Request::Status, Ok(data)),
            ),
            None
        );

        // Matches renamed file by oldPath and requests live git.fileDiff with the repo's current path.
        assert_eq!(state.focus_working_diff("src/old.rs"), Some(0));
        assert_eq!(state.expanded, Some(0));
        assert_eq!(
            state.read().unwrap().1,
            json!({
                "action":"diff","project":"/repo","path":"src/new.rs","oid":null,"version":10
            })
        );

        // A single nested same-suffix file (samples/src/config.json) MUST NOT match src/config.json.
        assert_eq!(state.focus_working_diff("src/config.json"), None);
        assert_eq!(
            state.read().unwrap().1,
            json!({"action":"status","project":"/repo"})
        );
        state.pending = Some((11, Request::Status));
        // Stale token 10 is ignored.
        assert_eq!(
            state.apply(
                10,
                Request::Status,
                ReadResult::Status(Snapshot::Empty, None)
            ),
            None
        );
        assert_eq!(
            state.apply(
                11,
                Request::Status,
                ReadResult::decode(
                    Request::Status,
                    Ok(json!({
                        "kind":"repo","workspacePrefix":null,"branch":"main","oid":"abc","detached":false,
                        "operation":null,"conflicts":0,"insertions":1,"deletions":0,"commits":[],
                        "files":[{"path":"samples/src/config.json","status":"modified","insertions":1,"deletions":0}],
                        "omitted":0
                    })),
                ),
            ),
            Some(TargetNotice::NoWorkingChanges)
        );
        assert!(state.expanded.is_none());
        assert!(state.read().is_none());

        // Subdirectory workspace matches strictly via known workspace_prefix, never sibling folders.
        state.bind(1, "/repo/packages/app");
        let sub_data = json!({
            "kind":"repo","workspacePrefix":"packages/app","branch":"main","oid":"abc","detached":false,
            "operation":null,"conflicts":0,"insertions":2,"deletions":0,"commits":[],
            "files":[
                {"path":"packages/other/src/config.json","status":"modified","insertions":1,"deletions":0},
                {"path":"packages/app/src/sub.rs","oldPath":"packages/app/src/prev.rs","status":"renamed","insertions":1,"deletions":0}
            ],
            "omitted":0
        });
        state.pending = Some((12, Request::Status));
        assert_eq!(
            state.apply(
                12,
                Request::Status,
                ReadResult::decode(Request::Status, Ok(sub_data)),
            ),
            None
        );
        assert_eq!(state.focus_working_diff("src/sub.rs"), Some(1));
        assert_eq!(state.focus_working_diff("src/prev.rs"), Some(1));
        assert_eq!(state.focus_working_diff("src/config.json"), None);

        // Non-Git repo surfaces NotGitRepo cleanly and clears the pending target.
        assert_eq!(state.focus_working_diff("README.md"), None);
        state.pending = Some((13, Request::Status));
        assert_eq!(
            state.apply(
                13,
                Request::Status,
                ReadResult::Status(Snapshot::Empty, None)
            ),
            Some(TargetNotice::NotGitRepo)
        );
        assert!(state.diff_target.is_none());

        // Switching session or worktree drops any pending target so it never jumps across sessions.
        assert_eq!(state.focus_working_diff("src/a.rs"), None);
        assert!(state.diff_target.is_some());
        state.bind(2, "/repo/other-worktree");
        assert!(state.diff_target.is_none());
        assert!(state.expanded.is_none());
    }

    #[test]
    fn pr_creation_submits_directly_supports_pushes_first_and_blocks_retry_after_uncertain() {
        let mut state = State::default();
        state.bind(1, "/repo/.kettu/worktrees/feat-pr");
        let oid = "a".repeat(40);
        let status_data = json!({
            "kind":"repo","workspacePrefix":null,"branch":"feature","defaultBranch":"main","oid":oid,"detached":false,
            "upstream":{"name":"origin/feature","ahead":2,"behind":0},
            "remote":{"name":"origin"},
            "push":{"kind":"remote","remote":"origin","branch":"feature","setUpstream":false,"allowed":true},
            "operation":null,"conflicts":0,"tracked":0,"untracked":0,
            "insertions":0,"deletions":0,"commits":[],"files":[],"omitted":0
        });
        state.pending = Some((1, Request::Status));
        state.apply(
            1,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(status_data)),
        );
        state.navigate(Page::PullRequest);
        assert_eq!(state.read().unwrap().0, Request::PullRequest);

        let pr_none = json!({
            "kind":"none",
            "provider":"github",
            "canCreate":true,
            "blockReason":null,
            "defaultBase":"main",
            "baseChoices":["main","release","feature"],
            "target":{
                "headBranch":"feature",
                "headOid":oid,
                "baseRepo":"octo/kettu",
                "headRepo":"octo/kettu",
                "headRef":"feature"
            },
            "confirmToken":"0123456789abcdef0123456789abcdef",
            "uncommittedCount":0,
            "pushesFirst":true
        });
        state.pending = Some((2, Request::PullRequest));
        state.apply(
            2,
            Request::PullRequest,
            ReadResult::decode(Request::PullRequest, Ok(pr_none)),
        );

        // Same-branch selection and blank title are rejected.
        state.select_pr_base("feature".into());
        state.submit_create_pr("Valid title", "body");
        assert!(state.take_queued_write().is_none());

        state.select_pr_base("release".into());
        state.toggle_pr_draft();
        state.submit_create_pr("   ", "body");
        assert!(state.take_queued_write().is_none());

        // Valid selection survives tab switches and queues immediate createPr (no extra confirmation).
        state.navigate(Page::Changes);
        state.navigate(Page::PullRequest);
        assert_eq!(state.draft.pr.base.as_deref(), Some("release"));
        assert!(state.draft.pr.draft_pr);

        state.submit_create_pr("  Ship PR support  ", "Body text");
        assert!(state.dialog.is_none());
        let queued = state
            .take_queued_write()
            .expect("immediate createPr payload");
        assert_eq!(queued.request, Request::CreatePr);
        assert_eq!(
            queued.data,
            json!({
                "action":"createPr",
                "project":"/repo/.kettu/worktrees/feat-pr",
                "version":1,
                "confirmToken":"0123456789abcdef0123456789abcdef",
                "title":"Ship PR support",
                "body":"Body text",
                "base":"release",
                "draft":true,
                "expected":{
                    "headBranch":"feature",
                    "headOid":oid,
                    "baseRepo":"octo/kettu",
                    "headRepo":"octo/kettu",
                    "headRef":"feature"
                }
            })
        );

        // Uncertain outcome across a session switch sets verify_pending on original workspace only.
        state.begin_write(55, Request::CreatePr);
        state.bind(2, "/repo");
        assert!(state.writing());
        let done = state.take_write(1, 55).expect("createPr resolves");
        let _ = state.finish_write(&done, WriteOutcome::PrUncertain);
        assert!(!state.draft.pr.verify_pending);

        state.bind(1, "/repo/.kettu/worktrees/feat-pr");
        assert!(state.draft.pr.verify_pending);
        state.submit_create_pr("Retry without refresh", "");
        assert!(state.take_queued_write().is_none());

        // Independent refresh_pr clears verify_pending and forces a fresh status + PR reload.
        state.refresh_pr();
        assert!(!state.draft.pr.verify_pending);
        assert_eq!(state.read().unwrap().0, Request::Status);
    }

    #[test]
    fn board_readonly_getters_match_session_workspace_and_protect_other_git_work() {
        let mut state = State::default();
        assert!(!state.matches_target(0, "/work"));
        assert!(!state.pending_status());
        assert!(!state.has_protected_other_state(1, "/other"));

        state.bind(0, "/work");
        state.pending = Some((7, Request::Status));
        assert!(state.matches_target(0, "/work"));
        assert!(!state.matches_target(1, "/work"));
        assert!(!state.matches_target(0, "/other"));
        assert!(state.pending_status());
        assert!(state.has_protected_other_state(1, "/other"));

        // Idle loaded status with default selection does not block another session's board read.
        load(&mut state, 7, &["a", "b"]);
        assert!(!state.pending_status());
        assert!(!state.has_protected_other_state(1, "/other"));

        // Customizing staged/selected files protects session 0 from being disturbed.
        state.select(Some(0));
        assert!(state.has_protected_other_state(1, "/other"));
        assert!(!state.has_protected_other_state(0, "/work"));
        state.select(Some(0));
        assert!(!state.has_protected_other_state(1, "/other"));

        // Open confirmation/dialog, queued write, diff inspection, sub-page, stash drawer, and active writes all protect.
        state.review_discard_file(0);
        assert!(state.has_protected_other_state(1, "/other"));
        state.dismiss_dialog();
        assert!(!state.has_protected_other_state(1, "/other"));

        state.toggle_diff(0);
        assert!(state.has_protected_other_state(1, "/other"));
        state.toggle_diff(0);
        assert!(!state.has_protected_other_state(1, "/other"));

        state.navigate(Page::Graph);
        assert!(state.has_protected_other_state(1, "/other"));
        state.navigate(Page::Changes);
        assert!(!state.has_protected_other_state(1, "/other"));

        state.toggle_stash_open();
        assert!(state.has_protected_other_state(1, "/other"));
        state.toggle_stash_open();
        assert!(!state.has_protected_other_state(1, "/other"));

        state.begin_write(9, Request::Commit);
        assert!(state.has_protected_other_state(1, "/other"));
        assert!(state.has_protected_other_state(0, "/work"));
    }

    #[test]
    fn non_repo_container_discovers_subrepos_without_requerying_per_frame() {
        let mut state = State::default();
        state.bind(2, "/container");
        state.enable_repositories();
        assert_eq!(state.read().unwrap().0, Request::Status);
        state.pending = Some((5, Request::Status));
        state.apply(
            5,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(json!({"kind":"empty"}))),
        );
        assert!(matches!(state.status, Some(Snapshot::Empty)));
        // Triggers repositories discovery once even when root is not a Git repository.
        assert_eq!(
            state.read().unwrap(),
            (
                Request::Repositories,
                json!({"action":"repositories","project":"/container","version":5})
            )
        );
        state.pending = Some((6, Request::Repositories));
        let handle = "0123456789abcdef0123456789abcdef";
        state.apply(
            6,
            Request::Repositories,
            ReadResult::decode(
                Request::Repositories,
                Ok(json!({
                    "rootIsRepo": false,
                    "showSwitcher": true,
                    "repositories": [{
                        "handle": handle,
                        "name": "web",
                        "location": "packages/web",
                        "source": "discovered",
                        "isRoot": false,
                        "branch": "main",
                        "ahead": 0,
                        "behind": 0,
                        "changed": 1
                    }],
                    "omitted": 0
                })),
            ),
        );
        // Never re-queries repositories on subsequent renders.
        assert!(state.read().is_none());

        // Unknown handle is ignored; valid handle loads sub-repo read-only status.
        state.select_subrepo("deadbeef");
        assert!(state.active_subrepo.is_none());
        state.select_subrepo(handle);
        assert!(state.active_subrepo.is_some());
        assert_eq!(
            state.read().unwrap(),
            (
                Request::SubrepoStatus,
                json!({"action":"subrepoStatus","project":"/container","version":5,"handle":handle})
            )
        );
        let oid = "1".repeat(40);
        state.pending = Some((7, Request::SubrepoStatus));
        state.apply(
            7,
            Request::SubrepoStatus,
            ReadResult::decode(
                Request::SubrepoStatus,
                Ok(json!({
                    "kind": "repo",
                    "handle": handle,
                    "name": "web",
                    "location": "packages/web",
                    "branch": "main",
                    "oid": oid,
                    "detached": false,
                    "upstream": null,
                    "operation": null,
                    "conflicts": 0,
                    "insertions": 2,
                    "deletions": 1,
                    "files": [{"path": "src/a.ts", "status": "modified", "insertions": 2, "deletions": 1}],
                    "omitted": 0,
                    "commits": [{"subject": "init", "oid": oid, "pushed": false}]
                })),
            ),
        );
        // Root status remains Snapshot::Empty (sub-repo never masquerades as root).
        assert!(matches!(state.status, Some(Snapshot::Empty)));
        assert!(state.repo().is_none());
        assert!(state.read().is_none());

        // Sub-repo diff and commit details work strictly read-only.
        state.subrepo_toggle_diff(0);
        assert_eq!(
            state.read().unwrap(),
            (
                Request::SubrepoDiff,
                json!({
                    "action":"subrepoDiff","project":"/container","version":5,
                    "handle":handle,"path":"src/a.ts","oid":null
                })
            )
        );
        state.navigate(Page::Commit {
            oid: oid.clone(),
            from_graph: false,
        });
        assert_eq!(
            state.read().unwrap(),
            (
                Request::SubrepoDetails,
                json!({
                    "action":"subrepoDetails","project":"/container","version":5,
                    "handle":handle,"oid":oid
                })
            )
        );
        // Returning to root drops sub-repo view cleanly.
        state.return_to_root();
        assert!(state.active_subrepo.is_none());
        assert!(state.read().is_none());

        // Failure on repositories does not loop per frame or block root Git.
        state.refresh_repositories();
        assert_eq!(state.read().unwrap().0, Request::Repositories);
        state.pending = Some((8, Request::Repositories));
        state.apply(8, Request::Repositories, ReadResult::Failed);
        assert!(state.repositories_failed);
        assert!(state.failure.is_none());
        assert!(state.read().is_none());
    }

    #[test]
    fn subrepo_supports_full_writes_protects_root_drafts_and_cleans_up_on_row_switch() {
        let mut state = State::default();
        state.bind(1, "/mono");
        // Without enable_repositories (Board path), repositories is never requested.
        load(&mut state, 10, &["root.rs", "other.rs"]);
        assert!(state.read().is_none());

        // Enable repositories (Git pane path) and load root + child repo.
        state.enable_repositories();
        assert_eq!(state.read().unwrap().0, Request::Repositories);
        let child_handle = "abcdef0123456789abcdef0123456789";
        state.pending = Some((11, Request::Repositories));
        state.apply(
            11,
            Request::Repositories,
            ReadResult::decode(
                Request::Repositories,
                Ok(json!({
                    "rootIsRepo": true,
                    "showSwitcher": true,
                    "repositories": [
                        {
                            "handle": null,
                            "name": "mono",
                            "location": null,
                            "source": "root",
                            "isRoot": true,
                            "branch": "local",
                            "ahead": 0,
                            "behind": 0,
                            "changed": 2
                        },
                        {
                            "handle": child_handle,
                            "name": "child",
                            "location": "packages/child",
                            "source": "discovered",
                            "isRoot": false,
                            "branch": "dev",
                            "ahead": 1,
                            "behind": 0,
                            "changed": 1
                        }
                    ],
                    "omitted": 0
                })),
            ),
        );

        // Customize root selection and open a dialog: switching sub-repo is blocked.
        state.select(Some(1));
        assert_eq!(state.draft.selected.len(), 1);
        state.review_discard_file(0);
        assert!(state.dialog.is_some());
        state.select_subrepo(child_handle);
        assert!(state.active_subrepo.is_none());
        state.dismiss_dialog();

        // Switching during an in-flight write is also blocked.
        state.begin_write(12, Request::Commit);
        state.select_subrepo(child_handle);
        assert!(state.active_subrepo.is_none());
        let _ = state.take_write(1, 12);

        // Entering sub-repo preserves root status/draft and enables full scoped operations.
        state.select_subrepo(child_handle);
        assert!(state.active_subrepo.is_some());
        assert!(state.matches_target(1, "/mono"));
        assert_eq!(
            state.repo().and_then(|r| r.branch.as_deref()),
            Some("local")
        );
        assert!(state.has_protected_other_state(2, "/other"));

        let child_oid = "c".repeat(40);
        state.pending = Some((13, Request::SubrepoStatus));
        state.apply(
            13,
            Request::SubrepoStatus,
            ReadResult::decode(
                Request::SubrepoStatus,
                Ok(json!({
                    "kind": "repo",
                    "handle": child_handle,
                    "name": "child",
                    "location": "packages/child",
                    "branch": "dev",
                    "defaultBranch": "main",
                    "oid": child_oid,
                    "detached": false,
                    "upstream": {"name": "origin/dev", "ahead": 1, "behind": 0},
                    "remote": {"name": "origin", "provider": "github"},
                    "push": {"kind": "remote", "remote": "origin", "branch": "dev", "setUpstream": false, "allowed": true},
                    "operation": null,
                    "conflicts": 0,
                    "tracked": 1,
                    "untracked": 0,
                    "insertions": 2,
                    "deletions": 1,
                    "files": [{"path": "child.ts", "status": "modified", "insertions": 2, "deletions": 1}],
                    "omitted": 0,
                    "commits": []
                })),
            ),
        );

        // Sub-repo commit carries the opaque handle and leaves root draft untouched.
        state.submit_commit("commit in child");
        let queued = state.take_queued_write().expect("subrepo commit");
        assert_eq!(queued.request, Request::Commit);
        assert_eq!(queued.subrepo_handle.as_deref(), Some(child_handle));
        assert_eq!(
            queued.data,
            json!({
                "action": "commit",
                "project": "/mono",
                "version": 10,
                "handle": child_handle,
                "message": "commit in child",
                "paths": ["child.ts"]
            })
        );
        // Completing sub-repo write refreshes only sub-repo, never root draft or root status.
        state.begin_write_for(20, Request::Commit, Some(child_handle.to_owned()), None);
        let done = state.take_write(1, 20).expect("subrepo write resolves");
        let _ = state.finish_write(&done, WriteOutcome::Done);
        assert!(state.repo().is_some());
        assert_eq!(state.draft.selected.len(), 1);
        assert!(
            state
                .active_subrepo
                .as_ref()
                .is_some_and(|sub| sub.status.is_none())
        );

        // subrepoChanged also refreshes only active sub-repo.
        assert!(state.invalidate(&json!({
            "action": "subrepoChanged",
            "project": "/mono",
            "version": 10,
            "handle": child_handle
        })));
        assert!(state.repo().is_some());
        assert_eq!(state.draft.selected.len(), 1);

        // Switching to another session cleans up handles and rejects stale responses.
        state.pending = Some((14, Request::SubrepoStatus));
        state.bind(2, "/other");
        assert!(state.repositories.is_none());
        assert!(state.active_subrepo.is_none());
        assert!(state.accepts(1, "/mono", 14).is_none());
    }

    #[test]
    fn non_default_push_dirty_conflict_and_merge_pr_follow_upstream_flows() {
        let mut state = State::default();
        state.bind(1, "/repo");
        let oid = "a".repeat(40);
        let data = json!({
            "kind":"repo","branch":"feat/x","defaultBranch":"main","oid":oid,"detached":false,
            "upstream":{"name":"origin/feat/x","ahead":1,"behind":0},
            "remote":{"name":"origin","provider":"github","webUrl":"https://github.com/octo/kettu"},
            "push":{"kind":"remote","remote":"origin","branch":"feat/x","setUpstream":false,"allowed":true},
            "operation":null,"conflicts":0,"tracked":1,"untracked":0,
            "insertions":2,"deletions":0,"commits":[],
            "files":[{"path":"src/a.rs","status":"modified","insertions":2,"deletions":0}],
            "omitted":0
        });
        state.pending = Some((1, Request::Status));
        state.apply(
            1,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(data.clone())),
        );
        assert_eq!(state.default_branch(), Some("main"));
        assert_eq!(
            state.remote_web_url(),
            Some("https://github.com/octo/kettu")
        );

        // Non-default branch push with no tags runs immediately (no confirmation dialog).
        state.push_now();
        assert_eq!(state.read().unwrap().0, Request::PushTags);
        state.pending = Some((2, Request::PushTags));
        state.apply(
            2,
            Request::PushTags,
            ReadResult::decode(Request::PushTags, Ok(json!({"tags":[]}))),
        );
        assert!(state.dialog.is_none());
        assert!(state.dialog.is_none());
        let pushed = state
            .take_queued_write()
            .expect("immediate non-default push");
        assert_eq!(pushed.request, Request::Push);
        assert_eq!(
            pushed.data,
            json!({"action":"push","project":"/repo","version":1,"remote":"origin","branch":"feat/x"})
        );

        // Non-default branch push WITH unpushed local tags opens ConfirmPush dialog.
        state.push_now();
        state.pending = Some((3, Request::PushTags));
        state.apply(
            3,
            Request::PushTags,
            ReadResult::decode(
                Request::PushTags,
                Ok(json!({"tags":[{"name":"v1.0.0","oid":oid,"annotated":true}]})),
            ),
        );
        assert!(matches!(
            &state.dialog,
            Some(GitDialog::ConfirmPush { tags, to_default_branch: false, .. }) if tags.len() == 1
        ));
        state.confirm_push_dialog(true);
        let tagged = state.take_queued_write().expect("confirmed tagged push");
        assert_eq!(
            tagged.data,
            json!({
                "action":"push","project":"/repo","version":1,
                "confirmed":true,"remote":"origin","branch":"feat/x","tags":["v1.0.0"]
            })
        );

        // DirtyConflict stashes and retries switch automatically on fresh status.
        state.dialog = Some(GitDialog::DirtyConflict {
            operation: DirtyConflictOp::Switch {
                branch: "main".into(),
                create: false,
            },
            files: vec!["src/a.rs".into()],
            mentions_untracked: false,
        });
        state.confirm_dirty_conflict("save before switch", false);
        let stash = state.take_queued_write().expect("stashPush");
        assert_eq!(stash.request, Request::StashPush);
        state.begin_write(4, Request::StashPush);
        let finished = state.take_write(1, 4).unwrap();
        let _ = state.finish_write(&finished, WriteOutcome::Done);
        state.pending = Some((5, Request::Status));
        state.apply(
            5,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(data)),
        );
        let retry = state.take_queued_write().expect("auto-retry switch");
        assert_eq!(retry.request, Request::Switch);
        assert_eq!(
            retry.data,
            json!({"action":"switch","project":"/repo","version":5,"branch":"main","create":false})
        );

        // MergeOptions loads automatically for open PR and MergePr strictly requires confirmation.
        state.navigate(Page::PullRequest);
        state.pending = Some((6, Request::PullRequest));
        state.apply(
            6,
            Request::PullRequest,
            ReadResult::decode(
                Request::PullRequest,
                Ok(json!({
                    "kind":"pr","provider":"github","number":77,"title":"Merge me","state":"open",
                    "head":"feat/x","base":"main","headOid":oid,"author":"octo","review":"approved",
                    "mergeable":"clean","additions":2,"deletions":0,"changedFiles":1,
                    "canonicalUrl":"https://github.com/octo/kettu/pull/77",
                    "checks":{"state":"passing","passed":1,"failed":0,"pending":0,"runs":[]}
                })),
            ),
        );
        assert_eq!(state.read().unwrap().0, Request::MergeOptions);
        state.pending = Some((7, Request::MergeOptions));
        state.apply(
            7,
            Request::MergeOptions,
            ReadResult::decode(
                Request::MergeOptions,
                Ok(json!({
                    "kind":"options","headOid":oid,"base":"main",
                    "methods":["squash","rebase"],"defaultMethod":"squash","blocker":null
                })),
            ),
        );
        assert!(state.active_merge_state().can_merge());
        state.select_merge_method(MergeMethod::Rebase);
        state.review_merge_pr();
        assert!(matches!(
            &state.dialog,
            Some(GitDialog::MergePr {
                number: 77,
                method: MergeMethod::Rebase,
                ..
            })
        ));
        state.confirm_merge_pr();
        let merge_write = state.take_queued_write().expect("confirmed mergePr");
        assert_eq!(merge_write.request, Request::MergePr);
        assert_eq!(
            merge_write.data,
            json!({
                "action":"mergePr","project":"/repo","version":5,
                "confirmed":true,"headOid":oid,"base":"main","method":"rebase"
            })
        );
    }

    #[test]
    fn diff_preview_stays_isolated_from_git_pane_navigation_and_updates_safely_on_refresh() {
        let mut state = State::default();
        state.bind(1, "/repo");
        load(&mut state, 10, &["src/a.rs", "src/b.rs"]);

        // Expand `src/a.rs` in the Git pane and open `src/b.rs` in the dedicated Diff preview.
        state.toggle_diff(0);
        state.open_diff_preview("src/b.rs");
        assert_eq!(state.expanded, Some(0));
        assert_eq!(
            state
                .diff_preview
                .as_ref()
                .and_then(DiffPreview::matched_repo_path),
            Some("src/b.rs")
        );

        // Diff pane requests PreviewDiff strictly for `src/b.rs`, never `src/a.rs`.
        let (req, payload) = state.read_for_diff().expect("preview diff request");
        assert_eq!(req, Request::PreviewDiff);
        assert_eq!(
            payload,
            json!({
                "action": "diff",
                "project": "/repo",
                "version": 10,
                "path": "src/b.rs",
                "oid": null
            })
        );
        state.pending = Some((11, Request::PreviewDiff));
        let diff_payload = json!({
            "kind": "text",
            "rows": [[null, 1, "fn b() {}"]],
            "truncated": false,
            "masked": false
        });
        assert_eq!(
            state.apply(
                11,
                Request::PreviewDiff,
                ReadResult::decode(Request::PreviewDiff, Ok(diff_payload)),
            ),
            None
        );
        assert!(matches!(
            state.diff_preview.as_ref().and_then(|p| p.diff.as_ref()),
            Some(Diff::Text { rows, .. }) if rows.len() == 1
        ));
        // Git pane's inline diff slot stays untouched.
        assert!(state.diff.is_none());

        // Switching Git pane to Commits does not overwrite or clear the Diff preview target.
        state.navigate(Page::Commits);
        assert_eq!(
            state
                .diff_preview
                .as_ref()
                .and_then(DiffPreview::matched_repo_path),
            Some("src/b.rs")
        );
        assert!(state.diff_preview.as_ref().unwrap().diff.is_some());

        // Watcher invalidation refreshes status; if `src/b.rs` is no longer modified and `src/c.rs`
        // takes index 0, Diff preview reports NotInWorkingTree and never shows `src/c.rs`.
        assert!(state.invalidate(&json!({
            "action": "changed",
            "project": "/repo",
            "version": 10
        })));
        assert_eq!(
            state.diff_preview.as_ref().map(|p| &p.resolution),
            Some(&DiffPreviewResolution::Pending)
        );
        assert!(state.diff_preview.as_ref().unwrap().diff.is_none());
        let (req, _) = state.read_for_diff().expect("status refresh");
        assert_eq!(req, Request::Status);
        load(&mut state, 12, &["src/c.rs"]);
        assert_eq!(
            state.diff_preview.as_ref().map(|p| &p.resolution),
            Some(&DiffPreviewResolution::NotInWorkingTree)
        );
        assert!(state.diff_preview.as_ref().unwrap().diff.is_none());
        assert!(state.read_for_diff().is_none());

        // PreviewDiff failure stops retry loops without poisoning Git pane's `failure`,
        // and explicit retry re-enables PreviewDiff.
        load(&mut state, 13, &["src/b.rs"]);
        assert_eq!(
            state
                .diff_preview
                .as_ref()
                .and_then(DiffPreview::matched_repo_path),
            Some("src/b.rs")
        );
        assert_eq!(state.read_for_diff().unwrap().0, Request::PreviewDiff);
        state.pending = Some((14, Request::PreviewDiff));
        assert_eq!(
            state.apply(14, Request::PreviewDiff, ReadResult::Failed),
            None
        );
        assert!(state.failure.is_none());
        assert!(state.diff_preview.as_ref().unwrap().diff_failed);
        assert!(state.read_for_diff().is_none());
        state.retry_diff_preview();
        assert_eq!(state.read_for_diff().unwrap().0, Request::PreviewDiff);
    }

    #[test]
    fn diff_preview_is_bound_per_session_and_workspace_and_handles_binary_deleted_and_untracked() {
        let mut state = State::default();
        state.bind(1, "/repo/wt-a");
        let status = json!({
            "kind": "repo",
            "workspacePrefix": null,
            "branch": "feat",
            "oid": "abc",
            "detached": false,
            "operation": null,
            "conflicts": 0,
            "insertions": 5,
            "deletions": 2,
            "commits": [],
            "files": [
                {"path": "assets/icon.png", "status": "modified", "insertions": null, "deletions": null},
                {"path": "src/deleted.rs", "status": "deleted", "insertions": 0, "deletions": 2},
                {"path": "notes.md", "status": "untracked", "insertions": 5, "deletions": 0}
            ],
            "omitted": 0
        });
        state.pending = Some((20, Request::Status));
        state.apply(
            20,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(status)),
        );

        // Open binary file, then untracked file, then deleted file; revision changes on target change.
        state.open_diff_preview("assets/icon.png");
        let rev1 = state.diff_preview.as_ref().unwrap().revision;
        state.pending = Some((21, Request::PreviewDiff));
        state.apply(
            21,
            Request::PreviewDiff,
            ReadResult::decode(Request::PreviewDiff, Ok(json!({"kind": "binary"}))),
        );
        assert!(matches!(
            state.diff_preview.as_ref().and_then(|p| p.diff.as_ref()),
            Some(Diff::Binary)
        ));

        state.open_diff_preview("notes.md");
        let rev2 = state.diff_preview.as_ref().unwrap().revision;
        assert_ne!(rev1, rev2);
        assert!(matches!(
            state.diff_preview.as_ref().map(|p| &p.resolution),
            Some(DiffPreviewResolution::Matched {
                status: Change::Untracked,
                ..
            })
        ));

        state.open_diff_preview("src/deleted.rs");
        assert!(matches!(
            state.diff_preview.as_ref().map(|p| &p.resolution),
            Some(DiffPreviewResolution::Matched {
                status: Change::Deleted,
                ..
            })
        ));
        assert_eq!(
            state.diff_preview_path_for(1, "/repo/wt-a"),
            Some("src/deleted.rs")
        );
        assert!(state.has_protected_other_state(2, "/repo/wt-a"));

        // Switching to session 2 (even in the same folder!) must NEVER show session 1's file.
        state.bind(2, "/repo/wt-a");
        assert!(state.diff_preview.is_none());
        assert_eq!(state.diff_preview_path_for(2, "/repo/wt-a"), None);
        assert_eq!(
            state.diff_preview_path_for(1, "/repo/wt-a"),
            Some("src/deleted.rs")
        );

        // Switching session 1 to a different worktree must NOT show wt-a's file.
        state.bind(1, "/repo/wt-b");
        assert!(state.diff_preview.is_none());
        assert_eq!(state.diff_preview_path_for(1, "/repo/wt-b"), None);

        // Returning to (1, "/repo/wt-a") restores target as Pending (must re-validate via status).
        state.bind(1, "/repo/wt-a");
        let restored = state.diff_preview.as_ref().expect("restored target");
        assert_eq!(restored.workspace_path, "src/deleted.rs");
        assert_eq!(restored.resolution, DiffPreviewResolution::Pending);
        assert!(restored.diff.is_none());
        assert_eq!(state.read_for_diff().unwrap().0, Request::Status);

        // Clearing removes both live and saved entries for that session+workspace.
        state.clear_diff_preview(1, "/repo/wt-a");
        assert!(state.diff_preview.is_none());
        assert_eq!(state.diff_preview_path_for(1, "/repo/wt-a"), None);
    }

    #[test]
    fn open_diff_preview_missing_in_cache_refreshes_and_surfaces_not_git_repo_or_no_changes() {
        let mut state = State::default();
        state.bind(3, "/repo");
        load(&mut state, 30, &["src/other.rs"]);

        // Missing file refreshes status once and emits NoWorkingChanges when confirmed absent.
        state.open_diff_preview("src/clean.rs");
        assert_eq!(state.read_for_diff().unwrap().0, Request::Status);
        state.pending = Some((31, Request::Status));
        let notice = state.apply(
            31,
            Request::Status,
            ReadResult::decode(
                Request::Status,
                Ok(json!({
                    "kind": "repo", "workspacePrefix": null, "branch": "main", "oid": "abc",
                    "detached": false, "operation": null, "conflicts": 0, "insertions": 1,
                    "deletions": 0, "commits": [], "omitted": 0,
                    "files": [{"path": "src/other.rs", "status": "modified", "insertions": 1, "deletions": 0}]
                })),
            ),
        );
        assert_eq!(notice, Some(TargetNotice::NoWorkingChanges));
        assert_eq!(
            state.diff_preview.as_ref().map(|p| &p.resolution),
            Some(&DiffPreviewResolution::NotInWorkingTree)
        );

        // Non-Git folder transitions cleanly to NotGitRepo and emits NotGitRepo once.
        state.open_diff_preview("README.md");
        state.pending = Some((32, Request::Status));
        assert_eq!(
            state.apply(
                32,
                Request::Status,
                ReadResult::Status(Snapshot::Empty, None)
            ),
            Some(TargetNotice::NotGitRepo)
        );
        assert_eq!(
            state.diff_preview.as_ref().map(|p| &p.resolution),
            Some(&DiffPreviewResolution::NotGitRepo)
        );
    }

    #[test]
    fn prepare_for_pane_drops_conflicting_non_status_reads_between_git_and_diff() {
        let mut state = State::default();
        state.bind(1, "/repo");
        load(&mut state, 40, &["src/a.rs"]);
        state.open_diff_preview("src/a.rs");

        state.pending = Some((41, Request::Branches));
        state.prepare_for_pane(true);
        assert!(state.pending.is_none());
        assert_eq!(state.read_for_diff().unwrap().0, Request::PreviewDiff);

        state.pending = Some((42, Request::PreviewDiff));
        state.prepare_for_pane(false);
        assert!(state.pending.is_none());

        // Shared Request::Status is preserved across pane switches.
        state.status = None;
        state.pending = Some((43, Request::Status));
        state.prepare_for_pane(true);
        assert_eq!(state.pending, Some((43, Request::Status)));
        state.prepare_for_pane(false);
        assert_eq!(state.pending, Some((43, Request::Status)));
    }

    #[test]
    fn remote_diff_uses_only_authorized_git_status_and_diff_and_respects_posix_vs_windows_case() {
        // Remote POSIX host workspace: only `status` and `diff` actions are ever requested,
        // and case-sensitive paths (`src/App.rs` vs `src/app.rs`) never cross-match even on Windows.
        let mut state = State::default();
        state.bind(1, "/srv/remote-repo");
        state.open_diff_preview("src/app.rs");
        let (req, status_payload) = state.read_for_diff().expect("remote status request");
        assert_eq!(req, Request::Status);
        assert_eq!(
            status_payload,
            json!({"action": "status", "project": "/srv/remote-repo"})
        );
        state.pending = Some((50, Request::Status));
        let notice = state.apply(
            50,
            Request::Status,
            ReadResult::decode(
                Request::Status,
                Ok(json!({
                    "kind": "repo", "workspacePrefix": null, "branch": "main", "oid": "def",
                    "detached": false, "operation": null, "conflicts": 0, "insertions": 2,
                    "deletions": 0, "commits": [], "omitted": 0,
                    "files": [
                        {"path": "src/App.rs", "status": "modified", "insertions": 2, "deletions": 0}
                    ]
                })),
            ),
        );
        assert_eq!(notice, Some(TargetNotice::NoWorkingChanges));
        assert_eq!(
            state.diff_preview.as_ref().map(|p| &p.resolution),
            Some(&DiffPreviewResolution::NotInWorkingTree)
        );
        assert!(state.read_for_diff().is_none());

        // Exact POSIX match sends only the authorized `diff` action with `oid: null`.
        state.open_diff_preview("src/App.rs");
        let (req, diff_payload) = state.read_for_diff().expect("remote diff request");
        assert_eq!(req, Request::PreviewDiff);
        assert_eq!(
            diff_payload,
            json!({
                "action": "diff",
                "project": "/srv/remote-repo",
                "version": 50,
                "path": "src/App.rs",
                "oid": null
            })
        );

        // Remote error (`operation_restricted`) fails cleanly without retry loop or poisoning Git pane.
        state.pending = Some((51, Request::PreviewDiff));
        assert_eq!(
            state.apply(
                51,
                Request::PreviewDiff,
                ReadResult::decode(Request::PreviewDiff, Err("operation_restricted".into())),
            ),
            None
        );
        assert!(state.diff_preview.as_ref().unwrap().diff_failed);
        assert!(state.failure.is_none());
        assert!(state.read_for_diff().is_none());

        // Windows workspace path matches exact-first and falls back case-insensitively.
        let mut win = State::default();
        win.bind(2, r"C:\Work\Repo");
        win.pending = Some((60, Request::Status));
        win.apply(
            60,
            Request::Status,
            ReadResult::decode(
                Request::Status,
                Ok(json!({
                    "kind": "repo", "workspacePrefix": null, "branch": "main", "oid": "123",
                    "detached": false, "operation": null, "conflicts": 0, "insertions": 1,
                    "deletions": 0, "commits": [], "omitted": 0,
                    "files": [
                        {"path": "src/App.rs", "status": "modified", "insertions": 1, "deletions": 0}
                    ]
                })),
            ),
        );
        win.open_diff_preview("src/app.rs");
        assert_eq!(
            win.diff_preview
                .as_ref()
                .and_then(DiffPreview::matched_repo_path),
            Some("src/App.rs")
        );
    }

    #[test]
    fn add_repository_and_active_repo_view_work_across_root_and_subrepo() {
        let mut state = State::default();
        state.bind(1, "/project");
        load(&mut state, 10, &["src/main.rs"]);
        assert_eq!(state.active_repo_view().unwrap().branch, Some("local"));
        assert!(!state.active_repo_view().unwrap().is_subrepo);

        // Queue add_repository and decode added vs alreadyPresent responses.
        state.add_repository("/project/packages/ui");
        let (req, payload) = state.read().expect("addRepository request");
        assert_eq!(req, Request::AddRepository);
        assert_eq!(
            payload,
            json!({
                "action": "addRepository",
                "project": "/project",
                "version": 10,
                "repositoryPath": "/project/packages/ui"
            })
        );
        state.pending = Some((11, Request::AddRepository));
        let notice = state.apply(
            11,
            Request::AddRepository,
            ReadResult::decode(
                Request::AddRepository,
                Ok(json!({
                    "alreadyPresent": false,
                    "repositories": {
                        "rootIsRepo": true,
                        "showSwitcher": true,
                        "repositories": [
                            {"handle": null, "name": "project", "location": null, "source": "root", "isRoot": true, "branch": "local", "ahead": 0, "behind": 0, "changed": 1},
                            {"handle": "0123456789abcdef0123456789abcdef", "name": "ui", "location": "packages/ui", "source": "added", "isRoot": false, "branch": "feat/ui", "ahead": 0, "behind": 0, "changed": 0}
                        ],
                        "omitted": 0
                    }
                })),
            ),
        );
        assert_eq!(notice, Some(TargetNotice::RepositoryAdded));
        assert_eq!(state.repositories.as_ref().unwrap().repositories.len(), 2);

        // New branch dialog & incoming toggle.
        state.open_new_branch_dialog();
        assert_eq!(state.dialog, Some(GitDialog::NewBranch));
        state.dismiss_dialog();
        assert!(state.dialog.is_none());

        state.toggle_incoming_panel();
        assert!(state.draft.incoming_open);
        let (req, payload) = state.read().expect("incoming request");
        assert_eq!(req, Request::Incoming);
        assert_eq!(payload["from"], "upstream");

        // Reference search & avatar request state machines + Diff pane discard helper.
        state.toggle_references_panel();
        assert!(state.references.open);
        assert!(state.references.loading);
        let (seq, ref_payload) = state.queued_ref_search.take().expect("queued ref search");
        assert_eq!(seq, 1);
        assert_eq!(
            ref_payload,
            json!({"action":"searchReferences","project":"/project","query":""})
        );
        state.request_avatar("octocat");
        let (login, avatar_payload) = state.queued_avatar.take().expect("queued avatar");
        assert_eq!(login, "octocat");
        assert_eq!(
            avatar_payload,
            json!({"action":"avatarUrl","project":"/project","login":"octocat"})
        );
        state.review_discard_path("src/main.rs", Change::Modified);
        assert_eq!(
            state.dialog,
            Some(GitDialog::Discard {
                entries: vec![ChangeKey {
                    path: "src/main.rs".into(),
                    status: Change::Modified,
                }]
            })
        );

        // Upstream hand-off prompt helpers and continue command mapping.
        assert_eq!(
            continue_command_for("rebase"),
            Some("git rebase --continue")
        );
        assert_eq!(continue_command_for("merge"), Some("git merge --continue"));
        assert_eq!(
            continue_command_for("cherry-pick"),
            Some("git cherry-pick --continue")
        );
        assert_eq!(
            continue_command_for("revert"),
            Some("git revert --continue")
        );
        assert_eq!(continue_command_for("other"), None);

        // Switching remote in PublishBranch dialog queues fresh pushTags and applies them.
        state.dialog = Some(GitDialog::PublishBranch {
            remote: "origin".into(),
            branch: "feat/x".into(),
            remotes: vec![
                RemoteChoice {
                    name: "origin".into(),
                    label: "github.com/octo/kettu".into(),
                },
                RemoteChoice {
                    name: "upstream".into(),
                    label: "github.com/up/kettu".into(),
                },
            ],
            tags: Vec::new(),
        });
        state.set_publish_branch_remote("upstream".into());
        let (req, payload) = state.read().expect("dialog pushTags request");
        assert_eq!(req, Request::PushTags);
        assert_eq!(payload["remote"], "upstream");
        assert_eq!(payload["branch"], "feat/x");
        state.pending = Some((12, Request::PushTags));
        state.apply(
            12,
            Request::PushTags,
            ReadResult::decode(
                Request::PushTags,
                Ok(json!({"tags": [{"name": "v2.0.0", "oid": "b".repeat(40), "annotated": true}]})),
            ),
        );
        assert!(matches!(
            &state.dialog,
            Some(GitDialog::PublishBranch { remote, tags, .. })
                if remote == "upstream" && tags.len() == 1 && tags[0].name == "v2.0.0"
        ));

        // Conflict & diverged rebase hand-off prompt formatting.
        let conflict_files = vec![File {
            path: "src/app.rs".into(),
            old_path: None,
            status: Change::Conflicted,
            insertions: None,
            deletions: None,
        }];
        let diverged_upstream = Upstream {
            name: "origin/feat/x".into(),
            ahead: 2,
            behind: 3,
        };
        let view = ActiveRepoView {
            branch: Some("feat/x"),
            oid: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            detached: false,
            upstream: Some(&diverged_upstream),
            remote: None,
            push: None,
            operation: Some("rebase"),
            conflicts: 1,
            insertions: 0,
            deletions: 0,
            files: &conflict_files,
            omitted: 0,
            commits: &[],
            location: None,
            is_subrepo: false,
            tracked: 0,
            untracked: 0,
        };
        let conflict_en = conflicts_handoff_text(&view, false).expect("en conflict handoff");
        assert!(conflict_en.contains("rebase") && conflict_en.contains("src/app.rs"));
        let conflict_zh = conflicts_handoff_text(&view, true).expect("zh conflict handoff");
        assert!(conflict_zh.contains("变基") && conflict_zh.contains("src/app.rs"));
        let rebase_en = rebase_handoff_text(&view, false).expect("en rebase handoff");
        assert!(rebase_en.contains("feat/x") && rebase_en.contains("origin/feat/x"));
        let rebase_zh = rebase_handoff_text(&view, true).expect("zh rebase handoff");
        assert!(rebase_zh.contains("feat/x") && rebase_zh.contains("origin/feat/x"));
    }

    #[test]
    fn failure_log_dialog_paginates_and_clears_on_dismiss_or_success() {
        let mut state = State::default();
        state.bind(1, "/work");
        load(&mut state, 10, &["a.rs"]);
        state.last_failure = Some(LastGitFailure {
            operation: Request::Push,
            subrepo_handle: None,
        });
        state.open_failure_log_dialog();
        assert_eq!(state.dialog, Some(GitDialog::FailureLog));
        let (req, payload) = state.read().expect("failureLog page 1");
        assert_eq!(req, Request::FailureLog);
        assert_eq!(payload["action"], "failureLog");
        assert_eq!(payload["offset"], 0);
        assert_eq!(payload["limit"], FAILURE_LOG_PAGE_SIZE);
        state.pending = Some((11, Request::FailureLog));
        state.pending_read_request = None;
        state.apply(
            11,
            Request::FailureLog,
            ReadResult::decode(
                Request::FailureLog,
                Ok(json!({
                    "hasLog": true,
                    "operation": "push",
                    "lines": ["line 1", "line 2"],
                    "offset": 0,
                    "nextOffset": 2,
                    "totalLines": 150,
                    "hasMore": true,
                    "truncated": true
                })),
            ),
        );
        assert_eq!(state.failure_log.operation, "push");
        assert_eq!(state.failure_log.lines.len(), 2);
        assert!(state.failure_log.has_more);
        assert!(state.failure_log.truncated);

        state.load_failure_log_page(120);
        let (req2, payload2) = state.read().expect("failureLog page 2");
        assert_eq!(req2, Request::FailureLog);
        assert_eq!(payload2["offset"], 120);
        state.dismiss_last_failure();
        assert!(state.last_failure.is_none());
    }

    #[test]
    fn diff_encoding_selection_requests_set_encoding_and_reloads_diff() {
        let mut state = State::default();
        state.bind(2, "/work");
        load(&mut state, 20, &["notes.txt"]);
        state.toggle_diff(0);
        state.pending = Some((21, Request::Diff));
        state.apply(
            21,
            Request::Diff,
            ReadResult::decode(
                Request::Diff,
                Ok(json!({
                    "kind": "text",
                    "rows": [[1, 1, "hello"]],
                    "truncated": false,
                    "masked": false,
                    "encoding": {"before": "gb18030", "after": "gb18030", "chosen": null}
                })),
            ),
        );
        assert_eq!(
            state
                .active_diff_encoding()
                .and_then(DiffEncoding::active_label)
                .as_deref(),
            Some("GB18030 (GBK)")
        );
        state.set_diff_encoding(Some("utf-8"), false);
        let (req, payload) = state.read().expect("setEncoding request");
        assert_eq!(req, Request::SetEncoding);
        assert_eq!(payload["action"], "setEncoding");
        assert_eq!(payload["path"], "notes.txt");
        assert_eq!(payload["encoding"], "utf-8");
        state.pending = Some((22, Request::SetEncoding));
        state.pending_read_request = None;
        state.apply(
            22,
            Request::SetEncoding,
            ReadResult::decode(Request::SetEncoding, Ok(json!({"kind": "done"}))),
        );
        assert!(state.diff.is_none());
        assert!(state.diff_encoding.is_none());
        let (reload_req, reload_payload) = state.read().expect("diff reload after setEncoding");
        assert_eq!(reload_req, Request::Diff);
        assert_eq!(reload_payload["path"], "notes.txt");
    }

    #[test]
    fn default_branch_pr_guide_chains_create_branch_commit_push_and_draft() {
        let mut state = State::default();
        state.bind(3, "/work");
        let load_repo = |st: &mut State,
                         ver: u32,
                         branch: &str,
                         files: Vec<Value>,
                         set_up: bool| {
            let data = json!({
                "kind": "repo",
                "branch": branch,
                "defaultBranch": "main",
                "oid": "a".repeat(40),
                "detached": false,
                "upstream": null,
                "remote": {"name": "origin", "provider": "github", "github": {"owner": "octo", "repo": "kettu"}},
                "push": {"kind": "remote", "remote": "origin", "branch": branch, "setUpstream": set_up, "allowed": true},
                "operation": null,
                "conflicts": 0,
                "insertions": files.len(),
                "deletions": 0,
                "commits": [],
                "files": files,
                "omitted": 0
            });
            st.pending = Some((ver, Request::Status));
            st.apply(
                ver,
                Request::Status,
                ReadResult::decode(Request::Status, Ok(data)),
            );
        };
        load_repo(
            &mut state,
            30,
            "main",
            vec![json!({"path": "a.rs", "status": "modified", "insertions": 1, "deletions": 0})],
            false,
        );
        state.page = Page::PullRequest;
        state.start_default_branch_pr_guide("feat/pr-guide", "feat: add guide");
        assert!(state.draft.pr.guide.active);
        assert_eq!(
            state.draft.pr.guide.phase,
            Some(DefaultBranchPrStep::CreateBranch)
        );
        let q1 = state.take_queued_write().expect("step 1 create branch");
        assert_eq!(q1.request, Request::CreateBranch);
        assert_eq!(q1.data["branch"], "feat/pr-guide");
        assert_eq!(q1.data["create"], true);
        state.begin_write_for(31, q1.request, q1.subrepo_handle, q1.dirty_retry_op);
        let w1 = state.take_write(3, 31).unwrap();
        state.finish_write(&w1, WriteOutcome::Done);
        assert_eq!(state.page, Page::PullRequest);
        assert!(
            state
                .draft
                .pr
                .guide
                .done
                .contains(&DefaultBranchPrStep::CreateBranch)
        );

        load_repo(
            &mut state,
            32,
            "feat/pr-guide",
            vec![json!({"path": "a.rs", "status": "modified", "insertions": 1, "deletions": 0})],
            true,
        );
        let q2 = state.take_queued_write().expect("step 2 commit");
        assert_eq!(q2.request, Request::Commit);
        assert_eq!(q2.data["message"], "feat: add guide");
        assert_eq!(q2.data["paths"], json!(["a.rs"]));
        state.begin_write_for(33, q2.request, q2.subrepo_handle, q2.dirty_retry_op);
        let w2 = state.take_write(3, 33).unwrap();
        state.finish_write(&w2, WriteOutcome::Done);

        load_repo(&mut state, 34, "feat/pr-guide", vec![], true);
        let q3 = state.take_queued_write().expect("step 3 publishBranch");
        assert_eq!(q3.request, Request::PublishBranch);
        assert_eq!(q3.data["remote"], "origin");
        state.begin_write_for(35, q3.request, q3.subrepo_handle, q3.dirty_retry_op);
        let w3 = state.take_write(3, 35).unwrap();
        state.finish_write(&w3, WriteOutcome::Done);

        load_repo(&mut state, 36, "feat/pr-guide", vec![], false);
        assert!(!state.draft.pr.guide.active);
        assert_eq!(state.draft.pr.base.as_deref(), Some("main"));
        let (draft_req, draft_payload) = state.read().expect("auto PR draft request");
        assert_eq!(draft_req, Request::PrDraft);
        assert_eq!(draft_payload["base"], "main");
    }

    #[test]
    fn branch_switcher_fetches_and_switches_without_navigating_to_branches_page() {
        let mut state = State::default();
        state.bind(1, "/work");
        state.pending = Some((9, Request::Status));
        let _ = state.apply(
            9,
            Request::Status,
            ReadResult::Status(
                serde_json::from_value(json!({
                    "kind": "repo",
                    "version": 9,
                    "branch": "main",
                    "oid": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "detached": false,
                    "files": [],
                    "commits": [],
                    "conflicts": 0,
                    "omitted": 0,
                    "insertions": 0,
                    "deletions": 0
                }))
                .unwrap(),
                None,
            ),
        );
        assert_eq!(state.page, Page::Changes);
        assert!(state.read().is_none());

        state.open_branch_switcher();
        assert!(state.branch_switcher.open);
        assert_eq!(state.page, Page::Changes);
        let (req, payload) = state
            .read()
            .expect("open switcher requests branches from Page::Changes");
        assert_eq!(req, Request::Branches);
        assert_eq!(payload["action"], "branches");

        state.pending = Some((10, req));
        let _ = state.apply(
            10,
            Request::Branches,
            ReadResult::Branches(Branches {
                omitted: 0,
                remotes: Vec::new(),
                branches: vec![
                    Branch {
                        name: "main".into(),
                        current: true,
                        remote: false,
                        selectable: false,
                        committed_at: Some(1_000),
                        in_worktree: false,
                        worktree_action: None,
                    },
                    Branch {
                        name: "feat/inline".into(),
                        current: false,
                        remote: false,
                        selectable: true,
                        committed_at: Some(2_000),
                        in_worktree: false,
                        worktree_action: None,
                    },
                    Branch {
                        name: "wt/busy".into(),
                        current: false,
                        remote: false,
                        selectable: false,
                        committed_at: Some(3_000),
                        in_worktree: true,
                        worktree_action: None,
                    },
                    Branch {
                        name: "origin/feat/inline".into(),
                        current: false,
                        remote: true,
                        selectable: false,
                        committed_at: Some(2_000),
                        in_worktree: false,
                        worktree_action: None,
                    },
                ],
            }),
        );

        assert!(!state.switch_branch_by_name("main"));
        assert!(!state.switch_branch_by_name("wt/busy"));
        assert!(!state.switch_branch_by_name("origin/feat/inline"));
        assert!(!state.switch_branch_by_name("missing"));
        assert!(state.take_queued_write().is_none());

        assert!(state.switch_branch_by_name("feat/inline"));
        assert_eq!(state.page, Page::Changes);
        let queued = state.take_queued_write().expect("queued switch write");
        assert_eq!(queued.request, Request::Switch);
        assert_eq!(
            queued.data,
            json!({
                "action": "switch",
                "project": "/work",
                "version": 9,
                "branch": "feat/inline",
                "create": false
            })
        );

        state.failure = Some(Request::Branches);
        state.retry_branch_switcher_load();
        assert_eq!(state.failure, None);
        assert!(state.branches.is_none());
        let (retry_req, _) = state.read().expect("retry requests branches again");
        assert_eq!(retry_req, Request::Branches);

        state.close_branch_switcher();
        assert!(!state.branch_switcher.open);
        assert!(state.read().is_none());
    }

    #[test]
    fn commit_ask_routes_subrepo_preselects_turn_files_and_focuses_commit_box() {
        let mut state = State::default();
        state.bind(1, "/multi");
        state.pending = Some((1, Request::Status));
        state.apply(
            1,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(json!({"kind":"empty"}))),
        );
        state.enable_repositories();
        state.pending = Some((2, Request::Repositories));
        state.apply(
            2,
            Request::Repositories,
            ReadResult::decode(
                Request::Repositories,
                Ok(json!({
                    "rootIsRepo": false,
                    "showSwitcher": true,
                    "repositories": [
                        {
                            "handle": "aaaaaaaaaaaaaaaa",
                            "name": "web",
                            "location": "packages/web",
                            "source": "discovered",
                            "isRoot": false,
                            "branch": "feat/ui"
                        },
                        {
                            "handle": "bbbbbbbbbbbbbbbb",
                            "name": "nested",
                            "location": "packages/web/nested",
                            "source": "discovered",
                            "isRoot": false,
                            "branch": "main"
                        }
                    ]
                })),
            ),
        );

        // Longest-prefix subrepo match resolves nested sub-repository accurately.
        assert_eq!(
            state.resolve_subrepo_for_workspace_path("packages/web/src/app.ts"),
            Some(("aaaaaaaaaaaaaaaa".to_owned(), "src/app.ts".to_owned()))
        );
        assert_eq!(
            state.resolve_subrepo_for_workspace_path("packages/web/nested/lib.rs"),
            Some(("bbbbbbbbbbbbbbbb".to_owned(), "lib.rs".to_owned()))
        );
        assert_eq!(
            state.resolve_subrepo_for_workspace_path("packages/web-extra/file.ts"),
            None
        );

        // Clicking Commit on a turn's Changed Files card selects the matching subrepo,
        // focuses the commit input, and applies the file subset once subrepoStatus arrives.
        state.request_commit_for_files(&["packages/web/src/app.ts".to_owned()], false);
        assert!(state.draft.focus_commit_input);
        assert_eq!(
            state.active_subrepo.as_ref().map(|s| s.handle.as_str()),
            Some("aaaaaaaaaaaaaaaa")
        );
        let (req, _) = state.read().expect("subrepo status requested");
        assert_eq!(req, Request::SubrepoStatus);
        state.pending = Some((3, Request::SubrepoStatus));
        state.apply(
            3,
            Request::SubrepoStatus,
            ReadResult::decode(
                Request::SubrepoStatus,
                Ok(json!({
                    "kind": "repo",
                    "handle": "aaaaaaaaaaaaaaaa",
                    "location": "packages/web",
                    "branch": "feat/ui",
                    "oid": "1111111111111111111111111111111111111111",
                    "detached": false,
                    "conflicts": 0,
                    "insertions": 3,
                    "deletions": 1,
                    "files": [
                        {"path": "src/app.ts", "status": "modified", "insertions": 2, "deletions": 1},
                        {"path": "src/other.ts", "status": "modified", "insertions": 1, "deletions": 0}
                    ],
                    "omitted": 0,
                    "commits": []
                })),
            ),
        );
        assert_eq!(
            state.active_selected(),
            &BTreeSet::from([ChangeKey {
                path: "src/app.ts".into(),
                status: Change::Modified
            }])
        );

        // Focusing an individual file inside the subrepo opens and expands that diff row.
        state.focus_subrepo_file("aaaaaaaaaaaaaaaa", "src/other.ts");
        assert_eq!(state.active_expanded(), Some(1));
    }

    #[test]
    fn commit_author_display_and_avatar_queue_cover_status_graph_and_incoming() {
        let mut state = State::default();
        state.bind(1, "/work");
        let oid_a = "1111111111111111111111111111111111111111";
        let oid_b = "2222222222222222222222222222222222222222";
        let key_a = "0123456789abcdef";
        let key_b = "fedcba9876543210";

        state.pending = Some((1, Request::Status));
        state.apply(
            1,
            Request::Status,
            ReadResult::decode(
                Request::Status,
                Ok(json!({
                    "kind": "repo",
                    "branch": "feat/avatar",
                    "oid": oid_a,
                    "detached": false,
                    "conflicts": 0,
                    "insertions": 0,
                    "deletions": 0,
                    "files": [],
                    "omitted": 0,
                    "commits": [
                        {
                            "subject": "Direct author metadata",
                            "oid": oid_a,
                            "pushed": false,
                            "author": "Alice Chen",
                            "authorInitials": "AC",
                            "authorPalette": 3,
                            "avatarKey": key_a
                        },
                        {
                            "subject": "Fallback to graph metadata",
                            "oid": oid_b,
                            "pushed": true
                        }
                    ]
                })),
            ),
        );
        // Status commit avatar key is queued immediately.
        assert_eq!(
            state.queued_commit_avatar.as_ref().map(|(k, _)| k.as_str()),
            Some(key_a)
        );
        let first = state.repo().unwrap().commits.first().unwrap();
        let display_a = state
            .commit_author_display(first)
            .expect("inline commit author");
        assert_eq!(display_a.name, "Alice Chen");
        assert_eq!(display_a.initials, "AC");
        assert_eq!(display_a.palette, 3);

        // Second commit lacks inline author; graph fallback resolves its author and avatar key.
        let second = state.repo().unwrap().commits.get(1).unwrap();
        assert!(state.commit_author_display(second).is_none());
        state.queued_commit_avatar = None;
        state.pending = Some((2, Request::Graph));
        state.apply(
            2,
            Request::Graph,
            ReadResult::decode(
                Request::Graph,
                Ok(json!({
                    "commits": [{
                        "oid": oid_b,
                        "shortOid": "2222222",
                        "parents": [],
                        "subject": "Fallback to graph metadata",
                        "author": "Bob Lin",
                        "authorInitials": "BL",
                        "authorPalette": 5,
                        "avatarKey": key_b,
                        "authoredAt": 1700000000000u64,
                        "refs": []
                    }],
                    "hasMore": false,
                    "nextSkip": 1,
                    "omitted": 0
                })),
            ),
        );
        let second = state.repo().unwrap().commits.get(1).unwrap();
        let display_b = state
            .commit_author_display(second)
            .expect("graph fallback author");
        assert_eq!(display_b.name, "Bob Lin");
        assert_eq!(display_b.initials, "BL");
        assert_eq!(display_b.palette, 5);
        assert_eq!(
            state.queued_commit_avatar.as_ref().map(|(k, _)| k.as_str()),
            Some(key_b)
        );
    }

    #[test]
    fn temp_fake_git_repo_commit_and_subrepo_paths_roundtrip_without_touching_workspace() {
        use std::process::Command;

        let unique = format!(
            "kettu-git-live-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let root = std::env::temp_dir().join(unique);
        let sub = root.join("packages").join("nested");
        std::fs::create_dir_all(&sub).expect("create isolated temp workspace");

        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());

        let git = |dir: &std::path::Path, args: &[&str]| {
            Command::new("git")
                .current_dir(dir)
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" },
                )
                .env(
                    "GIT_CONFIG_SYSTEM",
                    if cfg!(windows) { "NUL" } else { "/dev/null" },
                )
                .args(args)
                .output()
        };
        let Ok(init_out) = git(&sub, &["init", "-b", "feat/fake"]) else {
            return;
        };
        if !init_out.status.success() {
            return;
        }
        let file_path = sub.join("hello.txt");
        std::fs::write(&file_path, "v1\n").expect("write temp file");
        let _ = git(&sub, &["add", "hello.txt"]);
        let _ = git(
            &sub,
            &[
                "-c",
                "user.name=Temp Tester",
                "-c",
                "user.email=tester@example.com",
                "commit",
                "-m",
                "Initial fake commit",
            ],
        );
        let oid_out = git(&sub, &["rev-parse", "HEAD"]).expect("rev-parse temp repo");
        let oid = String::from_utf8_lossy(&oid_out.stdout).trim().to_owned();
        let author_out = git(&sub, &["log", "-1", "--format=%an"]).expect("log author");
        let author = String::from_utf8_lossy(&author_out.stdout)
            .trim()
            .to_owned();
        assert_eq!(oid.len(), 40);
        assert_eq!(author, "Temp Tester");

        // Feed the isolated temporary repo layout into State and verify subrepo commit routing.
        let workspace = root.to_string_lossy().to_string();
        let mut state = State::default();
        state.bind(0, &workspace);
        state.pending = Some((1, Request::Status));
        state.apply(
            1,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(json!({"kind": "empty"}))),
        );
        state.pending = Some((2, Request::Repositories));
        state.apply(
            2,
            Request::Repositories,
            ReadResult::decode(
                Request::Repositories,
                Ok(json!({
                    "rootIsRepo": false,
                    "showSwitcher": true,
                    "repositories": [{
                        "handle": "1234567890abcdef",
                        "name": "nested",
                        "location": "packages/nested",
                        "source": "discovered",
                        "isRoot": false,
                        "branch": "feat/fake"
                    }]
                })),
            ),
        );
        state.request_commit_for_files(&["packages/nested/hello.txt".to_owned()], false);
        state.pending = Some((3, Request::SubrepoStatus));
        state.apply(
            3,
            Request::SubrepoStatus,
            ReadResult::decode(
                Request::SubrepoStatus,
                Ok(json!({
                    "kind": "repo",
                    "handle": "1234567890abcdef",
                    "location": "packages/nested",
                    "branch": "feat/fake",
                    "oid": &oid,
                    "detached": false,
                    "conflicts": 0,
                    "insertions": 1,
                    "deletions": 0,
                    "files": [{"path": "hello.txt", "status": "modified", "insertions": 1, "deletions": 0}],
                    "omitted": 0,
                    "commits": [{
                        "subject": "Initial fake commit",
                        "oid": &oid,
                        "pushed": false,
                        "author": &author
                    }]
                })),
            ),
        );
        state.submit_commit("Update hello in fake subrepo");
        let queued = state.take_queued_write().expect("subrepo commit write");
        assert_eq!(queued.request, Request::Commit);
        assert_eq!(queued.data["handle"], "1234567890abcdef");
        assert_eq!(queued.data["paths"], json!(["hello.txt"]));
        let sub_commit = &state.active_repo_view().unwrap().commits[0];
        assert_eq!(
            state.commit_author_display(sub_commit).unwrap().name,
            "Temp Tester"
        );
    }

    #[test]
    fn subrepo_file_in_workspace_and_subrepo_diff_preview_flow() {
        assert_eq!(
            subrepo_file_in_workspace(Some("packages/web"), "src/app.tsx"),
            Some("packages/web/src/app.tsx".to_owned())
        );
        assert_eq!(
            subrepo_file_in_workspace(Some("packages\\web\\"), "src\\index.ts"),
            Some("packages/web/src/index.ts".to_owned())
        );
        assert_eq!(subrepo_file_in_workspace(None, "src/app.tsx"), None);
        assert_eq!(subrepo_file_in_workspace(Some("../outside"), "a.ts"), None);
        assert_eq!(subrepo_file_in_workspace(Some("/abs/path"), "a.ts"), None);
        assert_eq!(subrepo_file_in_workspace(Some("C:/repo"), "a.ts"), None);
        assert_eq!(
            subrepo_file_in_workspace(Some("packages/web"), "../escape.ts"),
            None
        );

        let mut state = State::default();
        state.bind(1, "/multi");
        state.pending = Some((5, Request::Status));
        state.apply(
            5,
            Request::Status,
            ReadResult::decode(Request::Status, Ok(json!({"kind":"empty"}))),
        );
        state.pending = Some((6, Request::Repositories));
        state.apply(
            6,
            Request::Repositories,
            ReadResult::decode(
                Request::Repositories,
                Ok(json!({
                    "rootIsRepo": false,
                    "showSwitcher": true,
                    "repositories": [{
                        "handle": "aaaaaaaaaaaaaaaa",
                        "name": "web",
                        "location": "packages/web",
                        "source": "discovered",
                        "isRoot": false,
                        "branch": "feat/diff"
                    }]
                })),
            ),
        );

        // Opening full diff for a subrepo file before subrepoStatus loads requests SubrepoStatus,
        // then resolves to Matched and issues PreviewDiff with `handle`.
        state.open_subrepo_diff_preview("aaaaaaaaaaaaaaaa", "src/app.tsx");
        let (req, payload) = state.read_for_diff().expect("requests subrepo status");
        assert_eq!(req, Request::SubrepoStatus);
        assert_eq!(payload["handle"], "aaaaaaaaaaaaaaaa");

        state.pending = Some((7, Request::SubrepoStatus));
        state.apply(
            7,
            Request::SubrepoStatus,
            ReadResult::decode(
                Request::SubrepoStatus,
                Ok(json!({
                    "kind": "repo",
                    "handle": "aaaaaaaaaaaaaaaa",
                    "location": "packages/web",
                    "branch": "feat/diff",
                    "oid": "1".repeat(40),
                    "detached": false,
                    "conflicts": 0,
                    "insertions": 4,
                    "deletions": 1,
                    "files": [
                        {"path": "src/app.tsx", "status": "modified", "insertions": 4, "deletions": 1}
                    ],
                    "omitted": 0,
                    "commits": []
                })),
            ),
        );
        let (diff_req, diff_payload) = state
            .read_for_diff()
            .expect("requests subrepo preview diff");
        assert_eq!(diff_req, Request::PreviewDiff);
        assert_eq!(
            diff_payload,
            json!({
                "action": "diff",
                "project": "/multi",
                "version": 5,
                "handle": "aaaaaaaaaaaaaaaa",
                "path": "src/app.tsx",
                "oid": null
            })
        );
        assert_eq!(
            state.diff_preview_matched_subrepo_target(),
            Some(("aaaaaaaaaaaaaaaa".to_owned(), "src/app.tsx".to_owned()))
        );

        // Encoding changes in Diff pane carry the subrepo handle.
        state.set_diff_encoding(Some("gb18030"), true);
        let (enc_req, enc_payload) = state.read_for_diff().expect("setEncoding request");
        assert_eq!(enc_req, Request::SetEncoding);
        assert_eq!(enc_payload["handle"], "aaaaaaaaaaaaaaaa");
        assert_eq!(enc_payload["encoding"], "gb18030");
    }

    #[test]
    fn remote_commit_url_and_commit_message_formatting_match_upstream() {
        let oid = "0123456789abcdef0123456789abcdef01234567";
        let gh_remote = RemoteInfo {
            name: "origin".into(),
            provider: Some("github".into()),
            web_url: Some("https://github.com/octo/kettu".into()),
            github: Some(GitHubRepoRef {
                owner: "octo".into(),
                repo: "kettu".into(),
            }),
        };
        assert_eq!(
            remote_commit_url(Some(&gh_remote), oid),
            Some((
                HostingProvider::Github,
                format!("https://github.com/octo/kettu/commit/{oid}")
            ))
        );

        let gl_remote = RemoteInfo {
            name: "origin".into(),
            provider: Some("gitlab".into()),
            web_url: Some("https://gitlab.example.com/group/sub/proj/".into()),
            github: None,
        };
        assert_eq!(
            remote_commit_url(Some(&gl_remote), oid),
            Some((
                HostingProvider::Gitlab,
                format!("https://gitlab.example.com/group/sub/proj/-/commit/{oid}")
            ))
        );
        assert_eq!(remote_commit_url(Some(&gh_remote), "short"), None);
        let unsafe_remote = RemoteInfo {
            name: "origin".into(),
            provider: Some("gitlab".into()),
            web_url: Some("javascript:alert(1)".into()),
            github: None,
        };
        assert_eq!(remote_commit_url(Some(&unsafe_remote), oid), None);

        assert_eq!(
            format_commit_message("feat: add menu", ""),
            "feat: add menu"
        );
        assert_eq!(
            format_commit_message("feat: add menu", "  details line\n\n"),
            "feat: add menu\n\ndetails line"
        );

        // Commit context menu clears on navigation and tracks pushed vs unpushed commits.
        let mut state = State::default();
        state.bind(1, "/repo");
        state.pending = Some((1, Request::Status));
        state.apply(
            1,
            Request::Status,
            ReadResult::decode(
                Request::Status,
                Ok(json!({
                    "kind": "repo",
                    "branch": "feat/menu",
                    "oid": oid,
                    "detached": false,
                    "conflicts": 0,
                    "insertions": 0,
                    "deletions": 0,
                    "files": [],
                    "omitted": 0,
                    "commits": [
                        {"subject": "local tip", "oid": oid, "pushed": false},
                        {"subject": "pushed base", "oid": "f".repeat(40), "pushed": true}
                    ]
                })),
            ),
        );
        assert!(!state.is_commit_pushed(oid));
        assert!(state.is_commit_pushed(&"f".repeat(40)));
        assert!(state.is_commit_pushed(&"9".repeat(40)));

        state.open_commit_menu(CommitContextMenu {
            oid: oid.to_owned(),
            subject: "local tip".to_owned(),
            pushed: false,
            position: gpui::point(px(10.), px(20.)),
        });
        assert!(state.commit_menu.is_some());
        state.navigate(Page::Commits);
        assert!(state.commit_menu.is_none());
    }
}
