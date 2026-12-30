use super::{
    Choice, Choices, ComposerMenu, MentionTarget, Workbench, active_slash_query, mentions,
};
use crate::{
    commands_live::{AgentState, LiveCommand, apply_slash_draft, filter_commands},
    files_live::{Failure, Matches, State},
    host::live::Project,
    session_controls::PreparedPhase,
    ui::Theme,
};
use gpui::{Context, SharedString, Window};
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Feedback {
    SelectProject,
    Unavailable,
    Connecting,
    Disconnected,
    Loading,
    Failed(Failure),
    FolderMissing,
    Truncated,
    More,
    CommandsConnecting,
    CommandsDisconnected,
    CommandsLoading,
    CommandsFailed,
    CommandsSelectAgent,
    CommandsArchived,
    CommandsAgentFailed,
    CommandsEmpty,
}

impl Feedback {
    pub(super) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::SelectProject => t.tr(
                "Choose a project to mention its files.",
                "请先选择要提及文件的项目。",
            ),
            Self::Unavailable => t.tr("This project is unavailable.", "此项目当前不可用。"),
            Self::Connecting => t.tr(
                "Waiting for the local file service…",
                "正在等待本机文件服务连接…",
            ),
            Self::Disconnected => t.tr("The file service is unavailable.", "文件服务当前不可用。"),
            Self::Loading => t.tr("Loading files…", "正在加载文件…"),
            Self::Failed(Failure::Restricted) => t.tr(
                "File access is restricted. Click or press Enter to retry.",
                "文件访问受限。点击或按回车键重试。",
            ),
            Self::Failed(_) => t.tr(
                "Couldn’t load files. Click or press Enter to retry.",
                "无法加载文件。点击或按回车键重试。",
            ),
            Self::FolderMissing => {
                t.tr("This folder is no longer available.", "此文件夹已不可用。")
            }
            Self::Truncated => t.tr("Some files were omitted.", "部分文件未列出。"),
            Self::More => t.tr(
                "Type more to narrow the results.",
                "继续输入以缩小匹配范围。",
            ),
            Self::CommandsConnecting => t.tr(
                "Waiting for the local command service…",
                "正在等待本机命令服务连接…",
            ),
            Self::CommandsDisconnected => t.tr(
                "The command service is unavailable.",
                "命令服务当前不可用。",
            ),
            Self::CommandsLoading => t.tr("Loading commands…", "正在加载命令…"),
            Self::CommandsFailed => t.tr(
                "Couldn’t load commands. Click or press Enter to retry.",
                "无法加载命令。点击或按回车键重试。",
            ),
            Self::CommandsSelectAgent => t.tr(
                "Choose an agent to load its commands.",
                "请选择智能体以加载命令。",
            ),
            Self::CommandsArchived => t.tr(
                "Archived session: showing Oinas commands only.",
                "已归档会话：仅显示 Oinas 命令。",
            ),
            Self::CommandsAgentFailed => t.tr(
                "Couldn’t load agent commands. Click to retry.",
                "无法加载智能体命令。点击重试。",
            ),
            Self::CommandsEmpty => t.tr(
                "No commands available for this session.",
                "当前会话没有可用命令。",
            ),
        }
    }

    pub(super) fn partial(self) -> bool {
        matches!(
            self,
            Self::Truncated | Self::More | Self::CommandsArchived | Self::CommandsAgentFailed
        )
    }

    pub(super) fn retryable(self) -> bool {
        matches!(
            self,
            Self::Failed(_) | Self::CommandsFailed | Self::CommandsAgentFailed
        )
    }

    pub(super) fn error(self) -> bool {
        matches!(
            self,
            Self::Failed(_)
                | Self::Unavailable
                | Self::Disconnected
                | Self::CommandsDisconnected
                | Self::CommandsFailed
                | Self::CommandsAgentFailed
        )
    }

    pub(super) fn blocks_submit(self) -> bool {
        matches!(
            self,
            Self::Connecting
                | Self::Loading
                | Self::Failed(_)
                | Self::FolderMissing
                | Self::CommandsConnecting
                | Self::CommandsLoading
                | Self::CommandsFailed
        )
    }
}

struct MentionLookup<'a> {
    session: usize,
    project: &'a str,
    workspace_root: &'a str,
    query: &'a str,
    browse_folder: Option<&'a str>,
}

