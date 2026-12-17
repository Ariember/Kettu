use crate::{Workbench, files_live::Document};
use gpui::{Context, PromptButton, PromptLevel, Window};

#[derive(Debug, Eq, PartialEq)]
enum Warning {
    Unsaved,
    Writing,
    Running,
}

fn warning(dirty: bool, writing: bool, running: bool, confirm: bool) -> Option<Warning> {
    if dirty {
        Some(Warning::Unsaved)
    } else if writing {
        Some(Warning::Writing)
    } else if running && confirm {
        Some(Warning::Running)
    } else {
        None
    }
}

impl Workbench {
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
        let Some(reason) = warning(dirty, writing, running, self.settings.confirm_quit) else {
            return true;
        };
        let t = self.theme;
        let detail = match reason {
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
        };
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

    #[test]
    fn disabling_task_confirmation_does_not_discard_edits_or_interrupted_saves() {
        assert_eq!(warning(true, true, true, false), Some(Warning::Unsaved));
        assert_eq!(warning(false, true, false, false), Some(Warning::Writing));
        assert_eq!(warning(false, false, true, false), None);
        assert_eq!(warning(false, false, true, true), Some(Warning::Running));
        assert_eq!(warning(false, false, false, true), None);
    }
}
