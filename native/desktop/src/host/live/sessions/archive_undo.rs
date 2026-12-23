//! Undoable archive toast state and GPUI view, matching upstream `archive-with-undo.ts`
//! and desktop toast aesthetics: 6-second auto-dismiss, single-archive stacking,
//! batch archive partial-failure reporting, and one-click restore for all archived rows.

use std::time::Duration;

use gpui::{AnyElement, Context, FontWeight, MouseButton, Role, Task, div, prelude::*, px};

use crate::{
    Workbench,
    ui::{Theme, icon, row},
};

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
    timer: Option<Task<()>>,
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
        self.timer = None;
        self.active.take()
    }

    pub(crate) fn dismiss_serial(&mut self, serial: u64) -> bool {
        if self.active.as_ref().is_some_and(|t| t.serial == serial) {
            self.timer = None;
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
            self.timer = None;
            self.active = None;
        } else {
            active.total = active.total.max(active.items.len() + active.failed);
        }
        true
    }

    pub(crate) fn clear(&mut self) -> bool {
        let had = self.active.is_some();
        self.timer = None;
        self.active = None;
        had
    }

    pub(crate) fn set_timer(&mut self, task: Task<()>) {
        self.timer = Some(task);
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
        // Clear plain text toast so the undoable archive toast never collides with it.
        self.toast = None;
        self.toast_timer = None;
        let serial = self.sidebar.selection.archive_undo.push(
            items,
            total,
            failed,
            last_error,
            stack_single,
        );
        let task = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(ARCHIVE_UNDO_DURATION).await;
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| {
                    if this.sidebar.selection.archive_undo.dismiss_serial(serial) {
                        cx.notify();
                    }
                });
            }
        });
        self.sidebar.selection.archive_undo.set_timer(task);
        cx.notify();
    }

    pub(crate) fn dismiss_archive_undo_toast(&mut self, cx: &mut Context<Self>) -> bool {
        let cleared = self.sidebar.selection.archive_undo.clear();
        if cleared {
            cx.notify();
        }
        cleared
    }

    pub(crate) fn undo_archived_sessions(&mut self, cx: &mut Context<Self>) {
        let Some(toast) = self.sidebar.selection.archive_undo.take() else {
            return;
        };
        let ids: Vec<usize> = toast.items.into_iter().map(|item| item.id).collect();
        self.restore_archived_batch(&ids, cx);
        cx.notify();
    }

    /// Renders the interactive undoable archive toast (6s countdown + Undo button).
    pub(crate) fn render_archive_undo_toast(
        &self,
        w: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let toast = self.sidebar.selection.archive_undo.active()?;
        let t = self.theme;
        let message = toast.message(t);
        let warning = toast.is_warning();
        let max_w = (w - 48.).clamp(240., 480.);
        let undo_label = t.tr("Undo", "撤销");
        let close_label = t.tr("Close", "关闭");

        let lead_icon = if warning {
            icon("Alert02Icon", 15., t.c("tone-amber"))
        } else {
            icon("Archive01Icon", 15., t.c("icon-default"))
        };

        let undo_btn = row()
            .id("archive-undo-action")
            .role(Role::Button)
            .aria_label(undo_label)
            .flex_shrink_0()
            .h(px(26.))
            .px(px(9.))
            .gap(px(5.))
            .rounded(px(7.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .bg(t.c("bg-subtle"))
            .border_1()
            .border_color(t.c("border-default"))
            .text_size(px(t.ui - 1.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("text-primary"))
            .hover(|s| s.bg(t.c("bg-selected")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.undo_archived_sessions(cx);
            }))
            .child(icon("Undo02Icon", 13.5, t.c("text-primary")))
            .child(undo_label);

        let close_btn = row()
            .id("archive-undo-dismiss")
            .role(Role::Button)
            .aria_label(close_label)
            .flex_shrink_0()
            .size(px(24.))
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .hover(|s| s.bg(t.c("bg-hover")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.dismiss_archive_undo_toast(cx);
            }))
            .child(icon("Cancel01Icon", 13., t.c("text-tertiary")));

        let card = row()
            .id("archive-undo-toast")
            .role(Role::Alert)
            .aria_label(message.clone())
            .occlude()
            .max_w(px(max_w))
            .pl(px(12.))
            .pr(px(8.))
            .py(px(8.))
            .gap(px(10.))
            .rounded(px(12.))
            .bg(t.c("popover"))
            .border_1()
            .border_color(if warning {
                t.c("tone-amber").opacity(if t.dark { 0.45 } else { 0.35 })
            } else {
                t.c("border-default")
            })
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(lead_icon)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(px(t.ui))
                    .text_color(t.c("text-primary"))
                    .child(message),
            )
            .child(undo_btn)
            .child(close_btn);

        Some(
            row()
                .absolute()
                .bottom(px(32.))
                .left_0()
                .right_0()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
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