impl MentionTarget {
    fn current(&self, session: usize, project: &str, workspace_root: &str) -> bool {
        self.session == session && self.project == project && self.workspace_root == workspace_root
    }

    #[cfg(test)]
    fn files<'a>(
        &self,
        state: &'a State,
        session: usize,
        project: &str,
        workspace_root: &str,
        query: &str,
    ) -> Result<&'a Matches, Feedback> {
        self.files_in_folder(
            state,
            MentionLookup {
                session,
                project,
                workspace_root,
                query,
                browse_folder: None,
            },
        )
    }

    fn files_in_folder<'a>(
        &self,
        state: &'a State,
        lookup: MentionLookup<'_>,
    ) -> Result<&'a Matches, Feedback> {
        if !self.current(lookup.session, lookup.project, lookup.workspace_root) {
            return Err(Feedback::Loading);
        }
        state
            .projects
            .get(&self.workspace)
            .ok_or(Feedback::Loading)?
            .mentions_in_folder(lookup.query, lookup.browse_folder, self.access_fingerprint)
            .map_err(Feedback::Failed)?
            .ok_or(Feedback::Loading)
    }
}

impl Workbench {
    fn mention_project(&self) -> Result<(&Project, &str), Feedback> {
        let live = self.live.as_ref().ok_or(Feedback::Unavailable)?;
        let session = self
            .sessions
            .get(self.active)
            .ok_or(Feedback::Unavailable)?;
        if session.archived {
            return Err(Feedback::Unavailable);
        }
        let project = session.project.as_str();
        if project.is_empty() {
            return Err(Feedback::SelectProject);
        }
        // Panes::ensure_project trims keys. Never let it alias a different root.
        if project.trim() != project {
            return Err(Feedback::Unavailable);
        }
        if live.error.is_some() || self.host.as_ref().is_some_and(|h| h.disconnected()) {
            return Err(Feedback::Disconnected);
        }
        if !self.services_ready() {
            return Err(Feedback::Connecting);
        }
        let found = live
            .projects
            .iter()
            .find(|p| !p.missing && p.path == project)
            .ok_or(Feedback::Unavailable)?;
        let workspace_root = session.workspace_folder().ok_or(Feedback::Unavailable)?;
        if workspace_root.trim() != workspace_root {
            return Err(Feedback::Unavailable);
        }
        Ok((found, workspace_root))
    }

    pub(in crate::composer) fn prepare_live_mentions(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(query) = self.active_mention_query_at_caret(cx) {
            let browse = self.active_mention_browse_folder(cx);
            self.prepare_mention_list(&query, browse.as_deref(), false, window, cx);
        }
    }

    pub(super) fn retry_live_mentions(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(query) = self.active_mention_query_at_caret(cx) {
            let browse = self.active_mention_browse_folder(cx);
            self.prepare_mention_list(&query, browse.as_deref(), true, window, cx);
            cx.notify();
        }
    }

    pub(super) fn prepare_mention_list(
        &mut self,
        query: &str,
        browse_folder: Option<&str>,
        retry: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer.open_menu != Some(ComposerMenu::Mention)
            || !self.composer.editor_focused(window, cx)
            || !self.inline_open(cx)
        {
            return;
        }
        let Ok((project, workspace_root)) = self.mention_project() else {
            self.composer.mention_target = None;
            self.composer.clear_mention_browse();
            return;
        };
        let id = self.active;
        let project_path = project.path.clone();
        let workspace_root = workspace_root.to_owned();
        let accessed =
            mentions::session_accessed_paths(&self.sessions[id].messages, &workspace_root);
        let access_fingerprint = mentions::access_fingerprint(&accessed);
        let current = self
            .composer
            .mention_target
            .as_ref()
            .filter(|target| target.current(id, &project_path, &workspace_root));
        let index = if let Some(target) = current {
            target.workspace
        } else {
            if retry {
                return;
            }
            let workspace = self.panes.ensure_project(&workspace_root);
            self.composer.mention_target = Some(MentionTarget {
                session: id,
                project: project_path,
                workspace_root: workspace_root.clone(),
                workspace,
                access_fingerprint,
            });
            self.composer.clear_mention_browse();
            self.composer.highlight.reset();
            workspace
        };
        if let Some(target) = self.composer.mention_target.as_mut() {
            target.access_fingerprint = access_fingerprint;
        }
        let ws = self.live_files.projects.entry(index).or_default();
        if retry && ws.tree_error.is_none() {
            return;
        }
        let load = ws.needs_mention_list(
            &workspace_root,
            |owner| {
                self.sessions
                    .get(owner)
                    .and_then(|s| s.workspace_folder())
                    .is_some_and(|root| root == workspace_root)
            },
            retry,
        );
        if load {
            // The existing Files receiver checks the session, workspace folder and
            // token before installing a tree. The typed query never leaves the editor.
            let token = self.send_service(
                "files",
                id,
                json!({"action":"list","project":workspace_root}),
                cx,
            );
            self.live_files
                .projects
                .entry(index)
                .or_default()
                .start_mention_list(id, workspace_root, token);
        } else if ws.prepare_mentions_in_folder(query, browse_folder, &accessed, access_fingerprint)
        {
            self.apply_mention_restore_or_reset(cx);
        }
    }

