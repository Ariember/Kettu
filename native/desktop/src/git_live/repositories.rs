//! Multi-repository discovery and strictly read-only sub-repository inspection
//! state for the live Git pane. Root workspace status stays isolated in `State::status`.

use super::{Commit, Details, Diff, File, Upstream};
use gpui::{ListAlignment, ListState, px};
use serde::Deserialize;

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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubRepo {
    pub handle: String,
    #[serde(default)]
    pub location: Option<String>,
    pub branch: Option<String>,
    pub oid: Option<String>,
    pub detached: bool,
    pub upstream: Option<Upstream>,
    pub operation: Option<String>,
    pub conflicts: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub files: Vec<File>,
    pub omitted: usize,
    pub commits: Vec<Commit>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum SubRepoSnapshot {
    Empty,
    Stale,
    Repo(Box<SubRepo>),
}

#[derive(Default, Debug, PartialEq, Eq, Clone)]
pub(crate) enum SubRepoPage {
    #[default]
    Changes,
    Commits,
    Commit {
        oid: String,
    },
}

pub(crate) struct SubRepoState {
    pub handle: String,
    pub name: String,
    pub location: Option<String>,
    pub status: Option<SubRepoSnapshot>,
    pub page: SubRepoPage,
    pub details: Option<Details>,
    pub expanded: Option<usize>,
    pub diff: Option<Diff>,
    pub list: Option<ListState>,
}

impl SubRepoState {
    pub fn new(handle: String, name: String, location: Option<String>) -> Self {
        Self {
            handle,
            name,
            location,
            status: None,
            page: SubRepoPage::Changes,
            details: None,
            expanded: None,
            diff: None,
            list: None,
        }
    }

    pub fn repo(&self) -> Option<&SubRepo> {
        match self.status.as_ref()? {
            SubRepoSnapshot::Repo(repo) => Some(repo),
            _ => None,
        }
    }

    pub fn files(&self) -> &[File] {
        match self.page {
            SubRepoPage::Commit { .. } => self.details.as_ref().map(|d| d.files.as_slice()),
            SubRepoPage::Changes => self.repo().map(|r| r.files.as_slice()),
            SubRepoPage::Commits => None,
        }
        .unwrap_or_default()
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
        self.details = None;
        self.expanded = None;
        self.diff = None;
        if matches!(self.page, SubRepoPage::Commit { .. }) {
            self.page = SubRepoPage::Commits;
        }
    }

    pub fn navigate(&mut self, page: SubRepoPage) {
        if self.page != page {
            self.list = None;
        }
        self.page = page;
        self.details = None;
        self.expanded = None;
        self.diff = None;
        self.reset_list();
    }

    pub fn toggle_diff(&mut self, index: usize) -> bool {
        if self.files().get(index).is_none() {
            return false;
        }
        let previous = self.expanded;
        self.expanded = (previous != Some(index)).then_some(index);
        self.diff = None;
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
        sub.navigate(SubRepoPage::Commits);
        assert!(sub.expanded.is_none());
        assert!(sub.files().is_empty());
    }
}
