use gpui::{Context, Window};

use super::ProjectInfo;
use crate::{
    Session, Workbench,
    git_live::{self, Repo, Request, Snapshot},
    host::live::Project,
    ui::Theme,
};

const MAX_LABEL_CHARS: usize = 120;

fn sanitize_label(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_LABEL_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn path_basename(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return None;
    }
    let last = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    sanitize_label(last)
}

fn operation_label(op: &str, t: Theme) -> &'static str {
    match op {
        "merge" => t.tr("Merging", "合并中"),
        "rebase" => t.tr("Rebasing", "变基中"),
        "cherry-pick" => t.tr("Cherry-picking", "拣选中"),
        "revert" => t.tr("Reverting", "还原中"),
        "bisect" => t.tr("Bisecting", "二分排查中"),
        _ => t.tr("Git operation in progress", "Git 操作进行中"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorktreeIssue {
    Creating,
    Setup,
    SetupFailed,
    Missing,
    Invalid,
}

impl WorktreeIssue {
    pub(super) fn from_state(state: &str, unreadable: bool) -> Self {
        if unreadable {
            return Self::Invalid;
        }
        match state {
            "creating" => Self::Creating,
            "setup" => Self::Setup,
            "setup-failed" => Self::SetupFailed,
            "missing" | "removed" | "gone" => Self::Missing,
            _ => Self::Invalid,
        }
    }

    pub(super) fn is_error(self) -> bool {
        matches!(self, Self::SetupFailed | Self::Missing | Self::Invalid)
    }

    pub(super) fn pill_label(self, t: Theme) -> &'static str {
        match self {
            Self::Creating => t.tr("Creating worktree…", "正在创建工作树…"),
            Self::Setup => t.tr("Setting up worktree…", "正在初始化工作树…"),
            Self::SetupFailed => t.tr("Worktree setup failed", "工作树初始化失败"),
            Self::Missing => t.tr("Worktree missing", "工作树已缺失"),
            Self::Invalid => t.tr("Worktree unavailable", "工作树不可用"),
        }
    }

    pub(super) fn detail(self, t: Theme) -> &'static str {
        match self {
            Self::Creating => t.tr(
                "Git stays paused until the isolated worktree is ready. It will not fall back to the main repository.",
                "独立工作树就绪前 Git 保持暂停，不会回退到主仓库。",
            ),
            Self::Setup => t.tr(
                "Waiting for worktree setup to finish. Git will not fall back to the main repository.",
                "工作树初始化完成前暂不读取 Git，不会回退到主仓库。",
            ),
            Self::SetupFailed => t.tr(
                "Worktree setup failed. Git stays blocked instead of falling back to the main repository.",
                "工作树初始化失败，为避免误读主仓库，Git 保持暂停。",
            ),
            Self::Missing => t.tr(
                "The bound worktree directory is missing or removed. Git will not fall back to the main repository.",
                "当前会话绑定的工作树目录已缺失或移除，Git 不会回退到主仓库。",
            ),
            Self::Invalid => t.tr(
                "The session worktree is not ready or its metadata is incomplete. Git will not fall back to the main repository.",
                "会话工作树尚未就绪或元数据不完整，Git 不会回退到主仓库。",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LiveWorkspace {
    NoProject,
    MainReady {
        folder: String,
    },
    FolderMissing {
        folder: String,
    },
    Unauthorized,
    WorktreeReady {
        folder: String,
        branch: String,
        inspectable: bool,
    },
    WorktreeUnavailable {
        issue: WorktreeIssue,
        branch: Option<String>,
        inspectable: bool,
    },
}

impl LiveWorkspace {
    pub(super) fn ready_folder(&self) -> Option<&str> {
        match self {
            Self::MainReady { folder } | Self::WorktreeReady { folder, .. } => {
                Some(folder.as_str())
            }
            Self::NoProject
            | Self::FolderMissing { .. }
            | Self::Unauthorized
            | Self::WorktreeUnavailable { .. } => None,
        }
    }

    pub(super) fn display_path(&self) -> Option<&str> {
        match self {
            Self::MainReady { folder }
            | Self::FolderMissing { folder }
            | Self::WorktreeReady { folder, .. } => Some(folder.as_str()),
            Self::NoProject | Self::Unauthorized | Self::WorktreeUnavailable { .. } => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LiveRepoSummary {
    pub(super) branch: Option<String>,
    pub(super) short_oid: Option<String>,
    pub(super) detached: bool,
    pub(super) ahead: usize,
    pub(super) behind: usize,
    pub(super) changed: usize,
    pub(super) conflicts: usize,
    pub(super) operation: Option<String>,
    pub(super) insertions: usize,
    pub(super) deletions: usize,
}

impl LiveRepoSummary {
    pub(super) fn from_repo(repo: &Repo) -> Self {
        let (ahead, behind) = repo
            .upstream
            .as_ref()
            .map_or((0, 0), |u| (u.ahead, u.behind));
        let short_oid = repo
            .oid
            .as_deref()
            .map(|oid| oid.chars().take(8).collect::<String>())
            .filter(|s| !s.is_empty());
        Self {
            branch: repo.branch.as_deref().and_then(sanitize_label),
            short_oid,
            detached: repo.detached,
            ahead,
            behind,
            changed: repo.files.len() + repo.omitted,
            conflicts: repo.conflicts,
            operation: repo.operation.as_deref().and_then(sanitize_label),
            insertions: repo.insertions,
            deletions: repo.deletions,
        }
    }

    pub(super) fn display_branch(&self, t: Theme) -> String {
        if self.detached {
            match self.short_oid.as_deref() {
                Some(oid) => format!("{} {oid}", t.tr("Detached HEAD", "HEAD 已分离")),
                None => t.tr("Detached HEAD", "HEAD 已分离").to_owned(),
            }
        } else {
            self.branch
                .clone()
                .unwrap_or_else(|| t.tr("No commits yet", "尚无提交").to_owned())
        }
    }

    pub(super) fn has_warning(&self) -> bool {
        self.conflicts > 0 || self.operation.is_some()
    }

    pub(super) fn summary_text(&self, t: Theme) -> String {
        let mut parts = Vec::new();
        if let Some(op) = self.operation.as_deref() {
            parts.push(operation_label(op, t).to_owned());
        }
        if self.conflicts > 0 {
            parts.push(if t.zh {
                format!("{} 个冲突", self.conflicts)
            } else if self.conflicts == 1 {
                "1 conflict".into()
            } else {
                format!("{} conflicts", self.conflicts)
            });
        } else {
            match (self.changed, t.zh) {
                (0, _) if self.operation.is_none() => {
                    parts.push(t.tr("Clean", "工作区干净").into());
                }
                (0, _) => {}
                (n, true) => parts.push(format!("{n} 处改动")),
                (1, false) => parts.push("1 change".into()),
                (n, false) => parts.push(format!("{n} changes")),
            }
        }
        if self.ahead > 0 {
            parts.push(format!("↑{}", self.ahead));
        }
        if self.behind > 0 {
            parts.push(format!("↓{}", self.behind));
        }
        if parts.is_empty() {
            t.tr("Clean", "工作区干净").into()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LiveGitState {
    Connecting,
    Disconnected,
    Archived,
    WorkspaceBlocked,
    Loading,
    BusyWriting,
    Error,
    Stale,
    NotARepo,
    DeferredOtherSession,
    Repo(LiveRepoSummary),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LiveProjectView {
    pub(super) project_name: Option<String>,
    pub(super) workspace: LiveWorkspace,
    pub(super) git: LiveGitState,
}

impl LiveProjectView {
    pub(super) fn ready_folder(&self) -> Option<&str> {
        self.workspace.ready_folder()
    }

    pub(super) fn display_path(&self) -> Option<&str> {
        self.workspace.display_path()
    }

    pub(super) fn is_worktree(&self) -> bool {
        matches!(
            self.workspace,
            LiveWorkspace::WorktreeReady { .. } | LiveWorkspace::WorktreeUnavailable { .. }
        )
    }

    pub(super) fn worktree_inspectable(&self) -> bool {
        matches!(
            self.workspace,
            LiveWorkspace::WorktreeReady {
                inspectable: true,
                ..
            } | LiveWorkspace::WorktreeUnavailable {
                inspectable: true,
                ..
            }
        )
    }

    pub(super) fn card_branch(&self, t: Theme) -> Option<String> {
        match &self.git {
            LiveGitState::Repo(repo) => Some(repo.display_branch(t)),
            LiveGitState::NotARepo => None,
            _ => match &self.workspace {
                LiveWorkspace::WorktreeReady { branch, .. } => sanitize_label(branch),
                _ => None,
            },
        }
    }

    pub(super) fn show_git_section(&self) -> bool {
        match &self.git {
            LiveGitState::Repo(_)
            | LiveGitState::Loading
            | LiveGitState::BusyWriting
            | LiveGitState::Error
            | LiveGitState::Stale
            | LiveGitState::DeferredOtherSession => true,
            LiveGitState::WorkspaceBlocked => {
                matches!(self.workspace, LiveWorkspace::WorktreeUnavailable { .. })
            }
            LiveGitState::NotARepo
            | LiveGitState::Connecting
            | LiveGitState::Disconnected
            | LiveGitState::Archived => false,
        }
    }

    pub(super) fn git_section_failed(&self) -> bool {
        match &self.git {
            LiveGitState::Error | LiveGitState::Stale => true,
            LiveGitState::Repo(repo) => repo.has_warning(),
            LiveGitState::WorkspaceBlocked => matches!(
                self.workspace,
                LiveWorkspace::WorktreeUnavailable { issue, .. } if issue.is_error()
            ),
            _ => false,
        }
    }

    pub(super) fn to_project_info(&self, t: Theme) -> ProjectInfo {
        let path = self.display_path().map(str::to_owned);
        match &self.git {
            LiveGitState::Repo(repo) => ProjectInfo {
                path,
                branch: Some(repo.display_branch(t)),
                ahead: repo.ahead,
                behind: repo.behind,
                changed: repo.changed,
                insertions: repo.insertions,
                deletions: repo.deletions,
            },
            _ => ProjectInfo {
                path,
                ..ProjectInfo::default()
            },
        }
    }
}

pub(super) fn resolve_project_name(
    session_project: &str,
    live_project: Option<&Project>,
) -> Option<String> {
    if let Some(project) = live_project {
        return sanitize_label(&project.name).or_else(|| path_basename(&project.path));
    }
    path_basename(session_project)
}

pub(super) fn resolve_workspace(
    session: &Session,
    live_project: Option<&Project>,
) -> LiveWorkspace {
    if let Some(wt) = &session.worktree {
        let inspectable = !wt.path.is_empty() && !wt.branch.is_empty();
        if let Some(folder) = session.workspace_folder() {
            return LiveWorkspace::WorktreeReady {
                folder: folder.to_owned(),
                branch: sanitize_label(&wt.branch).unwrap_or_default(),
                inspectable,
            };
        }
        return LiveWorkspace::WorktreeUnavailable {
            issue: WorktreeIssue::from_state(&wt.state, wt.is_unreadable()),
            branch: sanitize_label(&wt.branch),
            inspectable,
        };
    }
    let Some(folder) = session.workspace_folder() else {
        return LiveWorkspace::NoProject;
    };
    if live_project.is_some_and(|p| p.missing) {
        return LiveWorkspace::FolderMissing {
            folder: folder.to_owned(),
        };
    }
    if session.is_draft() && live_project.is_none() {
        return LiveWorkspace::Unauthorized;
    }
    LiveWorkspace::MainReady {
        folder: folder.to_owned(),
    }
}

pub(super) fn resolve_live_git_state(
    services_ready: bool,
    live_error: bool,
    archived: bool,
    workspace: &LiveWorkspace,
    id: usize,
    git: &git_live::State,
    other_protected: bool,
) -> LiveGitState {
    if !services_ready {
        return if live_error {
            LiveGitState::Disconnected
        } else {
            LiveGitState::Connecting
        };
    }
    if archived {
        return LiveGitState::Archived;
    }
    let Some(folder) = workspace.ready_folder() else {
        return LiveGitState::WorkspaceBlocked;
    };
    if git.matches_target(id, folder) {
        match &git.status {
            Some(Snapshot::Repo(repo)) => LiveGitState::Repo(LiveRepoSummary::from_repo(repo)),
            Some(Snapshot::Empty) => LiveGitState::NotARepo,
            Some(Snapshot::Stale) => LiveGitState::Stale,
            None if git.writing() => LiveGitState::BusyWriting,
            None if git.failure == Some(Request::Status) => LiveGitState::Error,
            None => LiveGitState::Loading,
        }
    } else if other_protected {
        LiveGitState::DeferredOtherSession
    } else {
        LiveGitState::Loading
    }
}

pub(super) fn should_query_live_git(
    services_ready: bool,
    archived: bool,
    workspace: &LiveWorkspace,
    id: usize,
    git: &git_live::State,
    other_protected: bool,
    last_attempt: Option<&(usize, String)>,
) -> bool {
    if !services_ready || archived || other_protected || git.writing() {
        return false;
    }
    let Some(folder) = workspace.ready_folder() else {
        return false;
    };
    if git.matches_target(id, folder)
        && (git.status.is_some()
            || git.pending_status()
            || git.failure.is_some()
            || git.dialog.is_some())
    {
        return false;
    }
    if last_attempt.is_some_and(|(prev_id, prev_folder)| *prev_id == id && prev_folder == folder) {
        return false;
    }
    true
}

impl Workbench {
    pub(super) fn sync_live_board_git(
        &mut self,
        active: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(live) = self.live.as_ref() else {
            self.board.live_project = None;
            self.board.git_query_key = None;
            return;
        };
        let services_ready = self.services_ready();
        let session = &self.sessions[active];
        let archived = session.archived;
        let live_project = live.project(&session.project);
        let workspace = resolve_workspace(session, live_project);

        if let Some(folder) = workspace.ready_folder() {
            if self.live_git.matches_target(active, folder) && self.live_git.status.is_some() {
                self.board.git_query_key = None;
            }
            let other_protected = self.live_git.has_protected_other_work(active, folder, cx);
            if should_query_live_git(
                services_ready,
                archived,
                &workspace,
                active,
                &self.live_git,
                other_protected,
                self.board.git_query_key.as_ref(),
            ) {
                self.board.git_query_key = Some((active, folder.to_owned()));
                self.ensure_git(window, cx);
            }
        } else {
            self.board.git_query_key = None;
        }

        let Some(live) = self.live.as_ref() else {
            self.board.live_project = None;
            self.board.git_query_key = None;
            return;
        };
        let session = &self.sessions[active];
        let live_project = live.project(&session.project);
        let workspace = resolve_workspace(session, live_project);
        let other_protected = workspace
            .ready_folder()
            .is_some_and(|folder| self.live_git.has_protected_other_work(active, folder, cx));
        let git = resolve_live_git_state(
            self.services_ready(),
            live.error.is_some(),
            session.archived,
            &workspace,
            active,
            &self.live_git,
            other_protected,
        );
        let view = LiveProjectView {
            project_name: resolve_project_name(&session.project, live_project),
            workspace,
            git,
        };
        self.board.project = view.to_project_info(self.theme);
        self.board.live_project = Some(view);
    }

    pub(super) fn refresh_live_board_git(
        &mut self,
        active: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active != active || self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(session) = self.sessions.get(active) else {
            return;
        };
        if session.archived {
            return;
        }
        let Some(workspace) = session.workspace_folder().map(str::to_owned) else {
            return;
        };
        if self
            .live_git
            .has_protected_other_work(active, &workspace, cx)
        {
            self.notice(
                self.theme.tr(
                    "Another session has active Git work. Open Git to switch.",
                    "另一会话有进行中的 Git 工作，请打开 Git 面板手动切换。",
                ),
                cx,
            );
            return;
        }
        self.board.git_query_key = None;
        if self.live_git.matches_target(active, &workspace) {
            if self.live_git.writing() || self.live_git.dialog.is_some() {
                return;
            }
            if self.live_git.failure.is_some() {
                self.live_git.retry_read();
            } else {
                self.live_git.refresh();
            }
        }
        self.board.git_query_key = Some((active, workspace));
        self.ensure_git(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::worktree::SessionWorktree;
    use crate::git_live::{GitDialog, Page};
    use serde_json::json;

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    fn test_project(path: &str, name: &str, missing: bool) -> Project {
        serde_json::from_value(json!({
            "path": path,
            "name": name,
            "missing": missing,
            "git": true,
            "handle": "proj-1"
        }))
        .expect("project")
    }

    fn test_repo(branch: Option<&str>, detached: bool, conflicts: usize) -> Repo {
        serde_json::from_value(json!({
            "branch": branch,
            "oid": "1234567890abcdef1234567890abcdef12345678",
            "detached": detached,
            "upstream": { "name": "origin/main", "ahead": 2, "behind": 1 },
            "operation": null,
            "conflicts": conflicts,
            "tracked": 1,
            "untracked": 1,
            "insertions": 14,
            "deletions": 3,
            "files": [
                { "path": "src/a.rs", "oldPath": null, "status": "modified", "insertions": 14, "deletions": 3 }
            ],
            "omitted": 1,
            "commits": []
        }))
        .expect("repo")
    }

    #[test]
    fn resolves_authorized_project_name_and_worktree_workspace_without_main_fallback() {
        let proj = test_project("/repo/main", "Kettu Core", false);
        let mut s = Session::new("/repo/main".into(), "Task", "ClaudeMark", Vec::new());

        assert_eq!(
            resolve_project_name(&s.project, Some(&proj)),
            Some("Kettu Core".into())
        );
        assert_eq!(
            resolve_project_name("/other/unregistered/app", None),
            Some("app".into())
        );

        // Ready worktree uses worktree cwd, never main project path.
        s.worktree = Some(SessionWorktree {
            branch: "feat/board-git".into(),
            path: "/repo/.worktrees/wt-1".into(),
            cwd: Some("/repo/.worktrees/wt-1/packages/ui".into()),
            base: "main".into(),
            state: "ready".into(),
        });
        let ws = resolve_workspace(&s, Some(&proj));
        assert_eq!(ws.ready_folder(), Some("/repo/.worktrees/wt-1/packages/ui"));
        assert_eq!(ws.display_path(), Some("/repo/.worktrees/wt-1/packages/ui"));

        // Unready worktree MUST NOT fall back to main project path or query Git.
        for (state, expected) in [
            ("creating", WorktreeIssue::Creating),
            ("setup", WorktreeIssue::Setup),
            ("setup-failed", WorktreeIssue::SetupFailed),
            ("missing", WorktreeIssue::Missing),
            ("removed", WorktreeIssue::Missing),
        ] {
            s.worktree = Some(SessionWorktree {
                branch: "feat/board-git".into(),
                path: "/repo/.worktrees/wt-1".into(),
                cwd: None,
                base: "main".into(),
                state: state.into(),
            });
            let ws = resolve_workspace(&s, Some(&proj));
            assert_eq!(ws.ready_folder(), None);
            assert_eq!(ws.display_path(), None);
            assert!(matches!(
                ws,
                LiveWorkspace::WorktreeUnavailable { issue, .. } if issue == expected
            ));
            let git = git_live::State::default();
            assert!(!should_query_live_git(
                true, false, &ws, 0, &git, false, None
            ));
            let state_view = resolve_live_git_state(true, false, false, &ws, 0, &git, false);
            assert_eq!(state_view, LiveGitState::WorkspaceBlocked);
        }
    }

    #[test]
    fn missing_folder_and_unauthorized_draft_never_query_git() {
        let missing_proj = test_project("/repo/gone", "Gone Repo", true);
        let s = Session::new("/repo/gone".into(), "Task", "ClaudeMark", Vec::new());
        let ws = resolve_workspace(&s, Some(&missing_proj));
        assert!(matches!(ws, LiveWorkspace::FolderMissing { .. }));
        assert_eq!(ws.ready_folder(), None);
        assert_eq!(ws.display_path(), Some("/repo/gone"));
        let git = git_live::State::default();
        assert!(!should_query_live_git(
            true, false, &ws, 0, &git, false, None
        ));

        // Draft session with unregistered project path is unauthorized.
        let draft = Session::new("/unknown/secret".into(), "Draft", "ClaudeMark", Vec::new());
        assert!(draft.is_draft());
        let ws_unauth = resolve_workspace(&draft, None);
        assert_eq!(ws_unauth, LiveWorkspace::Unauthorized);
        assert_eq!(ws_unauth.display_path(), None);
        assert!(!should_query_live_git(
            true, false, &ws_unauth, 0, &git, false, None
        ));
    }

    #[test]
    fn distinguishes_loading_error_stale_non_repo_deferred_and_repo_states() {
        let ws = LiveWorkspace::MainReady {
            folder: "/repo/a".into(),
        };
        let t = test_theme(false);
        let t_zh = test_theme(true);

        // Unbound -> Loading and eligible to query once; deduplicated on repeat.
        let git = git_live::State::default();
        assert_eq!(
            resolve_live_git_state(true, false, false, &ws, 1, &git, false),
            LiveGitState::Loading
        );
        assert!(should_query_live_git(
            true, false, &ws, 1, &git, false, None
        ));
        assert!(!should_query_live_git(
            true,
            false,
            &ws,
            1,
            &git,
            false,
            Some(&(1, "/repo/a".into()))
        ));

        // Protected work on another session -> DeferredOtherSession and never queries.
        assert_eq!(
            resolve_live_git_state(true, false, false, &ws, 1, &git, true),
            LiveGitState::DeferredOtherSession
        );
        assert!(!should_query_live_git(
            true, false, &ws, 1, &git, true, None
        ));

        // Repo summary & detached HEAD projection.
        let repo = LiveRepoSummary::from_repo(&test_repo(Some("feat/live"), false, 0));
        assert_eq!(repo.changed, 2);
        assert_eq!(repo.ahead, 2);
        assert_eq!(repo.behind, 1);
        assert_eq!(repo.display_branch(t), "feat/live");
        assert_eq!(repo.summary_text(t), "2 changes · ↑2 · ↓1");

        let detached = LiveRepoSummary::from_repo(&test_repo(None, true, 1));
        assert_eq!(detached.display_branch(t), "Detached HEAD 12345678");
        assert_eq!(detached.display_branch(t_zh), "HEAD 已分离 12345678");
        assert!(detached.has_warning());
        assert_eq!(detached.summary_text(t), "1 conflict · ↑2 · ↓1");
        assert_eq!(detached.summary_text(t_zh), "1 个冲突 · ↑2 · ↓1");

        // Non-repo hides Row::Git and never presents a clean repository.
        let non_repo = LiveProjectView {
            project_name: Some("Notes".into()),
            workspace: ws.clone(),
            git: LiveGitState::NotARepo,
        };
        assert!(!non_repo.show_git_section());
        assert!(non_repo.to_project_info(t).branch.is_none());

        // Error and Stale show Row::Git and flag section failure.
        let failed = LiveProjectView {
            project_name: Some("Repo".into()),
            workspace: ws.clone(),
            git: LiveGitState::Error,
        };
        assert!(failed.show_git_section());
        assert!(failed.git_section_failed());
        assert!(failed.to_project_info(t).branch.is_none());

        let stale = LiveProjectView {
            project_name: Some("Repo".into()),
            workspace: ws,
            git: LiveGitState::Stale,
        };
        assert!(stale.show_git_section());
        assert!(stale.git_section_failed());
    }

    #[test]
    fn protects_other_session_dialog_navigation_and_staging_state() {
        let mut git = git_live::State::default();
        assert!(!git.has_protected_other_state(1, "/repo/b"));

        // Simulate unbound state via dialog / page: empty workspace does not block session 1.
        git.page = Page::Graph;
        assert!(!git.has_protected_other_state(0, ""));
        git.dialog = Some(GitDialog::NewBranch);
        assert!(!git.has_protected_other_state(1, "/repo/b"));

        // An open dialog on the bound workspace suppresses board auto-queries and protects other sessions.
        let ws = LiveWorkspace::MainReady {
            folder: "/repo/a".into(),
        };
        assert!(should_query_live_git(
            true, false, &ws, 0, &git, false, None
        ));
        git.bind_for_board_test(0, "/repo/a");
        assert!(git.dialog.is_none());
        git.dialog = Some(GitDialog::NewBranch);
        assert!(!should_query_live_git(
            true, false, &ws, 0, &git, false, None
        ));
        assert!(git.has_protected_other_state(1, "/repo/b"));
    }
}
