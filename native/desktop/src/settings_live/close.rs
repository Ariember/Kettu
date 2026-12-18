use crate::{Session, Theme, Workbench, composer::Submission, files_live::Document};
use gpui::{App, Context, PromptButton, PromptLevel, Window};

#[derive(Debug, Eq, PartialEq)]
enum Warning {
    Unsaved,
    Writing,
    Running,
    Draft,
}

fn warning(
    dirty: bool,
    writing: bool,
    running: bool,
    draft: bool,
    confirm: bool,
) -> Option<Warning> {
    if dirty {
        Some(Warning::Unsaved)
    } else if writing {
        Some(Warning::Writing)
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
        })
    }

    pub(crate) fn can_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.live.is_none() {
            return true;
        }
        if self.live_settings.close_prompt {
            return false;
        }
        let dirty = self
            .live_files
            .projects
            .values()
            .any(|workspace| workspace.documents.values().any(Document::dirty));
        let writing = self.live_git.writing()
            || self
                .live_files
                .projects
                .values()
                .any(|workspace| workspace.busy())
            || self
                .live_settings
                .pending
                .as_ref()
                .is_some_and(|p| p.sent.is_some())
            || self.live_settings.remembering.is_some();
        let running = self.sessions.iter().any(|s| s.running || s.waiting)
            || self.live_terminal.panels.values().any(|p| {
                p.creating()
                    || p.tabs
                        .iter()
                        .any(|tab| tab.info.exit_code.is_none() && tab.info.busy)
            });
        let draft = self.has_unsent_draft(cx);
        let Some(reason) = warning(dirty, writing, running, draft, self.settings.confirm_quit)
        else {
            return true;
        };
        let t = self.theme;
        let detail = detail(reason, t);
        self.live_settings.close_prompt = true;
        let choice = window.prompt(
            PromptLevel::Warning,
            t.tr("Quit Kettu?", "退出 Kettu？"),
            Some(detail),
            &[
                PromptButton::cancel(t.tr("Cancel", "取消")),
                PromptButton::new(t.tr("Quit", "退出")),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let quit = matches!(choice.await, Ok(1));
            let _ = cx.update(|window, cx| {
                this.update(cx, |this, _| {
                    this.live_settings.close_prompt = false;
                    if quit {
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
            warning(true, true, true, true, false),
            Some(Warning::Unsaved)
        );
        assert_eq!(
            warning(false, true, true, true, false),
            Some(Warning::Writing)
        );
        assert_eq!(warning(false, false, true, false, false), None);
        assert_eq!(
            warning(false, false, true, true, false),
            Some(Warning::Draft)
        );
        assert_eq!(
            warning(false, false, true, true, true),
            Some(Warning::Running)
        );
        assert_eq!(
            warning(false, false, false, true, false),
            Some(Warning::Draft)
        );
        assert_eq!(
            warning(false, false, false, true, true),
            Some(Warning::Draft)
        );
        assert_eq!(warning(false, false, false, false, true), None);
    }

    #[test]
    fn warning_copy_is_present_in_english_and_chinese() {
        let en = detail(Warning::Draft, theme(false));
        let zh = detail(Warning::Draft, theme(true));
        assert!(!en.is_empty());
        assert!(!zh.is_empty());
        assert_ne!(en, zh);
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
}
