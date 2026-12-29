use crate::{
    Session, Theme, Workbench,
    composer::Submission,
    files_live::Document,
    settings::{InputCommit, Settings},
};
use gpui::{App, Context, PromptButton, PromptLevel, Window};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Warning {
    Unsaved,
    Writing,
    UnsavedSettings,
    Running,
    Draft,
}

fn warning(
    dirty: bool,
    writing: bool,
    unsaved_settings: bool,
    running: bool,
    draft: bool,
    confirm: bool,
) -> Option<Warning> {
    if dirty {
        Some(Warning::Unsaved)
    } else if writing {
        Some(Warning::Writing)
    } else if unsaved_settings {
        Some(Warning::UnsavedSettings)
    } else if running && confirm {
        Some(Warning::Running)
    } else if draft {
        Some(Warning::Draft)
    } else {
        None
    }
}

fn detail(reason: Warning, t: Theme) -> &'static str {
    match reason {
        Warning::Unsaved => t.tr(
            "Unsaved file changes will be lost. Return to the editor to save them.",
            "关闭后将丢失未保存的文件修改。可返回编辑器保存。",
        ),
        Warning::Writing => t.tr(
            "A write is still in progress. Quitting now may interrupt it.",
            "仍在写入数据，现在退出可能中断操作。",
        ),
        Warning::UnsavedSettings => t.tr(
            "Unsaved settings changes will be lost. Finish or apply them in Settings before quitting.",
            "关闭后将丢失尚未保存的设置修改。可先在设置中完成或应用后再退出。",
        ),
        Warning::Running => t.tr(
            "An agent or terminal command is still running. Quitting may interrupt it.",
            "智能体或终端命令仍在运行，退出可能中断任务。",
        ),
        Warning::Draft => t.tr(
            "Unsent drafts, stashed prompts, attachments or side chat drafts will be lost.",
            "关闭后将丢失未发送的草稿、暂存内容、附件或侧聊草稿。",
        ),
    }
}

fn remote_detail(reason: Warning, t: Theme) -> &'static str {
    match reason {
        Warning::Unsaved => t.tr(
            "Unsaved remote file changes will be lost. Return to the editor to save them.",
            "关闭此远端窗口后将丢失未保存的文件修改。可返回编辑器保存。",
        ),
        Warning::Writing => t.tr(
            "A remote write is still in progress. Closing this window now may interrupt it.",
            "远端仍在写入数据，现在关闭此窗口可能中断操作。",
        ),
        Warning::UnsavedSettings => t.tr(
            "Unsaved changes in this remote window will be lost.",
            "关闭此远端窗口后将丢失未保存的修改。",
        ),
        Warning::Running => t.tr(
            "A remote agent is still running. Closing this window will disconnect your view of it.",
            "远端智能体仍在运行，关闭此窗口将断开当前视图连接。",
        ),
        Warning::Draft => t.tr(
            "Unsent drafts, stashed prompts or side chat drafts in this remote window will be lost.",
            "关闭此远端窗口后将丢失未发送的草稿、暂存内容或侧聊草稿。",
        ),
    }
}

fn close_prompt_copy(
    remote: bool,
    reason: Warning,
    t: Theme,
) -> (&'static str, &'static str, &'static str) {
    if remote {
        (
            t.tr("Close remote window?", "关闭远端窗口？"),
            remote_detail(reason, t),
            t.tr("Close", "关闭"),
        )
    } else {
        (
            t.tr("Quit Kettu?", "退出 Kettu？"),
            detail(reason, t),
            t.tr("Quit", "退出"),
        )
    }
}

fn has_unsent_settings_delta(state: &super::State, settings: &Settings) -> bool {
    state
        .baseline
        .as_ref()
        .is_some_and(|previous| super::delta(previous, &super::capture(settings)).is_some())
}

fn settings_write_in_flight(state: &super::State) -> bool {
    state.desktop.login_write_pending()
        || state.pending.as_ref().is_some_and(|p| p.sent.is_some())
        || state.system.network.iter().any(|net| net.pending.is_some())
        || state.remembering.is_some()
        || state.remembering_project.is_some()
}

