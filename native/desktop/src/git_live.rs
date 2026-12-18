//! The live Git pane owns a project snapshot. Every follow-up refers to that
//! snapshot's token; changing project or session retires the entire view.
use crate::Workbench;
use gpui::{AppContext as _, Context, Entity, ListAlignment, ListState, Subscription, Window, px};
use gpui_component::input::{InputEvent, TextareaState};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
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
pub(crate) struct Repo {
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
pub(crate) struct Details {
    pub author: String,
    pub subject: String,
    pub files: Vec<File>,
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

#[derive(Default, PartialEq, Eq)]
pub(crate) enum Page {
    #[default]
    Changes,
    Commits,
    Branches,
    Commit(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Request {
    Status,
    Branches,
    Details,
    Diff,
    Commit,
    Switch,
}

impl Request {
    fn is_write(self) -> bool {
        matches!(self, Self::Commit | Self::Switch)
    }
}

pub(crate) enum Confirmation {
    Commit { message: String, paths: Vec<String> },
    Switch(String),
}

#[derive(Default)]
pub(crate) struct Draft {
    pub input: Option<Entity<TextareaState>>,
    subscription: Option<Subscription>,
    pub selected: BTreeSet<String>,
    initialized: bool,
}

#[derive(Default)]
pub(crate) struct State {
    id: usize,
    project: String,
    pub version: u32,
    pending: Option<(u32, Request)>,
    pub failure: Option<Request>,
    pub status: Option<Snapshot>,
    pub page: Page,
    pub branches: Option<Branches>,
    pub details: Option<Details>,
    pub expanded: Option<usize>,
    reopen: Option<String>,
    pub diff: Option<Diff>,
    pub list: Option<ListState>,
    pub draft: Draft,
    saved: HashMap<(usize, String), Draft>,
    pub confirmation: Option<Confirmation>,
}

impl State {
    fn bind(&mut self, id: usize, project: &str) {
        if self.id == id && self.project == project {
            return;
        }
        let mut saved = std::mem::take(&mut self.saved);
        if !self.project.is_empty() {
            saved.insert(
                (self.id, std::mem::take(&mut self.project)),
                std::mem::take(&mut self.draft),
            );
        }
        let project = project.to_owned();
        *self = Self {
            id,
            draft: saved.remove(&(id, project.clone())).unwrap_or_default(),
            saved,
            project,
            ..Default::default()
        };
    }

    pub fn repo(&self) -> Option<&Repo> {
        match self.status.as_ref()? {
            Snapshot::Repo(repo) => Some(repo),
            _ => None,
        }
    }

    pub fn files(&self) -> &[File] {
        match self.page {
            Page::Commit(_) => self.details.as_ref().map(|d| d.files.as_slice()),
            Page::Changes => self.repo().map(|r| r.files.as_slice()),
            _ => None,
        }
        .unwrap_or_default()
    }

    pub fn writing(&self) -> bool {
        self.pending.is_some_and(|(_, request)| request.is_write())
    }

    pub fn refresh(&mut self) {
        if self.writing() {
            return;
        }
        if self.page == Page::Changes
            && let Some(file) = self.expanded.and_then(|ix| self.files().get(ix))
        {
            self.reopen = Some(file.path.clone());
        }
        self.pending = None;
        self.status = None;
        self.version = 0;
        self.failure = None;
        self.branches = None;
        self.details = None;
        self.confirmation = None;
        self.expanded = None;
        self.diff = None;
        if matches!(self.page, Page::Commit(_)) {
            self.page = Page::Commits;
        }
    }

    pub fn navigate(&mut self, page: Page) {
        if self.writing() || self.status.is_none() {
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
        self.diff = None;
        self.reset_list();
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
        if self.writing() || self.files().get(index).is_none() {
            return;
        }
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

    pub fn select(&mut self, index: Option<usize>) {
        if self.writing() || self.confirmation.is_some() || self.page != Page::Changes {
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
        if self.page != Page::Branches || self.writing() || self.repo().is_none_or(Repo::blocked) {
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

    fn read(&self) -> Option<(Request, Value)> {
        if self.pending.is_some() || self.failure.is_some() || self.confirmation.is_some() {
            return None;
        }
        let project = &self.project;
        let version = self.version;
        if self.status.is_none() {
            return Some((
                Request::Status,
                json!({"action":"status","project":project}),
            ));
        }
        self.repo()?;
        match &self.page {
            Page::Branches if self.branches.is_none() => Some((
                Request::Branches,
                json!({"action":"branches","project":project,"version":version}),
            )),
            Page::Commit(oid) if self.details.is_none() => Some((
                Request::Details,
                json!({"action":"details","project":project,"version":version,"oid":oid}),
            )),
            _ if self.diff.is_none() => {
                let file = self.files().get(self.expanded?)?;
                let oid = match &self.page {
                    Page::Commit(oid) => Some(oid),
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
        if version == 0 || version != self.version || self.writing() || self.repo()?.blocked() {
            return None;
        }
        let project = &self.project;
        match self.confirmation.as_ref()? {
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
        }
    }

    fn accepts(&self, id: usize, project: &str, token: u32) -> Option<Request> {
        let (pending, request) = self.pending?;
        (self.id == id && self.project == project && pending == token && token != 0)
            .then_some(request)
    }

    fn invalidate(&mut self, data: &Value) -> bool {
        let current = self.version != 0 && data["version"] == self.version;
        let loading = self
            .pending
            .is_some_and(|(token, r)| r == Request::Status && data["version"] == token);
        if self.writing()
            || data["action"] != "changed"
            || data["project"] != self.project
            || (!current && !loading)
        {
            return false;
        }
        self.refresh();
        true
    }

    fn apply(&mut self, token: u32, request: Request, data: ReadResult) {
        if self.pending != Some((token, request)) {
            return;
        }
        self.pending = None;
        self.failure = None;
        match data {
            ReadResult::Status(status) => {
                self.version = token;
                let reopen = self.reopen.take();
                if let Snapshot::Repo(repo) = &status {
                    self.expanded = reopen
                        .and_then(|path| repo.files.iter().position(|file| file.path == path));
                    let draft = &mut self.draft;
                    draft.selected = repo
                        .selectable()
                        .filter(|p| !draft.initialized || draft.selected.contains(*p))
                        .map(str::to_owned)
                        .collect();
                    draft.initialized = true;
                }
                self.status = Some(status);
                self.reset_list();
            }
            ReadResult::Branches(branches) => self.branches = Some(branches),
            ReadResult::Details(details) => {
                self.details = Some(details);
                self.reset_list();
            }
            ReadResult::Diff(diff) => self.diff = Some(diff),
            ReadResult::Failed => self.failure = Some(request),
        }
        if request == Request::Diff
            && let (Some(index), Some(list)) = (self.expanded, &self.list)
        {
            list.remeasure_items(index..index + 1);
        }
    }
}

enum ReadResult {
    Status(Snapshot),
    Branches(Branches),
    Details(Details),
    Diff(Diff),
    Failed,
}

impl ReadResult {
    fn decode(request: Request, result: Result<Value, String>) -> Self {
        let Ok(data) = result else {
            return Self::Failed;
        };
        match request {
            Request::Status => serde_json::from_value(data).map(Self::Status),
            Request::Branches => serde_json::from_value(data).map(Self::Branches),
            Request::Details => serde_json::from_value(data).map(Self::Details),
            Request::Diff => serde_json::from_value(data).map(Self::Diff),
            _ => return Self::Failed,
        }
        .unwrap_or(Self::Failed)
    }
}

impl Workbench {
    pub(crate) fn ensure_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project = &self.sessions[self.active].project;
        self.live_git.bind(self.active, project);
        if !self.services_ready() || project.is_empty() {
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
        if let Some((request, data)) = self.live_git.read() {
            self.send_git(request, data, cx);
        }
    }

    fn send_git(&mut self, request: Request, data: Value, cx: &mut Context<Self>) {
        if let Some(token) = self.send_service("git", self.active, data, cx) {
            self.live_git.pending = Some((token, request));
            self.live_git.failure = None;
        } else {
            self.live_git.pending = None;
            self.live_git.failure = Some(request);
            self.live_git.confirmation = None;
            if request.is_write() {
                self.notice(
                    self.theme.tr(
                        "Git is disconnected. Refresh and try again.",
                        "Git 服务已断开，请刷新后重试。",
                    ),
                    cx,
                );
            }
        }
    }

    pub(crate) fn confirm_git(&mut self, version: u32, cx: &mut Context<Self>) {
        if self.live_git.id != self.active
            || self.live_git.project != self.sessions[self.active].project
        {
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
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        if self.live_git.id != id || self.live_git.project != session.project {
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
        let Some(request) = self.live_git.accepts(id, &session.project, token) else {
            return;
        };
        if request.is_write() {
            let done = result.is_ok_and(|data| data["kind"] == "done");
            self.live_git.pending = None;
            self.live_git.confirmation = None;
            if done
                && request == Request::Commit
                && let Some(input) = &self.live_git.draft.input
            {
                input.update(cx, |state, cx| state.set_value("", window, cx));
            }
            self.live_git.page = Page::Changes;
            self.live_git.refresh();
            let t = self.theme;
            let message = match (request, done) {
                (Request::Commit, true) => t.tr("Changes committed", "已提交更改"),
                (Request::Commit, false) => t.tr(
                    "Commit failed. Review the changes and try again.",
                    "提交失败，请核对更改后重试。",
                ),
                (_, true) => t.tr("Branch switched", "已切换分支"),
                (_, false) => t.tr(
                    "Could not switch branches. Check your local changes.",
                    "无法切换分支，请检查本地更改。",
                ),
            };
            if id == self.active {
                self.notice(message, cx);
            }
            cx.notify();
            return;
        }
        let background = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let data = background
                .spawn(async move { ReadResult::decode(request, result) })
                .await;
            _ = this.update(cx, |this, cx| {
                if this
                    .sessions
                    .get(id)
                    .and_then(|s| this.live_git.accepts(id, &s.project, token))
                    == Some(request)
                {
                    this.live_git.apply(token, request, data);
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
        state.pending = Some((6, Request::Commit));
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
}
