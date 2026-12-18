use super::{Choice, Choices, ComposerMenu, MentionTarget, Workbench, active_mention_query};
use crate::{
    files_live::{Failure, Matches, State},
    host::live::Project,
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
    Truncated,
    More,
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
            Self::Truncated => t.tr("Some files were omitted.", "部分文件未列出。"),
            Self::More => t.tr(
                "Type more to narrow the results.",
                "继续输入以缩小匹配范围。",
            ),
        }
    }

    pub(super) fn partial(self) -> bool {
        matches!(self, Self::Truncated | Self::More)
    }

    pub(super) fn retryable(self) -> bool {
        matches!(self, Self::Failed(_))
    }

    pub(super) fn error(self) -> bool {
        matches!(
            self,
            Self::Failed(_) | Self::Unavailable | Self::Disconnected
        )
    }

    pub(super) fn blocks_submit(self) -> bool {
        matches!(self, Self::Connecting | Self::Loading | Self::Failed(_))
    }
}

impl MentionTarget {
    fn current(&self, session: usize, project: &str) -> bool {
        self.session == session && self.project == project
    }

    fn files<'a>(
        &self,
        state: &'a State,
        session: usize,
        project: &str,
        query: &str,
    ) -> Result<&'a Matches, Feedback> {
        if !self.current(session, project) {
            return Err(Feedback::Loading);
        }
        state
            .projects
            .get(&self.workspace)
            .ok_or(Feedback::Loading)?
            .mentions(query)
            .map_err(Feedback::Failed)?
            .ok_or(Feedback::Loading)
    }
}

impl Workbench {
    fn mention_project(&self) -> Result<&Project, Feedback> {
        let live = self.live.as_ref().ok_or(Feedback::Unavailable)?;
        let session = self
            .sessions
            .get(self.active)
            .ok_or(Feedback::Unavailable)?;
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
        live.projects
            .iter()
            .find(|p| !p.missing && p.path == project)
            .ok_or(Feedback::Unavailable)
    }

    pub(in crate::composer) fn prepare_live_mentions(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((_, query)) = active_mention_query(&self.composer.value(cx)) {
            self.prepare_mention_list(query, false, window, cx);
        }
    }

    pub(super) fn retry_live_mentions(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some((_, query)) = active_mention_query(&self.composer.value(cx)) {
            self.prepare_mention_list(query, true, window, cx);
            cx.notify();
        }
    }

    pub(super) fn prepare_mention_list(
        &mut self,
        query: &str,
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
        let Ok(project) = self.mention_project() else {
            self.composer.mention_target = None;
            return;
        };
        let id = self.active;
        let current = self
            .composer
            .mention_target
            .as_ref()
            .filter(|target| target.current(id, &project.path));
        let index = if let Some(target) = current {
            target.workspace
        } else {
            if retry {
                return;
            }
            let project = project.path.clone();
            let workspace = self.panes.ensure_project(&project);
            self.composer.mention_target = Some(MentionTarget {
                session: id,
                project,
                workspace,
            });
            self.composer.highlight.reset();
            workspace
        };
        let ws = self.live_files.projects.entry(index).or_default();
        if retry && ws.tree_error.is_none() {
            return;
        }
        let project = &self.sessions[id].project;
        let load = ws.needs_mention_list(
            project,
            |owner| {
                self.sessions
                    .get(owner)
                    .is_some_and(|s| s.project == *project)
            },
            retry,
        );
        if load {
            // The existing Files receiver checks the session, project and token
            // before installing a tree. The typed query never leaves the editor.
            let project = project.clone();
            let token =
                self.send_service("files", id, json!({"action":"list","project":project}), cx);
            self.live_files
                .projects
                .entry(index)
                .or_default()
                .start_mention_list(id, project, token);
        } else if ws.prepare_mentions(query) {
            self.composer.highlight.reset();
        }
    }

    pub(super) fn live_mention_choices(&self, query: &str) -> Choices {
        let result = self.mention_project().and_then(|project| {
            let matches = self
                .composer
                .mention_target
                .as_ref()
                .ok_or(Feedback::Loading)?
                .files(&self.live_files, self.active, &project.path, query)?;
            Ok((project, matches))
        });
        match result {
            Err(feedback) => Choices {
                feedback: Some(feedback),
                ..Choices::default()
            },
            Ok((project, matches)) => {
                let scope = SharedString::from(project.name.clone());
                Choices {
                    rows: matches
                        .paths
                        .iter()
                        .map(|path| Choice::File {
                            path: path.clone(),
                            scope: scope.clone(),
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
            workspace: 2,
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
        assert_eq!(
            target.files(&state, 4, "/one", "src").unwrap().paths[0],
            "src/one.rs"
        );
        for (session, project, query) in
            [(5, "/one", "src"), (4, "/two", "src"), (4, "/one", "two")]
        {
            assert!(matches!(
                target.files(&state, session, project, query),
                Err(Feedback::Loading)
            ));
        }
        let ws = state.projects.get_mut(&2).unwrap();
        ws.refresh = true;
        assert!(matches!(
            target.files(&state, 4, "/one", "src"),
            Err(Feedback::Loading)
        ));
        let ws = state.projects.get_mut(&2).unwrap();
        ws.reset_tree();
        ws.tree_error = Some(Failure::Restricted);
        assert!(matches!(
            target.files(&state, 4, "/one", "src"),
            Err(Feedback::Failed(Failure::Restricted))
        ));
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
}