    pub(super) fn live_mention_choices(&self, query: &str, browse_folder: Option<&str>) -> Choices {
        let result = self
            .mention_project()
            .and_then(|(project, workspace_root)| {
                let matches = self
                    .composer
                    .mention_target
                    .as_ref()
                    .ok_or(Feedback::Loading)?
                    .files_in_folder(
                        &self.live_files,
                        MentionLookup {
                            session: self.active,
                            project: &project.path,
                            workspace_root,
                            query,
                            browse_folder,
                        },
                    )?;
                Ok((project, matches))
            });
        match result {
            Err(feedback) => Choices {
                feedback: Some(feedback),
                ..Choices::default()
            },
            Ok((_, matches)) if matches.folder_missing => Choices {
                rows: Vec::new(),
                feedback: Some(Feedback::FolderMissing),
            },
            Ok((project, matches)) => {
                let scope = SharedString::from(project.name.clone());
                Choices {
                    rows: matches
                        .items
                        .iter()
                        .map(|item| Choice::File {
                            path: item.path.clone(),
                            scope: scope.clone(),
                            folder: item.folder,
                            accessed: item.accessed,
                        })
                        .collect(),
                    feedback: if matches.truncated {
                        Some(Feedback::Truncated)
                    } else {
                        matches.more.then_some(Feedback::More)
                    },
                }
            }
        }
    }

    pub(in crate::composer) fn prepare_live_commands(
        &mut self,
        retry: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || self.composer.open_menu != Some(ComposerMenu::Slash)
            || !self.composer.editor_focused(window, cx)
            || !self.inline_open(cx)
        {
            return;
        }
        if active_slash_query(&self.composer.value(cx)).is_none() {
            return;
        }
        if self.live.as_ref().is_none_or(|live| live.error.is_some())
            || self.host.as_ref().is_some_and(|h| h.disconnected())
            || !self.services_ready()
        {
            return;
        }
        self.request_live_commands(self.active, retry, cx);
    }

    pub(super) fn retry_live_commands(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.prepare_live_commands(true, window, cx);
        cx.notify();
    }

