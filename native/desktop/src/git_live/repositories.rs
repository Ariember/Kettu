//! Multi-repository discovery and full read/write sub-repository state for the
//! live Git pane. Root workspace status stays isolated in `State::status`.

use super::{
    Branches, Change, Commit, Details, Diff, File, GitHubRepoRef, GraphState, MergeState, Page,
    PullRequestView, PushTarget, RemoteInfo, Stashes, Upstream,
};
use gpui::{ListAlignment, ListState, px};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum RepoSource {
    Root,
    Discovered,
    Added,
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RepoEntry {
    pub handle: Option<String>,
    pub name: String,
    #[serde(default)]
    pub location: Option<String>,
    pub source: RepoSource,
    pub is_root: bool,
    pub branch: Option<String>,
    #[serde(default)]
    pub ahead: usize,
    #[serde(default)]
    pub behind: usize,
    #[serde(default)]
    pub changed: usize,
    #[serde(default)]
    pub unborn: bool,
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub github: Option<GitHubRepoRef>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RepositoriesList {
    pub root_is_repo: bool,
    pub show_switcher: bool,
    pub repositories: Vec<RepoEntry>,
    #[serde(default)]
    pub omitted: usize,
}

impl RepositoriesList {
    pub fn find_subrepo(&self, handle: &str) -> Option<&RepoEntry> {
        self.repositories
            .iter()
            .find(|entry| !entry.is_root && entry.handle.as_deref() == Some(handle))
    }

    pub fn root_entry(&self) -> Option<&RepoEntry> {
        self.repositories.iter().find(|entry| entry.is_root)
    }
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeepScanProgress {
    pub scan_id: String,
    pub scanned_dirs: usize,
    pub max_dirs: usize,
    pub found_count: usize,
    pub current_depth: usize,
    pub max_depth: usize,
    #[serde(default)]
    pub done: bool,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeepScanResult {
    pub scanned_dirs: usize,
    pub found_count: usize,
    pub added_count: usize,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub repositories: Option<RepositoriesList>,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubRepo {
    pub handle: String,
    #[serde(default)]
    pub location: Option<String>,
    pub branch: Option<String>,
    #[serde(default)]
    pub default_branch: Option<String>,
    pub oid: Option<String>,
    pub detached: bool,
    pub upstream: Option<Upstream>,
    #[serde(default)]
    pub base: Option<Upstream>,
    #[serde(default)]
    pub remote: Option<RemoteInfo>,
    #[serde(default)]
    pub push: Option<PushTarget>,
    #[serde(default)]
    pub last_fetched_at: Option<u64>,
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

#[allow(dead_code)] // Exposed for UI pane wiring.
impl SubRepo {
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

    pub fn pushes_to_default(&self, branch: &str) -> bool {
        self.default_branch.as_deref() == Some(branch)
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
pub(crate) enum SubRepoSnapshot {
    Empty,
    Stale,
    Repo(Box<SubRepo>),
}

#[allow(dead_code)] // Exposed for UI pane wiring.
pub(crate) struct SubRepoState {
    pub handle: String,
    pub name: String,
    pub location: Option<String>,
    pub status: Option<SubRepoSnapshot>,
    pub view_page: Page,
    pub branches: Option<Branches>,
    pub graph: Option<GraphState>,
    pub stashes: Option<Stashes>,
    pub pr: Option<PullRequestView>,
    pub merge: MergeState,
    pub details: Option<Details>,
    pub expanded: Option<usize>,
    pub reopen: Option<String>,
    pub diff: Option<Diff>,
    pub diff_encoding: Option<super::DiffEncoding>,
    pub list: Option<ListState>,
    pub selected: BTreeSet<String>,
    pub selection_initialized: bool,
}

#[allow(dead_code)] // Exposed for UI pane wiring.
impl SubRepoState {
    pub fn new(handle: String, name: String, location: Option<String>) -> Self {
        Self {
            handle,
            name,
            location,
            status: None,
            view_page: Page::Changes,
            branches: None,
            graph: None,
            stashes: None,
            pr: None,
            merge: MergeState::default(),
            details: None,
            expanded: None,
            reopen: None,
            diff: None,
            diff_encoding: None,
            list: None,
            selected: BTreeSet::new(),
            selection_initialized: false,
        }
    }

    pub fn repo(&self) -> Option<&SubRepo> {
        match self.status.as_ref()? {
            SubRepoSnapshot::Repo(repo) => Some(repo),
            _ => None,
        }
    }

    pub fn files(&self) -> &[File] {
        match &self.view_page {
            Page::Commit { .. } => self.details.as_ref().map(|d| d.files.as_slice()),
            Page::Changes => self.repo().map(|r| r.files.as_slice()),
            _ => None,
        }
        .unwrap_or_default()
    }

    pub fn sync_selection(&mut self) {
        let Some(SubRepoSnapshot::Repo(repo)) = &self.status else {
            return;
        };
        let prev_init = self.selection_initialized;
        self.selected = repo
            .selectable()
            .filter(|p| !prev_init || self.selected.contains(*p))
            .map(str::to_owned)
            .collect();
        self.selection_initialized = true;
    }

    pub fn select(&mut self, index: Option<usize>) {
        let Some(SubRepoSnapshot::Repo(repo)) = &self.status else {
            return;
        };
        if let Some(index) = index {
            if let Some(file) = repo.files.get(index)
                && file.status != Change::Conflicted
                && !self.selected.remove(&file.path)
            {
                self.selected.insert(file.path.clone());
            }
        } else if self.selected.len() == repo.selectable().count() {
            self.selected.clear();
        } else {
            self.selected = repo.selectable().map(str::to_owned).collect();
        }
    }

    pub fn reset_list(&mut self) {
        let len = self.files().len();
        let list = ListState::new(len, ListAlignment::Top, px(100.));
        list.reset_with_uniform_height(len, px(30.));
        if let Some(previous) = self.list.take() {
            list.scroll_to(previous.logical_scroll_top());
        }
        self.list = Some(list);
    }

    pub fn refresh(&mut self) {
        self.status = None;
        self.branches = None;
        self.graph = None;
        self.stashes = None;
        self.pr = None;
        self.merge = MergeState::default();
        self.details = None;
        self.expanded = None;
        self.diff = None;
        self.diff_encoding = None;
        if let Page::Commit { from_graph, .. } = self.view_page {
            self.view_page = if from_graph {
                Page::Graph
            } else {
                Page::Commits
            };
        }
    }

    pub fn navigate_full(&mut self, page: Page) {
        if self.view_page != page {
            self.list = None;
        }
        self.view_page = page;
        self.details = None;
        self.expanded = None;
        self.diff = None;
        self.diff_encoding = None;
        if let Some(graph) = &mut self.graph {
            graph.loading_more = false;
        }
        self.reset_list();
    }

    pub fn toggle_diff(&mut self, index: usize) -> bool {
        if self.files().get(index).is_none() {
            return false;
        }
        let previous = self.expanded;
        self.expanded = (previous != Some(index)).then_some(index);
        self.diff = None;
        self.diff_encoding = None;
        if let Some(list) = &self.list {
            if let Some(old) = previous {
                list.remeasure_items(old..old + 1);
            }
            if self.expanded.is_some() {
                list.remeasure_items(index..index + 1);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_repositories_list_and_finds_subrepo_by_handle_only() {
        let raw = json!({
            "rootIsRepo": true,
            "showSwitcher": true,
            "repositories": [
                {
                    "handle": null,
                    "name": "mono",
                    "location": null,
                    "source": "root",
                    "isRoot": true,
                    "branch": "main",
                    "ahead": 0,
                    "behind": 0,
                    "changed": 1
                },
                {
                    "handle": "0123456789abcdef0123456789abcdef",
                    "name": "web",
                    "location": "packages/web",
                    "source": "discovered",
                    "isRoot": false,
                    "branch": "feat/ui",
                    "ahead": 2,
                    "behind": 1,
                    "changed": 3
                }
            ],
            "omitted": 0
        });
        let list: RepositoriesList = serde_json::from_value(raw).expect("valid repositories");
        assert!(list.root_is_repo);
        assert!(list.show_switcher);
        assert_eq!(list.root_entry().map(|r| r.name.as_str()), Some("mono"));
        assert!(list.find_subrepo("missing").is_none());
        let sub = list
            .find_subrepo("0123456789abcdef0123456789abcdef")
            .expect("finds subrepo");
        assert_eq!(sub.location.as_deref(), Some("packages/web"));
        assert_eq!(sub.ahead, 2);
        assert_eq!(sub.behind, 1);
    }

    #[test]
    fn decodes_subrepo_snapshot_and_switches_pages() {
        let mut sub = SubRepoState::new(
            "0123456789abcdef0123456789abcdef".to_owned(),
            "web".to_owned(),
            Some("packages/web".to_owned()),
        );
        let snap: SubRepoSnapshot = serde_json::from_value(json!({
            "kind": "repo",
            "handle": "0123456789abcdef0123456789abcdef",
            "name": "web",
            "location": "packages/web",
            "branch": "feat/ui",
            "oid": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "detached": false,
            "upstream": null,
            "operation": null,
            "conflicts": 0,
            "insertions": 4,
            "deletions": 2,
            "files": [{"path": "src/index.ts", "status": "modified", "insertions": 4, "deletions": 2}],
            "omitted": 0,
            "commits": [{"subject": "init", "oid": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pushed": false}]
        }))
        .expect("valid subrepo snapshot");
        sub.status = Some(snap);
        assert_eq!(sub.files().len(), 1);
        assert!(sub.toggle_diff(0));
        assert_eq!(sub.expanded, Some(0));
        sub.navigate_full(Page::Commits);
        assert!(sub.expanded.is_none());
        assert!(sub.files().is_empty());
    }
}
