//! The live Git pane owns a project snapshot. Every follow-up refers to that
//! snapshot's token; changing project or session retires the entire view.
pub(crate) mod graph;
pub(crate) mod pr;
pub(crate) mod repositories;

pub(crate) use graph::{GraphPage, GraphRefKind, GraphState};
pub(crate) use pr::{
    CheckOutcome, ChecksState, CreatePrConfirmation, HostingProvider, MAX_PR_BODY_CHARS,
    MAX_PR_TITLE_CHARS, PrBlockReason, PrDraft, PrMergeable, PrReview, PrState, PullRequestView,
    ToolState,
};
pub(crate) use repositories::{
    RepoEntry, RepoSource, RepositoriesList, SubRepo, SubRepoPage, SubRepoSnapshot, SubRepoState,
};

use crate::Workbench;
use gpui::{AppContext as _, Context, Entity, ListAlignment, ListState, Subscription, Window, px};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

const GRAPH_PAGE_LIMIT: usize = 80;
const MAX_STASH_MESSAGE_CHARS: usize = 500;

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Deserialize)]
pub(crate) struct Commit {
    pub subject: String,
    pub oid: String,
    pub pushed: bool,
}

#[derive(Deserialize)]
pub(crate) struct Upstream {
    pub name: String,
    pub ahead: usize,
    pub behind: usize,
}

#[derive(Deserialize)]
pub(crate) struct RemoteInfo {
    pub name: String,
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