    pub(super) fn live_slash_choices(&self, query: &str) -> Choices {
        let Some(live) = self.live.as_ref() else {
            return Choices::default();
        };
        if live.error.is_some() || self.host.as_ref().is_some_and(|h| h.disconnected()) {
            return Choices {
                feedback: Some(Feedback::CommandsDisconnected),
                ..Choices::default()
            };
        }
        if !self.services_ready() {
            return Choices {
                feedback: Some(Feedback::CommandsConnecting),
                ..Choices::default()
            };
        }
        let Some(key) = self.live_commands_row_key(self.active) else {
            return Choices {
                feedback: Some(Feedback::CommandsDisconnected),
                ..Choices::default()
            };
        };
        let Some(row) = self.live_commands.row_for(self.active, &key) else {
            return Choices {
                feedback: Some(Feedback::CommandsLoading),
                ..Choices::default()
            };
        };
        if row.error.is_some() {
            return Choices {
                feedback: Some(Feedback::CommandsFailed),
                ..Choices::default()
            };
        }
        if !row.loaded {
            return Choices {
                feedback: Some(Feedback::CommandsLoading),
                ..Choices::default()
            };
        }

        let merged = super::super::builtin_commands::merge_with_builtins(
            &row.commands,
            self.builtin_command_caps(self.active),
            self.theme,
        );
        let rows: Vec<_> = filter_commands(&merged, query)
            .into_iter()
            .map(Choice::LiveSlash)
            .collect();
        let feedback = match row.agent_state {
            AgentState::Draft | AgentState::Failed if self.sessions[self.active].is_draft() => {
                let phase = self.draft_preparation(self.active);
                if row.agent_state == AgentState::Failed
                    || matches!(phase, Some(PreparedPhase::Failed { .. }))
                {
                    Some(if rows.is_empty() {
                        Feedback::CommandsFailed
                    } else {
                        Feedback::CommandsAgentFailed
                    })
                } else if !rows.is_empty() {
                    None
                } else if phase.is_some()
                    || matches!(
                        self.live_reason(self.active),
                        Some("checking" | "detecting")
                    )
                {
                    Some(Feedback::CommandsLoading)
                } else {
                    Some(Feedback::CommandsSelectAgent)
                }
            }
            AgentState::Failed => Some(Feedback::CommandsAgentFailed),
            AgentState::Draft => None,
            AgentState::Archived => Some(Feedback::CommandsArchived),
            AgentState::Loaded if merged.is_empty() && query.is_empty() => {
                Some(Feedback::CommandsEmpty)
            }
            AgentState::Loaded => None,
        };
        Choices { rows, feedback }
    }