fn evaluate_settings_close(
    state: &super::State,
    settings: &Settings,
    flushed: InputCommit,
    had_unsent_delta: bool,
) -> (bool, bool) {
    let writing = settings_write_in_flight(state);
    let unsaved = flushed.uncommitted
        || (!writing && (had_unsent_delta || has_unsent_settings_delta(state, settings)));
    (writing, unsaved)
}

fn has_text(text: &str) -> bool {
    !text.trim().is_empty()
}

fn has_session_unsent_draft(
    sessions: &[Session],
    active: usize,
    active_text: bool,
    has_composer_draft: impl Fn(usize) -> bool,
) -> bool {
    sessions.iter().enumerate().any(|(id, session)| {
        if !session.session_available() {
            return false;
        }
        let text = if id == active {
            active_text
        } else {
            has_text(&session.draft)
        };
        text || has_composer_draft(id)
            || session.stash.has_unsent_draft()
            || session.queue.pending.values().any(Submission::has_content)
            || session.queue.editing.values().any(Submission::has_content)
            || session.side_chat.has_pending_draft()
    })
}

impl Workbench {
    fn has_unsent_draft(&self, cx: &App) -> bool {
        let active_text = self.composer.has_active_text_draft(cx);
        has_session_unsent_draft(&self.sessions, self.active, active_text, |id| {
            self.composer.has_session_draft(self.active, id)
        }) || self.channels.has_unsent_draft(cx, |id| {
            self.sessions
                .get(id)
                .is_some_and(Session::session_available)
        }) || self.composer.has_new_session_stash()
            || self.live_tasks.has_unsent_draft(cx)
    }

