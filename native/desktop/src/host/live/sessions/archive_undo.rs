//! The pending archive batch stays with the sidebar. The shell owns its visible lifetime.
use std::time::Duration;

use gpui::Context;

use crate::{Workbench, shell::toasts::Source, ui::Theme};

/// Matches upstream `archive-with-undo.ts` 6-second undo window.
pub(crate) const ARCHIVE_UNDO_DURATION: Duration = Duration::from_secs(6);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArchivedUndoItem {
    pub id: usize,
    pub title: String,
    pub sub_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArchiveUndoToast {
    pub serial: u64,
    pub items: Vec<ArchivedUndoItem>,
    pub total: usize,
    pub failed: usize,
    pub last_error: Option<&'static str>,
}

impl ArchiveUndoToast {
    pub(crate) fn is_warning(&self) -> bool {
        self.failed > 0
    }

    pub(crate) fn message(&self, t: Theme) -> String {
        let done = self.items.len();
        if self.failed > 0 {
            let reason = self
                .last_error
                .unwrap_or_else(|| t.tr("Request failed.", "请求失败。"));
            if t.zh {
                return format!("已归档 {done}/{} 个会话：{reason}", self.total);
            }
            return format!("Archived {done} of {} sessions: {reason}", self.total);
        }
        if done == 1 {
            let item = &self.items[0];
            if item.sub_count > 0 {
                if t.zh {
                    return format!("已归档“{}”及 {} 个子会话", item.title, item.sub_count);
                }
                if item.sub_count == 1 {
                    return format!("Archived “{}” and 1 sub-session", item.title);
                }
                return format!(
                    "Archived “{}” and {} sub-sessions",
                    item.title, item.sub_count
                );
            }
            if t.zh {
                return format!("已归档“{}”", item.title);
            }
            return format!("Archived “{}”", item.title);
        }
        if t.zh {
            format!("已归档 {done} 个会话")
        } else {
            format!("Archived {done} sessions")
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    active: Option<ArchiveUndoToast>,
    next_serial: u64,
}

impl State {
    pub(crate) fn active(&self) -> Option<&ArchiveUndoToast> {
        self.active.as_ref()
    }

    /// Shows or stacks an archive undo toast. Single clean archives arriving while
    /// another clean archive toast is still open stack into one combined Undo batch
    /// (matching upstream `quickArchiveToast`).
    pub(crate) fn push(
        &mut self,
        items: Vec<ArchivedUndoItem>,
        total: usize,
        failed: usize,
        last_error: Option<&'static str>,
        stack_single: bool,
    ) -> u64 {
        self.next_serial = self.next_serial.wrapping_add(1).max(1);
        let serial = self.next_serial;

        if stack_single
            && failed == 0
            && items.len() == 1
            && let Some(existing) = self.active.as_mut()
            && existing.failed == 0
        {
            let incoming = items.into_iter().next().unwrap();
            if !existing.items.iter().any(|it| it.id == incoming.id) {
                existing.items.push(incoming);
            }
            existing.total = existing.items.len();
            existing.serial = serial;
            return serial;
        }

        let effective_total = total.max(items.len() + failed);
        self.active = Some(ArchiveUndoToast {
            serial,
            items,
            total: effective_total,
            failed,
            last_error,
        });
        serial
    }

    pub(crate) fn take(&mut self) -> Option<ArchiveUndoToast> {
        self.active.take()
    }

    pub(crate) fn dismiss_serial(&mut self, serial: u64) -> bool {
        if self.active.as_ref().is_some_and(|t| t.serial == serial) {
            self.active = None;
            true
        } else {
            false
        }
    }

    pub(crate) fn remove_id(&mut self, id: usize) -> bool {
        let Some(active) = self.active.as_mut() else {
            return false;
        };
        let before = active.items.len();
        active.items.retain(|item| item.id != id);
        if active.items.len() == before {
            return false;
        }
        if active.items.is_empty() {
            self.active = None;
        } else {
            active.total = active.total.max(active.items.len() + active.failed);
        }
        true
    }

    pub(crate) fn clear(&mut self) -> bool {
        let had = self.active.is_some();
        self.active = None;
        had
    }
}

impl Workbench {
    pub(crate) fn show_archive_undo_toast(
        &mut self,
        items: Vec<ArchivedUndoItem>,
        total: usize,
        failed: usize,
        last_error: Option<&'static str>,
        stack_single: bool,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let serial = self.sidebar.selection.archive_undo.push(
            items,
            total,
            failed,
            last_error,
            stack_single,
        );
        self.show_toast(Source::Sessions(serial), ARCHIVE_UNDO_DURATION, cx);
    }

    pub(crate) fn undo_archived_sessions(&mut self, cx: &mut Context<Self>) {
        let Some(toast) = self.sidebar.selection.archive_undo.take() else {
            return;
        };
        let ids: Vec<usize> = toast.items.into_iter().map(|item| item.id).collect();
        self.restore_archived_batch(&ids, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn single_stack_and_batch_messages_match_upstream_archive_with_undo() {
        let en = theme(false);
        let zh = theme(true);
        let mut state = State::default();

        // Single archive without sub-sessions.
        let s1 = state.push(
            vec![ArchivedUndoItem {
                id: 1,
                title: "Refactor auth".into(),
                sub_count: 0,
            }],
            1,
            0,
            None,
            true,
        );
        let active = state.active().unwrap();
        assert!(!active.is_warning());
        assert_eq!(active.message(en), "Archived “Refactor auth”");
        assert_eq!(active.message(zh), "已归档“Refactor auth”");

        // Second single archive stacks into the same undo toast with refreshed serial.
        let s2 = state.push(
            vec![ArchivedUndoItem {
                id: 2,
                title: "Fix tests".into(),
                sub_count: 0,
            }],
            1,
            0,
            None,
            true,
        );
        assert_ne!(s1, s2);
        assert!(!state.dismiss_serial(s1));
        let stacked = state.active().unwrap();
        assert_eq!(stacked.items.len(), 2);
        assert_eq!(stacked.message(en), "Archived 2 sessions");
        assert_eq!(stacked.message(zh), "已归档 2 个会话");

        // Single archive with sub-sessions (fresh toast after take).
        let taken = state.take().unwrap();
        assert_eq!(taken.items.len(), 2);
        assert!(state.active().is_none());

        state.push(
            vec![ArchivedUndoItem {
                id: 5,
                title: "Parent".into(),
                sub_count: 3,
            }],
            1,
            0,
            None,
            false,
        );
        assert_eq!(
            state.active().unwrap().message(en),
            "Archived “Parent” and 3 sub-sessions"
        );
        assert_eq!(
            state.active().unwrap().message(zh),
            "已归档“Parent”及 3 个子会话"
        );

        // Partial batch failure switches to warning tone and reports count + error.
        let s3 = state.push(
            vec![
                ArchivedUndoItem {
                    id: 7,
                    title: "A".into(),
                    sub_count: 0,
                },
                ArchivedUndoItem {
                    id: 8,
                    title: "B".into(),
                    sub_count: 0,
                },
            ],
            3,
            1,
            Some("Busy"),
            false,
        );
        let partial = state.active().unwrap();
        assert!(partial.is_warning());
        assert_eq!(partial.message(en), "Archived 2 of 3 sessions: Busy");
        assert_eq!(partial.message(zh), "已归档 2/3 个会话：Busy");
        assert!(state.dismiss_serial(s3));
        assert!(state.active().is_none());

        // Permanently deleting an archived row drops it from an open undo toast.
        state.push(
            vec![
                ArchivedUndoItem {
                    id: 10,
                    title: "Keep".into(),
                    sub_count: 0,
                },
                ArchivedUndoItem {
                    id: 11,
                    title: "Deleted".into(),
                    sub_count: 0,
                },
            ],
            2,
            0,
            None,
            false,
        );
        assert!(state.remove_id(11));
        assert_eq!(state.active().unwrap().items.len(), 1);
        assert!(state.remove_id(10));
        assert!(state.active().is_none());
    }
}