    pub(super) fn apply_live_slash_choice(
        &mut self,
        chosen: &LiveCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.live.is_none() {
            return false;
        }
        let text = self.composer.value(cx);
        let row_commands = self
            .live_commands_row_key(self.active)
            .and_then(|key| self.live_commands.row_for(self.active, &key))
            .map(|row| row.commands.as_slice())
            .unwrap_or(&[]);
        let all_commands = super::super::builtin_commands::merge_with_builtins(
            row_commands,
            self.builtin_command_caps(self.active),
            self.theme,
        );
        let Some(updated) = apply_slash_draft(&text, chosen, &all_commands) else {
            return false;
        };
        // Fill the real draft only; preserve attachments and never auto-send.
        self.composer.set_value(updated, window, cx);
        self.composer.focus(window, cx);
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files_live::Tree;

    #[test]
    fn a_file_choice_belongs_to_the_active_session_project_and_query() {
        let target = MentionTarget {
            session: 4,
            project: "/one".into(),
            workspace_root: "/one".into(),
            workspace: 2,
            access_fingerprint: 0,
        };
        let mut state = State::default();
        let ws = state.projects.entry(2).or_default();
        ws.tree = Some(
            Tree::parse(
                json!({
                    "paths": ["src/one.rs"], "folders": [], "ignored": [], "ignoredFolders": [],
                    "externalSymlinks": [], "truncated": false
                }),
                None,
            )
            .unwrap(),
        );
        assert!(ws.prepare_mentions("src"));
        let matched = target.files(&state, 4, "/one", "/one", "src").unwrap();
        let matched_paths: Vec<&str> = matched.paths.iter().map(|p| p.as_ref()).collect();
        assert_eq!(matched_paths, ["src", "src/one.rs"]);
        assert_eq!(matched.items.len(), 2);
        assert_eq!(matched.items[0].path, "src");
        assert!(matched.items[0].folder);
        assert!(!matched.items[0].accessed);
        assert_eq!(matched.items[1].path, "src/one.rs");
        assert!(!matched.items[1].folder);
        assert!(!matched.items[1].accessed);
        for (session, project, workspace_root, query) in [
            (5, "/one", "/one", "src"),
            (4, "/two", "/one", "src"),
            (4, "/one", "/one-wt", "src"),
            (4, "/one", "/one", "two"),
        ] {
            assert!(matches!(
                target.files(&state, session, project, workspace_root, query),
                Err(Feedback::Loading)
            ));
        }
        let ws = state.projects.get_mut(&2).unwrap();
        assert!(ws.prepare_mentions("src/one"));
        let file_only = target.files(&state, 4, "/one", "/one", "src/one").unwrap();
        let file_only_paths: Vec<&str> = file_only.paths.iter().map(|p| p.as_ref()).collect();
        assert_eq!(file_only_paths, ["src/one.rs"]);
        assert_eq!(file_only.items.len(), 1);
        assert_eq!(file_only.items[0].path, "src/one.rs");
        assert!(!file_only.items[0].folder);
        assert!(matches!(
            target.files(&state, 4, "/one", "/one", "src"),
            Err(Feedback::Loading)
        ));
        let ws = state.projects.get_mut(&2).unwrap();
        ws.refresh = true;
        assert!(matches!(
            target.files(&state, 4, "/one", "/one", "src/one"),
            Err(Feedback::Loading)
        ));
        let ws = state.projects.get_mut(&2).unwrap();
        ws.reset_tree();
        ws.tree_error = Some(Failure::Restricted);
        assert!(matches!(
            target.files(&state, 4, "/one", "/one", "src/one"),
            Err(Feedback::Failed(Failure::Restricted))
        ));
    }

    #[test]
    fn folder_browse_lookup_isolates_folder_and_reports_missing_folder() {
        let target = MentionTarget {
            session: 2,
            project: "/repo".into(),
            workspace_root: "/repo/wt".into(),
            workspace: 1,
            access_fingerprint: 0,
        };
        let mut state = State::default();
        let ws = state.projects.entry(1).or_default();
        ws.tree = Some(
            Tree::parse(
                json!({
                    "paths": ["src/a.rs", "src/sub/b.rs"], "folders": ["empty"],
                    "ignored": [], "ignoredFolders": ["cache"], "externalSymlinks": [],
                    "truncated": false
                }),
                None,
            )
            .unwrap(),
        );
        assert!(ws.prepare_mentions_in_folder("", Some("src"), &[], 0));
        let in_src = target
            .files_in_folder(
                &state,
                MentionLookup {
                    session: 2,
                    project: "/repo",
                    workspace_root: "/repo/wt",
                    query: "",
                    browse_folder: Some("src"),
                },
            )
            .unwrap();
        let in_src_paths: Vec<&str> = in_src.paths.iter().map(|p| p.as_ref()).collect();
        assert_eq!(in_src_paths, ["src/sub", "src/a.rs"]);
        assert!(!in_src.folder_missing);
        // Requesting root or another folder does not reuse `src`'s cached rows.
        assert!(matches!(
            target.files_in_folder(
                &state,
                MentionLookup {
                    session: 2,
                    project: "/repo",
                    workspace_root: "/repo/wt",
                    query: "",
                    browse_folder: None,
                },
            ),
            Err(Feedback::Loading)
        ));
        // Removed or ignored folder marks `folder_missing` cleanly.
        let ws = state.projects.get_mut(&1).unwrap();
        assert!(ws.prepare_mentions_in_folder("", Some("cache"), &[], 0));
        let missing = target
            .files_in_folder(
                &state,
                MentionLookup {
                    session: 2,
                    project: "/repo",
                    workspace_root: "/repo/wt",
                    query: "",
                    browse_folder: Some("cache"),
                },
            )
            .unwrap();
        assert!(missing.folder_missing);
        assert!(missing.items.is_empty());
        assert!(Feedback::FolderMissing.blocks_submit());
    }

    #[test]
    fn enter_cannot_submit_an_unfinished_file_lookup_or_a_retry() {
        for feedback in [
            Feedback::Connecting,
            Feedback::Loading,
            Feedback::Failed(Failure::Failed),
        ] {
            assert!(feedback.blocks_submit());
        }
        assert!(!Feedback::Loading.retryable());
        assert!(Feedback::Failed(Failure::Disconnected).retryable());
        assert!(!Feedback::Truncated.blocks_submit());
    }

    #[test]
    fn live_command_feedback_distinguishes_blocking_errors_from_capability_notes() {
        for feedback in [
            Feedback::CommandsConnecting,
            Feedback::CommandsLoading,
            Feedback::CommandsFailed,
        ] {
            assert!(feedback.blocks_submit());
        }
        assert!(Feedback::CommandsFailed.retryable());
        assert!(Feedback::CommandsAgentFailed.retryable());
        assert!(!Feedback::CommandsAgentFailed.blocks_submit());
        assert!(Feedback::CommandsAgentFailed.partial());
        assert!(!Feedback::CommandsSelectAgent.partial());
        assert!(!Feedback::CommandsSelectAgent.blocks_submit());
        assert!(!Feedback::CommandsEmpty.blocks_submit());
        assert!(!Feedback::CommandsEmpty.partial());
    }
}