    pub(crate) fn can_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.live_settings.close_prompt {
            return false;
        }
        if self.background_on_close() {
            self.clear_quit_hint();
            self.commit_live_settings_inputs(window, cx);
            self.sync_live_settings(cx);
            self.flush_all_live_drafts(cx);
            self.window_bounds.flush_on_close(window, cx);
            self.move_to_background(window);
            return false;
        }
        self.can_quit_window(window, cx)
    }

    pub(crate) fn can_quit_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.check_window_exit(None, window, cx)
    }

    pub(super) fn restart_with_exit_guard(
        &mut self,
        debug: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_some()
            && !self.is_remote_workspace()
            && self.check_window_exit(Some(debug), window, cx)
        {
            self.prepare_local_restart(debug, cx);
        }
    }

    fn check_window_exit(
        &mut self,
        restart: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let t = self.theme;
        let remote = self.is_remote_workspace();
        self.check_window_exit_with(restart, window, cx, |window, cx, reason| {
            let (title, detail, confirm) = close_prompt_copy(remote, reason, t);
            let (title, confirm) = if restart.is_some() {
                (
                    t.tr("Restart Kettu?", "重启 Kettu？"),
                    t.tr("Restart", "重启"),
                )
            } else {
                (title, confirm)
            };
            let choice = window.prompt(
                PromptLevel::Warning,
                title,
                Some(detail),
                &[
                    PromptButton::cancel(t.tr("Cancel", "取消")),
                    PromptButton::new(confirm),
                ],
                cx,
            );
            async move { matches!(choice.await, Ok(1)) }
        })
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn fixture_cancel_computer_quit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let allowed = self.check_window_exit_with(None, window, cx, |_, _, reason| {
            assert_eq!(reason, Warning::Unsaved);
            std::future::ready(false)
        });
        assert!(!allowed && self.live_settings.close_prompt);
    }

    #[cfg(feature = "visual-tests")]
    pub(crate) fn fixture_quit_pending(&self) -> bool {
        self.live_settings.close_prompt
    }

    fn check_window_exit_with<F: Future<Output = bool> + 'static>(
        &mut self,
        restart: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
        prompt: impl FnOnce(&mut Window, &mut Context<Self>, Warning) -> F,
    ) -> bool {
        self.clear_quit_hint();
        if self.live.is_none() {
            return true;
        }
        if self.live_settings.close_prompt {
            return false;
        }
        let remote = self.is_remote_workspace();
        if self.window_bounds.is_persistent() {
            self.window_bounds.flush_on_close(window, cx);
        }
        let (settings_writing, unsaved_settings) = if remote {
            (false, false)
        } else {
            let flushed = self.commit_live_settings_inputs(window, cx);
            let had_unsent_delta =
                flushed.changed || has_unsent_settings_delta(&self.live_settings, &self.settings);
            if had_unsent_delta {
                self.sync_live_settings(cx);
            }
            self.flush_all_live_drafts(cx);
            evaluate_settings_close(
                &self.live_settings,
                &self.settings,
                flushed,
                had_unsent_delta,
            )
        };
        let (computer_dirty, computer_writing) = self.computer_file_exit_risks(cx);
        let dirty = computer_dirty
            || self
                .live_files
                .projects
                .values()
                .any(|workspace| workspace.documents.values().any(Document::dirty));
        let writing = computer_writing
            || self.live_git.writing()
            || self
                .live_files
                .projects
                .values()
                .any(|workspace| workspace.busy())
            || settings_writing
            || (!remote && self.live_drafts.writing());
        let running = self.sessions.iter().any(|s| s.running || s.waiting)
            || (!remote
                && (self.live_terminal.background_busy > 0
                    || self.live_terminal.panels.iter().any(|(&id, p)| {
                        self.sessions
                            .get(id)
                            .and_then(|s| {
                                s.workspace_folder()
                                    .map(|folder| p.matches(folder, s.live.is_draft()))
                            })
                            .unwrap_or(false)
                            && (p.creating()
                                || p.tabs
                                    .iter()
                                    .any(|tab| tab.info.exit_code.is_none() && tab.info.busy))
                    })));
        let draft = self.has_unsent_draft(cx);
        let Some(reason) = warning(
            dirty,
            writing,
            unsaved_settings,
            running,
            draft,
            self.settings.confirm_quit,
        ) else {
            if remote {
                self.begin_remote_window_close(cx);
            }
            return true;
        };
        self.live_settings.close_prompt = true;
        let choice = prompt(window, cx, reason);
        cx.spawn_in(window, async move |this, cx| {
            let quit = choice.await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, cx| {
                    this.live_settings.close_prompt = false;
                    if quit && let Some(debug) = restart {
                        this.prepare_local_restart(debug, cx);
                    } else if quit {
                        if this.is_remote_workspace() {
                            this.begin_remote_window_close(cx);
                        }
                        window.remove_window();
                    }
                })
            });
        })
        .detach();
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session::new(String::new(), "Draft", "CodexMark", Vec::new())
    }

    fn theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn disabling_task_confirmation_does_not_discard_edits_saves_or_drafts() {
        assert_eq!(
            warning(true, true, true, true, true, false),
            Some(Warning::Unsaved)
        );
        assert_eq!(
            warning(false, true, true, true, true, false),
            Some(Warning::Writing)
        );
        assert_eq!(
            warning(false, false, true, true, true, false),
            Some(Warning::UnsavedSettings)
        );
        assert_eq!(warning(false, false, false, true, false, false), None);
        assert_eq!(
            warning(false, false, false, true, true, false),
            Some(Warning::Draft)
        );
        assert_eq!(
            warning(false, false, false, true, true, true),
            Some(Warning::Running)
        );
        assert_eq!(
            warning(false, false, false, false, true, false),
            Some(Warning::Draft)
        );
        assert_eq!(
            warning(false, false, false, false, true, true),
            Some(Warning::Draft)
        );
        assert_eq!(warning(false, false, false, false, false, true), None);
    }

    #[test]
    fn warning_copy_is_present_in_english_and_chinese() {
        for reason in [
            Warning::Unsaved,
            Warning::Writing,
            Warning::UnsavedSettings,
            Warning::Running,
            Warning::Draft,
        ] {
            let en = detail(reason, theme(false));
            let zh = detail(reason, theme(true));
            assert!(!en.is_empty());
            assert!(!zh.is_empty());
            assert_ne!(en, zh);
        }
    }

    #[test]
    fn settings_close_guard_sees_in_flight_writes_unsent_deltas_and_uncommitted_inputs() {
        let mut settings = Settings::default();
        let mut state = super::super::State::default();

        // Offline startup without edits does not trap window close.
        assert_eq!(
            evaluate_settings_close(&state, &settings, InputCommit::default(), false),
            (false, false)
        );

        // Loaded baseline with no edits allows clean close.
        state.baseline = Some(super::super::capture(&settings));
        assert!(!has_unsent_settings_delta(&state, &settings));
        assert_eq!(
            evaluate_settings_close(&state, &settings, InputCommit::default(), false),
            (false, false)
        );

        // Committed title rule or started-session cap without an active write blocks silently dropping it.
        settings.session_title_constraints = "English only".to_owned();
        settings.started_working = Some(3);
        assert!(has_unsent_settings_delta(&state, &settings));
        assert_eq!(
            evaluate_settings_close(&state, &settings, InputCommit::default(), true),
            (false, true)
        );

        // Once sync starts a settings.patch, window close reports an active write instead.
        state.pending = Some(super::super::Pending {
            token: 7,
            sent: Some(super::super::capture(&settings)),
            patch: None,
        });
        assert_eq!(
            evaluate_settings_close(&state, &settings, InputCommit::default(), true),
            (true, false)
        );

        // Uncommitted IME composition or invalid limit input still warns without a deadlock.
        state.pending = None;
        state.baseline = Some(super::super::capture(&settings));
        assert_eq!(
            evaluate_settings_close(&state, &settings, InputCommit::uncommitted(), false),
            (false, true)
        );

        // Disconnected flush (baseline cleared after failed send) still warns once via had_unsent_delta.
        state.baseline = None;
        assert_eq!(
            evaluate_settings_close(&state, &settings, InputCommit::default(), true),
            (false, true)
        );
    }

    #[test]
    fn session_draft_risk_covers_active_switched_stashed_and_pending_without_false_positives() {
        let mut sessions = vec![session(), session()];
        assert!(!has_session_unsent_draft(&sessions, 0, false, |_| false));

        // Active session reads live composer text instead of stale saved session.draft.
        sessions[0].draft = "stale draft".into();
        assert!(!has_session_unsent_draft(&sessions, 0, false, |_| false));
        assert!(has_session_unsent_draft(&sessions, 0, true, |_| false));

        // Switched session with non-empty draft warns; whitespace-only does not.
        sessions[0].draft.clear();
        sessions[1].draft = "  \n\t ".into();
        assert!(!has_session_unsent_draft(&sessions, 0, false, |_| false));
        sessions[1].draft = "unsent in switched session".into();
        assert!(has_session_unsent_draft(&sessions, 0, false, |_| false));
        sessions[1].draft.clear();

        // Composer attachments / selecting / returned draft on a switched session warn.
        assert!(has_session_unsent_draft(&sessions, 0, false, |id| id == 1));

        // Stashed or deferred returned text warns only when non-empty.
        sessions[1].stash.stash_returned_text("  \n ".into());
        assert!(!has_session_unsent_draft(&sessions, 0, false, |_| false));
        sessions[1].stash.stash_returned_text("stashed note".into());
        assert!(has_session_unsent_draft(&sessions, 0, false, |_| false));
        sessions[1] = session();

        // Pending or unqueue-editing queue submissions warn only when non-empty.
        let blank_pending = Submission::plain("   ".into());
        let blank_editing = Submission::plain("\n\t".into());
        sessions[1].queue.pending.insert(1, blank_pending);
        sessions[1].queue.editing.insert("e1".into(), blank_editing);
        assert!(!has_session_unsent_draft(&sessions, 0, false, |_| false));
        let editing: Submission = "editing draft".into();
        sessions[1].queue.editing.insert("e2".into(), editing);
        assert!(has_session_unsent_draft(&sessions, 0, false, |_| false));

        // Archived sessions are unreachable and do not trap window close.
        sessions[1].archived = true;
        assert!(!has_session_unsent_draft(&sessions, 0, false, |_| false));
    }

    #[test]
    fn remote_close_prompt_avoids_quitting_kettu_copy_in_both_languages() {
        for reason in [
            Warning::Unsaved,
            Warning::Writing,
            Warning::Running,
            Warning::Draft,
        ] {
            let (en_title, en_detail, en_confirm) = close_prompt_copy(true, reason, theme(false));
            let (zh_title, zh_detail, zh_confirm) = close_prompt_copy(true, reason, theme(true));
            assert!(!en_title.contains("Kettu"));
            assert!(!en_title.contains("Quit"));
            assert_eq!(en_confirm, "Close");
            assert!(!zh_title.contains("Kettu"));
            assert!(!zh_title.contains("退出"));
            assert_eq!(zh_confirm, "关闭");
            assert!(!en_detail.is_empty());
            assert!(!zh_detail.is_empty());
            assert_ne!(en_detail, zh_detail);
        }
    }
}