    pub fn selectable(&self) -> impl Iterator<Item = &str> {
        self.files
            .iter()
            .filter(|f| f.status != Change::Conflicted)
            .map(|f| f.path.as_str())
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

#[derive(Deserialize)]
pub(crate) struct Branch {
    pub name: String,
    pub current: bool,
    pub remote: bool,
    pub selectable: bool,
}

#[derive(Deserialize)]
pub(crate) struct Branches {
    pub branches: Vec<Branch>,
    pub omitted: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Details {
    pub author: String,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    Status,
    Repositories,
    SubrepoStatus,
    SubrepoDetails,
    SubrepoDiff,
    Branches,
    Graph,
    Stashes,
    PullRequest,
    Details,
    Diff,
    PreviewDiff,
    Commit,
    Switch,
    StashPush,
    StashApply,
    Fetch,
    Pull,
    Push,
    CreatePr,
}

pub(crate) type Request = Operation;

impl Operation {
    fn is_write(self) -> bool {
        matches!(
            self,
            Self::Commit
                | Self::Switch
                | Self::StashPush
                | Self::StashApply
                | Self::Fetch
                | Self::Pull
                | Self::Push
                | Self::CreatePr
        )
    }

    fn is_subrepo(self) -> bool {
        matches!(
            self,
            Self::SubrepoStatus | Self::SubrepoDetails | Self::SubrepoDiff
        )
    }
}

pub(crate) enum Confirmation {
    Commit {
        message: String,
        paths: Vec<String>,
    },
    Switch(String),
    StashPush {
        message: Option<String>,
        include_untracked: bool,
    },
    StashApply {
        stash_ref: String,
        oid: String,
        message: String,
    },
    Fetch {
        remote: String,
    },
    Pull {
        upstream: String,
        behind: usize,
    },
    Push {
        remote: String,
        branch: String,
        ahead: usize,
        set_upstream: bool,
    },
    CreatePullRequest(Box<CreatePrConfirmation>),
}

#[derive(Default)]
pub(crate) struct Draft {
    pub input: Option<Entity<TextareaState>>,
    subscription: Option<Subscription>,
    pub stash_input: Option<Entity<InputState>>,
    stash_subscription: Option<Subscription>,
    pub stash_open: bool,
    pub stash_composing: bool,
    pub stash_include_untracked: bool,
    pub pr: PrDraft,
    pub selected: BTreeSet<String>,
    initialized: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InFlightWrite {
    token: u32,
    id: usize,
    workspace: String,
    request: Request,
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
    pub revision: u64,
    pub resolved_version: u32,
    pub resolution: DiffPreviewResolution,
    pub diff: Option<Diff>,
    pub diff_failed: bool,
    notify_if_missing: bool,
}

impl DiffPreview {
    fn new(workspace_path: String, revision: u64, notify_if_missing: bool) -> Self {
        Self {
            workspace_path,
            revision,
            resolved_version: 0,
            resolution: DiffPreviewResolution::Pending,
            diff: None,
            diff_failed: false,
            notify_if_missing,
        }
    }

    fn reset_for_refresh(&mut self) {
        self.resolved_version = 0;
        self.resolution = DiffPreviewResolution::Pending;
        self.diff = None;
        self.diff_failed = false;
    }

    pub(crate) fn display_path(&self) -> &str {
        match &self.resolution {
            DiffPreviewResolution::Matched { repo_path, .. } => repo_path.as_str(),
            _ => self.workspace_path.as_str(),
        }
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
            revision,
            resolved_version,
            resolution,
            diff: None,
            diff_failed: false,
            notify_if_missing: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    id: usize,
    workspace: String,
    pub version: u32,
    pending: Option<(u32, Request)>,
    active_write: Option<InFlightWrite>,
    pub failure: Option<Request>,
    pub status: Option<Snapshot>,
    want_repositories: bool,
    pub repositories: Option<RepositoriesList>,
    pub repositories_failed: bool,
    pub repo_menu_open: bool,
    pub active_subrepo: Option<SubRepoState>,
    pub page: Page,
    pub branches: Option<Branches>,
    pub graph: Option<GraphState>,
    pub stashes: Option<Stashes>,
    pub pr: Option<PullRequestView>,
    pub details: Option<Details>,
    pub expanded: Option<usize>,
    reopen: Option<String>,
    diff_target: Option<String>,
    pub diff: Option<Diff>,
    pub diff_preview: Option<DiffPreview>,
    diff_preview_seq: u64,
    saved_diff_previews: HashMap<(usize, String), String>,
    pub list: Option<ListState>,
    pub draft: Draft,
    saved: HashMap<(usize, String), Draft>,
    pub confirmation: Option<Confirmation>,
}

impl State {
    fn bind(&mut self, id: usize, workspace: &str) {
        if self.id == id && self.workspace == workspace {
            return;
        }
        let active_write = self.active_write.take();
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

    pub(crate) fn pending_status(&self) -> bool {
        matches!(self.pending, Some((_, Request::Status)))
    }

    pub(crate) fn has_protected_other_state(&self, id: usize, workspace: &str) -> bool {
        if self.writing() {
            return true;
        }
        if self.workspace.is_empty() || (self.id == id && self.workspace == workspace) {
            return false;
        }
        if self.confirmation.is_some()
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
        {
            return true;
        }
        if self.draft.initialized {
            if let Some(repo) = self.repo() {
                let default_selected: BTreeSet<&str> = repo.selectable().collect();
                if self.draft.selected.len() != default_selected.len()
                    || self
                        .draft
                        .selected
                        .iter()
                        .any(|path| !default_selected.contains(path.as_str()))
                {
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
        self.active_write = Some(InFlightWrite {
            token,
            id: self.id,
            workspace: self.workspace.clone(),
            request,
        });
        self.pending = None;
        self.failure = None;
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
        if let Some(draft) = self.draft_for_mut(write.id, &write.workspace) {
            match (write.request, outcome) {
                (Request::Commit, WriteOutcome::Done) => {
                    cleanup.clear_commit = draft.input.clone();
                    draft.selected.clear();
                    draft.initialized = false;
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
        if same_target {
            self.confirmation = None;
            if matches!(write.request, Request::Commit | Request::Switch) {
                self.page = Page::Changes;
            }
            if outcome != WriteOutcome::PrUncertain {
                self.refresh();
            }
        } else if same_workspace && outcome != WriteOutcome::PrUncertain {
            self.refresh();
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

    pub fn toggle_repo_menu(&mut self) {
        if self.writing() || self.confirmation.is_some() {
            return;
        }
        self.repo_menu_open = !self.repo_menu_open;
    }

    pub fn refresh_repositories(&mut self) {
        if self.writing() || self.confirmation.is_some() {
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

    pub fn select_subrepo(&mut self, handle: &str) {
        if self.writing() || self.confirmation.is_some() {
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
        self.failure = None;
        self.active_subrepo = Some(SubRepoState::new(handle, name, location));
    }

    pub fn return_to_root(&mut self) {
        if self.writing() || self.confirmation.is_some() {
            return;
        }
        self.repo_menu_open = false;
        self.active_subrepo = None;
        if self.pending.is_some_and(|(_, r)| r.is_subrepo()) {
            self.pending = None;
        }
        if self.failure.is_some_and(Request::is_subrepo) {
            self.failure = None;
        }
    }

    pub fn refresh_subrepo(&mut self) {
        if self.writing() || self.confirmation.is_some() {
            return;
        }
        let Some(sub) = &mut self.active_subrepo else {
            return;
        };
        sub.refresh();
        if self.pending.is_some_and(|(_, r)| r.is_subrepo()) {
            self.pending = None;
        }
        if self.failure.is_some_and(Request::is_subrepo) {
            self.failure = None;
        }
    }

    pub fn subrepo_navigate(&mut self, page: SubRepoPage) {
        if self.writing() || self.confirmation.is_some() {
            return;
        }
        let Some(sub) = &mut self.active_subrepo else {
            return;
        };
        sub.navigate(page);
        if self.pending.is_some_and(|(_, r)| r.is_subrepo()) {
            self.pending = None;
        }
        if self.failure.is_some_and(Request::is_subrepo) {
            self.failure = None;
        }
    }

    pub fn subrepo_toggle_diff(&mut self, index: usize) {
        if self.writing() || self.confirmation.is_some() {
            return;
        }
        let Some(sub) = &mut self.active_subrepo else {
            return;
        };
        if !sub.toggle_diff(index) {
            return;
        }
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
        self.status = None;
        self.version = 0;
        self.failure = None;
        self.repositories = None;
        self.repositories_failed = false;
        self.repo_menu_open = false;
        self.active_subrepo = None;
        self.branches = None;
        self.graph = None;
        self.stashes = None;
        self.pr = None;
        self.details = None;
        self.confirmation = None;
        self.expanded = None;
        self.diff = None;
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
        if self.writing() || self.status.is_none() || self.active_subrepo.is_some() {
            return;
        }
        if self.page != page {
            self.list = None;
        }
        self.page = page;
        self.confirmation = None;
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
        if self.writing() || self.active_subrepo.is_some() {
            return;
        }
        self.draft.stash_open = !self.draft.stash_open;
        if self.failure == Some(Request::Stashes) {
            self.failure = None;
        }
    }

    pub fn open_stash_composer(&mut self) {
        if self.writing() || self.active_subrepo.is_some() {
            return;
        }
        let Some(repo) = self.repo() else { return };
        if repo.blocked() || repo.oid.is_none() || !repo.has_stashable_changes(true) {
            return;
        }
        let (tracked, untracked) = repo.tracked_and_untracked();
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
        if self.writing() || self.active_subrepo.is_some() {
            return;
        }
        self.stashes = None;
        if self.failure == Some(Request::Stashes) {
            self.failure = None;
        }
        if self.pending.is_some_and(|(_, r)| r == Request::Stashes) {
            self.pending = None;
        }
    }

    pub fn refresh_pr(&mut self) {
        if self.writing() || self.active_subrepo.is_some() {
            return;
        }
        if self.draft.pr.verify_pending {
            self.draft.pr.verify_pending = false;
            self.refresh();
            return;
        }
        self.pr = None;
        self.confirmation = None;
        if self.failure == Some(Request::PullRequest) {
            self.failure = None;
        }
        if self.pending.is_some_and(|(_, r)| r == Request::PullRequest) {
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

    pub fn review_create_pr(&mut self, title: &str, body: &str) {
        if self.page != Page::PullRequest
            || self.writing()
            || self.active_subrepo.is_some()
            || self.draft.pr.verify_pending
        {
            return;
        }
        let Some(repo) = self.repo() else { return };
        if repo.blocked() {
            return;
        }
        let Some(PullRequestView::None(info)) = &self.pr else {
            return;
        };
        if !info.can_create || info.block_reason.is_some() {
            return;
        }
        let Some(expected) = info.target.clone() else {
            return;
        };
        let Some(confirm_token) = info.confirm_token.clone() else {
            return;
        };
        if repo.branch.as_deref() != Some(expected.head_branch.as_str())
            || repo.oid.as_deref() != Some(expected.head_oid.as_str())
            || !repo
                .upstream
                .as_ref()
                .is_some_and(|up| up.ahead == 0 && up.behind == 0)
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
        self.draft.pr.base_menu_open = false;
        self.confirmation = Some(Confirmation::CreatePullRequest(Box::new(
            CreatePrConfirmation {
                confirm_token,
                title: trimmed_title.to_owned(),
                body: body.to_owned(),
                base,
                draft: self.draft.pr.draft_pr,
                expected,
            },
        )));
    }

    pub fn request_more_graph(&mut self) {
        if self.writing() || self.pending.is_some() || self.page != Page::Graph {
            return;
        }
        if let Some(graph) = &mut self.graph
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
        self.confirmation = None;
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
            self.diff_preview.as_ref().map(DiffPreview::display_path)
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

    fn prepare_for_pane(&mut self, for_diff_pane: bool) {
        if self.writing() {
            return;
        }
        if for_diff_pane {
            if self
                .pending
                .is_some_and(|(_, r)| !matches!(r, Request::Status | Request::PreviewDiff))
            {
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
        if self.writing()
            || self.active_subrepo.is_some()
            || self.confirmation.is_some()
            || self.page != Page::Changes
        {
            return;
        }
        let Some(Snapshot::Repo(repo)) = &self.status else {
            return;
        };
        let selected = &mut self.draft.selected;
        if let Some(index) = index {
            if let Some(file) = repo.files.get(index)
                && file.status != Change::Conflicted
                && !selected.remove(&file.path)
            {
                selected.insert(file.path.clone());
            }
        } else if selected.len() == repo.selectable().count() {
            selected.clear();
        } else {
            *selected = repo.selectable().map(str::to_owned).collect();
        }
    }

    pub fn review_commit(&mut self, message: &str) {
        let message = message.trim();
        let Some(repo) = self.repo() else { return };
        if self.page != Page::Changes
            || self.writing()
            || self.active_subrepo.is_some()
            || repo.blocked()
            || message.is_empty()
            || message.contains('\0')
            || message.encode_utf16().count() > 65_536
        {
            return;
        }
        let paths: Vec<_> = repo
            .selectable()
            .filter(|p| self.draft.selected.contains(*p))
            .map(str::to_owned)
            .collect();
        if !(1..=1000).contains(&paths.len()) {
            return;
        }
        self.confirmation = Some(Confirmation::Commit {
            message: message.to_owned(),
            paths,
        });
    }

    pub fn review_switch(&mut self, index: usize) {
        if self.page != Page::Branches
            || self.writing()
            || self.active_subrepo.is_some()
            || self.repo().is_none_or(Repo::blocked)
        {
            return;
        }
        if let Some(branch) = self.branches.as_ref().and_then(|b| b.branches.get(index))
            && branch.selectable
            && !branch.current
            && !branch.remote
        {
            self.confirmation = Some(Confirmation::Switch(branch.name.clone()));
        }
    }

    pub fn review_stash_push(&mut self, message: &str, include_untracked: bool) {
        let Some(repo) = self.repo() else { return };
        if self.page != Page::Changes
            || self.writing()
            || self.active_subrepo.is_some()
            || !repo.has_stashable_changes(include_untracked)
            || message.contains('\0')
            || message.contains('\r')
            || message.contains('\n')
            || message.encode_utf16().count() > MAX_STASH_MESSAGE_CHARS
        {
            return;
        }
        let trimmed = message.trim();
        self.confirmation = Some(Confirmation::StashPush {
            message: (!trimmed.is_empty()).then(|| trimmed.to_owned()),
            include_untracked,
        });
    }

    pub fn review_stash_apply(&mut self, index: usize) {
        if self.page != Page::Changes
            || self.writing()
            || self.active_subrepo.is_some()
            || self.repo().is_none_or(Repo::blocked)
        {
            return;
        }
        if let Some(entry) = self.stashes.as_ref().and_then(|s| s.entries.get(index)) {
            self.confirmation = Some(Confirmation::StashApply {
                stash_ref: entry.stash_ref.clone(),
                oid: entry.oid.clone(),
                message: entry.message.clone(),
            });
        }
    }

    pub fn review_fetch(&mut self) {
        if self.writing() || self.active_subrepo.is_some() {
            return;
        }
        let Some(remote) = self.repo().and_then(Repo::fetch_remote) else {
            return;
        };
        self.confirmation = Some(Confirmation::Fetch { remote });
    }

    pub fn review_pull(&mut self) {
        if self.writing() || self.active_subrepo.is_some() {
            return;
        }
        let Some((upstream, behind)) = self.repo().and_then(Repo::can_pull) else {
            return;
        };
        self.confirmation = Some(Confirmation::Pull {
            upstream: upstream.to_owned(),
            behind,
        });
    }

    pub fn review_push(&mut self) {
        if self.writing() || self.active_subrepo.is_some() {
            return;
        }
        let Some(repo) = self.repo() else { return };
        let Some((remote, branch, set_upstream)) = repo.can_push() else {
            return;
        };
        let ahead = repo
            .upstream
            .as_ref()
            .map_or(repo.commits.len(), |up| up.ahead);
        self.confirmation = Some(Confirmation::Push {
            remote: remote.to_owned(),
            branch: branch.to_owned(),
            ahead,
            set_upstream,
        });
    }

    fn read(&self) -> Option<(Request, Value)> {
        if self.workspace.is_empty()
            || self.writing()
            || self.pending.is_some()
            || self.failure.is_some()
            || self.confirmation.is_some()
        {
            return None;
        }
        let project = &self.workspace;
        let version = self.version;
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
            return match &sub.page {
                SubRepoPage::Commit { oid } if sub.details.is_none() => Some((
                    Request::SubrepoDetails,
                    json!({
                        "action":"subrepoDetails","project":project,
                        "version":version,"handle":sub.handle,"oid":oid
                    }),
                )),
                _ if sub.diff.is_none() => {
                    let file = sub.files().get(sub.expanded?)?;
                    let oid = match &sub.page {
                        SubRepoPage::Commit { oid } => Some(oid),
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

    fn write(&self, version: u32) -> Option<(Request, Value)> {
        if self.workspace.is_empty()
            || version == 0
            || version != self.version
            || self.writing()
            || self.active_subrepo.is_some()
        {
            return None;
        }
        let repo = self.repo()?;
        let project = &self.workspace;
        let pending = self.confirmation.as_ref()?;
        if !matches!(pending, Confirmation::Fetch { .. }) && repo.blocked() {
            return None;
        }
        match pending {
            Confirmation::Commit { message, paths } => Some((
                Request::Commit,
                json!({"action":"commit","project":project,"version":version,
                    "confirmed":true,"message":message,"paths":paths}),
            )),
            Confirmation::Switch(branch) => Some((
                Request::Switch,
                json!({"action":"switch","project":project,"version":version,
                    "confirmed":true,"branch":branch}),
            )),
            Confirmation::StashPush {
                message,
                include_untracked,
            } => Some((
                Request::StashPush,
                json!({"action":"stashPush","project":project,"version":version,
                    "confirmed":true,"message":message,"includeUntracked":include_untracked}),
            )),
            Confirmation::StashApply { stash_ref, oid, .. } => Some((
                Request::StashApply,
                json!({"action":"stashApply","project":project,"version":version,
                    "confirmed":true,"ref":stash_ref,"oid":oid}),
            )),
            Confirmation::Fetch { remote } => Some((
                Request::Fetch,
                json!({"action":"fetch","project":project,"version":version,
                    "confirmed":true,"remote":remote}),
            )),
            Confirmation::Pull { upstream, .. } => Some((
                Request::Pull,
                json!({"action":"pull","project":project,"version":version,
                    "confirmed":true,"upstream":upstream}),
            )),
            Confirmation::Push { remote, branch, .. } => Some((
                Request::Push,
                json!({"action":"push","project":project,"version":version,
                    "confirmed":true,"remote":remote,"branch":branch}),
            )),
            Confirmation::CreatePullRequest(plan) => {
                if self.draft.pr.verify_pending
                    || repo.branch.as_deref() != Some(plan.expected.head_branch.as_str())
                    || repo.oid.as_deref() != Some(plan.expected.head_oid.as_str())
                    || !repo
                        .upstream
                        .as_ref()
                        .is_some_and(|up| up.ahead == 0 && up.behind == 0)
                {
                    return None;
                }
                Some((
                    Request::CreatePr,
                    json!({
                        "action": "createPr",
                        "project": project,
                        "version": version,
                        "confirmed": true,
                        "confirmToken": plan.confirm_token,
                        "title": plan.title,
                        "body": plan.body,
                        "base": plan.base,
                        "draft": plan.draft,
                        "expected": plan.expected.to_json(),
                    }),
                ))
            }
        }
    }

    fn accepts(&self, id: usize, workspace: &str, token: u32) -> Option<Request> {
        let (pending, request) = self.pending?;
        (self.id == id && self.workspace == workspace && pending == token && token != 0)
            .then_some(request)
    }

    fn invalidate(&mut self, data: &Value) -> bool {
        if self.writing() || data["project"] != self.workspace {
            return false;
        }
        if data["action"] == "subrepoChanged" {
            if self.version != 0
                && data["version"] == self.version
                && let Some(sub) = &mut self.active_subrepo
                && data["handle"] == sub.handle
            {
                sub.refresh();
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

    fn apply(&mut self, token: u32, request: Request, data: ReadResult) -> Option<TargetNotice> {
        if self.pending != Some((token, request)) {
            return None;
        }
        self.pending = None;
        self.failure = None;
        let mut notice = None;
        match data {
            ReadResult::Status(status) => {
                self.version = token;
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
                        draft.selected = repo
                            .selectable()
                            .filter(|p| !draft.initialized || draft.selected.contains(*p))
                            .map(str::to_owned)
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
                if let Some(preview) = &mut self.diff_preview {
                    let preview_notice =
                        resolve_diff_preview(preview, &self.workspace, &status, token);
                    if notice.is_none() {
                        notice = preview_notice;
                    }
                }
                self.status = Some(status);
                self.reset_list();
                if let (Some(index), Some(list)) = (reveal, &self.list)
                    && index < list.item_count()
                {
                    list.remeasure_items(index..index + 1);
                    list.scroll_to_reveal_item(index);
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
            ReadResult::SubrepoStatus(snapshot) => {
                if let Some(sub) = &mut self.active_subrepo {
                    if let SubRepoSnapshot::Repo(repo) = &snapshot
                        && repo.handle != sub.handle
                    {
                        return None;
                    }
                    sub.status = Some(snapshot);
                    sub.reset_list();
                }
            }
            ReadResult::SubrepoDetails(details) => {
                if let Some(sub) = &mut self.active_subrepo {
                    sub.details = Some(details);
                    sub.reset_list();
                }
            }
            ReadResult::SubrepoDiff(diff) => {
                if let Some(sub) = &mut self.active_subrepo {
                    sub.diff = Some(diff);
                    if let (Some(index), Some(list)) = (sub.expanded, &sub.list) {
                        list.remeasure_items(index..index + 1);
                    }
                }
            }
            ReadResult::Branches(branches) => self.branches = Some(branches),
            ReadResult::Graph(page) => {
                let state = self.graph.get_or_insert_with(GraphState::default);
                state.append_page(page);
            }
            ReadResult::Stashes(stashes) => self.stashes = Some(stashes),
            ReadResult::PullRequest(pr) => {
                self.draft.pr.verify_pending = false;
                if let PullRequestView::None(info) = &pr
                    && let Some(selected) = self.draft.pr.base.as_deref()
                    && !info.base_choices.iter().any(|choice| choice == selected)
                {
                    self.draft.pr.base = None;
                }
                self.pr = Some(pr);
            }
            ReadResult::Details(details) => {
                self.details = Some(details);
                self.reset_list();
            }
            ReadResult::Diff(diff) => self.diff = Some(diff),
            ReadResult::PreviewDiff(diff) => {
                if let Some(preview) = &mut self.diff_preview
                    && preview.resolved_version == self.version
                    && matches!(preview.resolution, DiffPreviewResolution::Matched { .. })
                {
                    preview.diff = Some(diff);
                    preview.diff_failed = false;
                }
            }
            ReadResult::Failed => {
                if request == Request::Repositories {
                    self.repositories_failed = true;
                    return None;
                }
                if request == Request::PreviewDiff {
                    if let Some(preview) = &mut self.diff_preview {
                        preview.diff_failed = true;
                    }
                    return None;
                }
                if request == Request::Status {
                    self.diff_target = None;
                    if let Some(preview) = &mut self.diff_preview {
                        preview.notify_if_missing = false;
                    }
                }
                if request == Request::Graph
                    && let Some(graph) = &mut self.graph
                {
                    graph.loading_more = false;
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

fn resolve_diff_preview(
    preview: &mut DiffPreview,
    workspace: &str,
    status: &Snapshot,
    version: u32,
) -> Option<TargetNotice> {
    let notify = std::mem::take(&mut preview.notify_if_missing);
    preview.diff = None;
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
    Status(Snapshot),
    Repositories(RepositoriesList),
    SubrepoStatus(SubRepoSnapshot),
    SubrepoDetails(Details),
    SubrepoDiff(Diff),
    Branches(Branches),
    Graph(GraphPage),
    Stashes(Stashes),
    PullRequest(PullRequestView),
    Details(Details),
    Diff(Diff),
    PreviewDiff(Diff),
    Failed,
}

impl ReadResult {
    fn decode(request: Request, result: Result<Value, String>) -> Self {
        let Ok(data) = result else {
            return Self::Failed;
        };
        match request {
            Request::Status => serde_json::from_value(data).map(Self::Status),
            Request::Repositories => serde_json::from_value(data).map(Self::Repositories),
            Request::SubrepoStatus => serde_json::from_value(data).map(Self::SubrepoStatus),
            Request::SubrepoDetails => serde_json::from_value(data).map(Self::SubrepoDetails),
            Request::SubrepoDiff => serde_json::from_value(data).map(Self::SubrepoDiff),
            Request::Branches => serde_json::from_value(data).map(Self::Branches),
            Request::Graph => serde_json::from_value(data).map(Self::Graph),
            Request::Stashes => serde_json::from_value(data).map(Self::Stashes),
            Request::PullRequest => serde_json::from_value(data).map(Self::PullRequest),
            Request::Details => serde_json::from_value(data).map(Self::Details),
            Request::Diff => serde_json::from_value(data).map(Self::Diff),
            Request::PreviewDiff => serde_json::from_value(data).map(Self::PreviewDiff),
            _ => return Self::Failed,
        }
        .unwrap_or(Self::Failed)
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
        self.live_git.open_diff_preview(&rel_path);
        self.show_pane(Some(crate::Pane::Diff), cx);
        self.ensure_git(window, cx);
        cx.notify();
        true
    }

    pub(crate) fn open_git_from_live_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.live_git.writing()
            && let Some(target) = self.live_git.diff_preview_matched_workspace_path()
        {
            let _ = self.live_git.focus_working_diff(&target);
        }
        self.show_pane(Some(crate::Pane::Git), cx);
        self.ensure_git_pane(window, cx);
        cx.notify();
    }

    #[allow(dead_code)]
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

    #[allow(dead_code)]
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
        }
        self.ensure_git(window, cx);
    }

    pub(crate) fn ensure_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let for_diff_pane = self.pane == Some(crate::Pane::Diff);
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
            if let Some((request, data)) = self.live_git.read_for_diff() {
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
            let sub = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_git.draft.input = Some(input);
            self.live_git.draft.subscription = Some(sub);
        }
        if self.live_git.draft.stash_input.is_none() {
            let placeholder = self.theme.tr("Optional stash note…", "暂存备注（可选）…");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let sub = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.live_git.draft.stash_input = Some(input);
            self.live_git.draft.stash_subscription = Some(sub);
        }
        if self.live_git.page == Page::PullRequest {
            if self.live_git.draft.pr.title_input.is_none() {
                let placeholder = self.theme.tr("Pull request title", "拉取请求标题");
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                let sub = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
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
                let sub = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                });
                self.live_git.draft.pr.body_input = Some(input);
                self.live_git.draft.pr.body_subscription = Some(sub);
            }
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
        if let Some((request, data)) = self.live_git.read() {
            self.send_git(request, data, cx);
        }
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
        let Some(PullRequestView::Pr(pr)) = &self.live_git.pr else {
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
            self.live_git.confirmation = None;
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
            } else {
                self.live_git.failure = Some(request);
            }
        }
    }

    pub(crate) fn confirm_git(&mut self, version: u32, cx: &mut Context<Self>) {
        let Some(workspace) = self
            .sessions
            .get(self.active)
            .and_then(|s| s.workspace_folder())
        else {
            return;
        };
        if self.live_git.id != self.active || self.live_git.workspace != workspace {
            return;
        }
        if let Some((request, data)) = self.live_git.write(version) {
            self.send_git(request, data, cx);
            cx.notify();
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
                    Ok(data) if data["kind"] == "created" => (
                        WriteOutcome::Done,
                        t.tr("Pull request created", "已创建拉取请求"),
                    ),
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
                    (Request::Switch, true) => t.tr("Branch switched", "已切换分支"),
                    (Request::Switch, false) => t.tr(
                        "Could not switch branches. Check your local changes.",
                        "无法切换分支，请检查本地更改。",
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
                    (_, true) => t.tr("Git operation completed", "Git 操作已完成"),
                    (_, false) => t.tr("Git operation failed", "Git 操作失败"),
                };
                (outcome, msg)
            };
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
            let reviewing = self.live_git.confirmation.is_some() && self.active == id;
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
                    let target_notice = this.live_git.apply(token, request, data);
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

#[cfg(test)]
mod tests {
    use super::*;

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
        state.apply(12, Request::Diff, ReadResult::Diff(Diff::Binary));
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
        state.apply(2, Request::Status, ReadResult::Status(Snapshot::Empty));
        assert!(state.status.is_none());
        load(&mut state, 3, &["b", "a"]);
        assert_eq!(state.expanded, Some(0));
        assert_eq!(state.read().unwrap().1["path"], "b");
        state.refresh();
        load(&mut state, 4, &["a"]);
        assert!(state.expanded.is_none() && state.read().is_none());
    }

    #[test]
    fn commit_is_explicit_and_bound_to_the_reviewed_file_set_and_version() {
        let mut state = State::default();
        state.bind(2, "/work");
        load(&mut state, 4, &["a", "b"]);
        state.select(Some(0));
        assert!(state.write(4).is_none());
        state.review_commit("   ");
        assert!(state.confirmation.is_none());
        state.review_commit("  修正文件  ");
        assert!(state.read().is_none());
        assert!(state.write(3).is_none());
        assert_eq!(
            state.write(4).unwrap().1,
            json!({
                "action":"commit","version":4,"project":"/work",
                "paths":["b"],"confirmed":true,"message":"修正文件"
            })
        );
        assert!(!state.invalidate(&json!({"action":"changed","version":3,"project":"/work"})));
        assert!(!state.invalidate(&json!({"action":"changed","version":4,"project":"/other"})));
        assert!(state.invalidate(&json!({"action":"changed","version":4,"project":"/work"})));
        load(&mut state, 5, &["a", "b", "new"]);
        assert!(state.write(4).is_none() && state.write(5).is_none());
        assert_eq!(state.draft.selected, BTreeSet::from(["b".to_owned()]));
        state.review_commit("ok");
        state.begin_write(6, Request::Commit);
        assert!(state.write(5).is_none());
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
            ReadResult::Status(Snapshot::Empty)
        ));
        assert!(matches!(
            ReadResult::decode(Request::Status, Ok(json!({"kind":"stale"}))),
            ReadResult::Status(Snapshot::Stale)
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
        state.review_commit("cannot commit");
        assert!(state.write(8).is_none());
        let Some(Snapshot::Repo(repo)) = &mut state.status else {
            unreachable!()
        };
        repo.conflicts = 0;
        state.navigate(Page::Branches);
        state.branches = Some(Branches {
            omitted: 0,
            branches: vec![
                Branch {
                    name: "origin/a".into(),
                    current: false,
                    remote: true,
                    selectable: false,
                },
                Branch {
                    name: "a".into(),
                    current: false,
                    remote: false,
                    selectable: true,
                },
            ],
        });
        state.review_switch(0);
        assert!(state.write(8).is_none());
        state.review_switch(1);
        assert_eq!(
            state.write(8).unwrap().1,
            json!({
                "action":"switch","project":"/work","version":8,"branch":"a","confirmed":true
            })
        );
        state.bind(2, "/work");
        assert!(state.confirmation.is_none());
        assert!(state.write(8).is_none());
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
    fn stash_and_remote_actions_require_confirmation_and_enforce_guards() {
        let mut state = State::default();
        state.bind(1, "/work");
        let data = json!({
            "kind":"repo","branch":"main","oid":"a".repeat(40),"detached":false,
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

        state.review_stash_push("line1\nline2", false);
        assert!(state.confirmation.is_none());
        state.review_stash_push("  save work  ", true);
        assert_eq!(
            state.write(9).unwrap().1,
            json!({
                "action":"stashPush","project":"/work","version":9,
                "confirmed":true,"message":"save work","includeUntracked":true
            })
        );

        state.confirmation = None;
        state.review_stash_apply(0);
        assert_eq!(
            state.write(9).unwrap().1,
            json!({
                "action":"stashApply","project":"/work","version":9,
                "confirmed":true,"ref":"stash@{0}","oid":"b".repeat(40)
            })
        );

        state.confirmation = None;
        state.review_fetch();
        assert_eq!(
            state.write(9).unwrap().1,
            json!({"action":"fetch","project":"/work","version":9,"confirmed":true,"remote":"origin"})
        );

        state.confirmation = None;
        state.review_push();
        assert_eq!(
            state.write(9).unwrap().1,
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
        state.confirmation = None;
        state.review_pull();
        assert!(state.confirmation.is_none());
        state.review_push();
        assert!(state.confirmation.is_none());
    }

    #[test]
    fn in_flight_write_survives_session_switch_and_scopes_draft_cleanup() {
        let mut state = State::default();
        state.bind(1, "/repo/.kettu/worktrees/feat-a");
        load(&mut state, 10, &["a.rs", "b.rs"]);
        state.select(Some(0));
        state.review_commit("commit worktree");
        assert!(state.write(10).is_some());
        state.begin_write(42, Request::Commit);

        // Switching to another session keeps writing() active and prevents concurrent reads/writes.
        state.bind(2, "/repo");
        assert!(state.writing());
        assert!(state.read().is_none());
        assert!(state.write(10).is_none());
        state.draft.selected = BTreeSet::from(["other.rs".to_owned()]);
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
            BTreeSet::from(["other.rs".to_owned()])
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
        assert!(state.write(20).is_none());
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
            state.apply(10, Request::Status, ReadResult::Status(Snapshot::Empty)),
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
            state.apply(13, Request::Status, ReadResult::Status(Snapshot::Empty)),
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
    fn pr_creation_requires_synced_confirmed_target_and_blocks_retry_after_uncertain_outcome() {
        let mut state = State::default();
        state.bind(1, "/repo/.kettu/worktrees/feat-pr");
        let oid = "a".repeat(40);
        let status_data = json!({
            "kind":"repo","workspacePrefix":null,"branch":"feature","oid":oid,"detached":false,
            "upstream":{"name":"origin/feature","ahead":0,"behind":0},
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
            "uncommittedCount":0
        });
        state.pending = Some((2, Request::PullRequest));
        state.apply(
            2,
            Request::PullRequest,
            ReadResult::decode(Request::PullRequest, Ok(pr_none)),
        );

        // Same-branch selection and blank title are rejected before confirmation.
        state.select_pr_base("feature".into());
        state.review_create_pr("Valid title", "body");
        assert!(state.confirmation.is_none());

        state.select_pr_base("release".into());
        state.toggle_pr_draft();
        state.review_create_pr("   ", "body");
        assert!(state.confirmation.is_none());

        // Valid selection survives tab switches and builds exact expected payload on confirmation.
        state.navigate(Page::Changes);
        state.navigate(Page::PullRequest);
        assert_eq!(state.draft.pr.base.as_deref(), Some("release"));
        assert!(state.draft.pr.draft_pr);

        state.review_create_pr("  Ship PR support  ", "Body text");
        let (req, payload) = state.write(1).expect("confirmed createPr payload");
        assert_eq!(req, Request::CreatePr);
        assert_eq!(
            payload,
            json!({
                "action":"createPr",
                "project":"/repo/.kettu/worktrees/feat-pr",
                "version":1,
                "confirmed":true,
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
        state.review_create_pr("Retry without refresh", "");
        assert!(state.confirmation.is_none());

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

        // Open confirmation, diff inspection, sub-page, stash drawer, and active writes all protect.
        state.review_commit("ship");
        assert!(state.has_protected_other_state(1, "/other"));
        state.confirmation = None;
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
        state.subrepo_navigate(SubRepoPage::Commit { oid: oid.clone() });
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
    fn subrepo_blocks_writes_protects_drafts_board_and_cleans_up_on_row_switch() {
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
                            "ahead": 0,
                            "behind": 0,
                            "changed": 1
                        }
                    ],
                    "omitted": 0
                })),
            ),
        );

        // Customize root selection and open a confirmation: switching sub-repo is blocked.
        state.select(Some(1));
        assert_eq!(state.draft.selected.len(), 1);
        state.review_commit("ship root");
        assert!(state.confirmation.is_some());
        state.select_subrepo(child_handle);
        assert!(state.active_subrepo.is_none());
        state.confirmation = None;

        // Switching during an in-flight write is also blocked.
        state.begin_write(12, Request::Commit);
        state.select_subrepo(child_handle);
        assert!(state.active_subrepo.is_none());
        let _ = state.take_write(1, 12);

        // Entering sub-repo preserves root status, root draft, and blocks all write/review paths.
        state.select_subrepo(child_handle);
        assert!(state.active_subrepo.is_some());
        assert!(state.matches_target(1, "/mono"));
        assert_eq!(
            state.repo().and_then(|r| r.branch.as_deref()),
            Some("local")
        );
        assert!(state.has_protected_other_state(2, "/other"));
        state.review_commit("blocked in subrepo");
        state.review_fetch();
        state.review_pull();
        state.review_push();
        assert!(state.confirmation.is_none());
        assert!(state.write(10).is_none());

        // subrepoChanged refreshes only the active sub-repo without touching root status/draft.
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
                    "oid": null,
                    "detached": false,
                    "upstream": null,
                    "operation": null,
                    "conflicts": 0,
                    "insertions": 0,
                    "deletions": 0,
                    "files": [],
                    "omitted": 0,
                    "commits": []
                })),
            ),
        );
        assert!(state.invalidate(&json!({
            "action": "subrepoChanged",
            "project": "/mono",
            "version": 10,
            "handle": child_handle
        })));
        assert!(state.repo().is_some());
        assert_eq!(state.draft.selected.len(), 1);
        assert!(
            state
                .active_subrepo
                .as_ref()
                .is_some_and(|sub| sub.status.is_none())
        );

        // Switching to another session cleans up handles and rejects stale responses.
        state.pending = Some((14, Request::SubrepoStatus));
        state.bind(2, "/other");
        assert!(state.repositories.is_none());
        assert!(state.active_subrepo.is_none());
        assert!(state.accepts(1, "/mono", 14).is_none());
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
            state.apply(32, Request::Status, ReadResult::Status(Snapshot::Empty)),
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
}
