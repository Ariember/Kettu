//! Finished-session batch archiving (project menu + Activity View Completed section) and
//! Completed-section multi-selection toolbar, mirroring upstream
//! `features/sidebar/archive-finished.ts`, `shared/completed-selection.ts`,
//! `features/sidebar/completed-pick.tsx`, and `features/sidebar/activity-view.tsx`.

use std::collections::HashSet;

use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, Modifiers,
    ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use super::{Metrics, selection, session_is_running};
use crate::{
    Page, Session, Workbench,
    host::live::Status,
    ui::{Theme, col, icon, row},
};

/// Row key inside Activity View's Completed section, supporting both sessions and workflow tasks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CompletedKey {
    Session(usize),
    Task(String),
}

/// Outcome of inspecting candidate finished sessions against running work, busy terminals,
/// active bot requests, and active subtrees (fail-closed per candidate).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FinishedPartition {
    pub archivable: Vec<usize>,
    pub skipped: usize,
}

/// Multi-selection state for Activity View's Completed section (`Select all`, `Invert`,
/// Mod-click toggle, Shift-click range, and `Archive selected`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CompletedSelectionState {
    pub active: bool,
    pub picked: Vec<CompletedKey>,
    pub anchor: Option<CompletedKey>,
    pub order: Vec<CompletedKey>,
}

impl CompletedSelectionState {
    pub(crate) fn is_active(&self) -> bool {
        self.active && !self.order.is_empty()
    }

    pub(crate) fn contains(&self, key: &CompletedKey) -> bool {
        self.picked.contains(key)
    }

    pub(crate) fn start(&mut self) {
        if !self.order.is_empty() {
            self.active = true;
        }
    }

    pub(crate) fn end(&mut self) -> bool {
        if !self.active && self.picked.is_empty() && self.anchor.is_none() {
            return false;
        }
        self.active = false;
        self.picked.clear();
        self.anchor = None;
        true
    }

    /// Synchronizes pickable rows with the latest Completed section order.
    /// Drops rows that left Completed and ends selection when none remain.
    pub(crate) fn sync_order(&mut self, order: &[CompletedKey]) {
        if order.is_empty() {
            self.active = false;
            self.picked.clear();
            self.anchor = None;
            self.order.clear();
            return;
        }
        if self.order == order {
            return;
        }
        self.order = order.to_vec();
        let valid: HashSet<&CompletedKey> = self.order.iter().collect();
        self.picked.retain(|k| valid.contains(k));
        self.picked = self
            .order
            .iter()
            .filter(|k| self.picked.contains(k))
            .cloned()
            .collect();
        if let Some(anchor) = &self.anchor
            && !valid.contains(anchor)
        {
            self.anchor = None;
        }
    }

    /// Toggles `key` in the selection, starting selection mode on first pick.
    pub(crate) fn toggle(&mut self, key: CompletedKey) {
        if !self.order.contains(&key) {
            return;
        }
        let mut set: HashSet<CompletedKey> = self.picked.iter().cloned().collect();
        if !set.remove(&key) {
            set.insert(key.clone());
        }
        self.active = true;
        self.picked = self
            .order
            .iter()
            .filter(|k| set.contains(*k))
            .cloned()
            .collect();
        self.anchor = Some(key);
    }

    /// Additive Shift-click range selection from anchor (or active front row) to `key`.
    pub(crate) fn pick_range(&mut self, key: CompletedKey, current: Option<CompletedKey>) {
        let Some(to) = self.order.iter().position(|k| k == &key) else {
            return;
        };
        let anchor = self.anchor.as_ref().or(current.as_ref());
        let from = anchor
            .and_then(|a| self.order.iter().position(|k| k == a))
            .unwrap_or(to);
        let (start, end) = if from <= to { (from, to) } else { (to, from) };
        let mut set: HashSet<CompletedKey> = self.picked.iter().cloned().collect();
        for item in &self.order[start..=end] {
            set.insert(item.clone());
        }
        self.active = true;
        self.picked = self
            .order
            .iter()
            .filter(|k| set.contains(*k))
            .cloned()
            .collect();
        self.anchor = Some(key);
    }

    /// Selects every row in Completed, or clears when all are already selected.
    pub(crate) fn toggle_all(&mut self) {
        if self.picked.len() == self.order.len() {
            self.picked.clear();
        } else {
            self.picked = self.order.clone();
        }
        self.anchor = None;
    }

    /// Inverts selection across all pickable rows in Completed order.
    pub(crate) fn invert(&mut self) {
        let current: HashSet<&CompletedKey> = self.picked.iter().collect();
        self.picked = self
            .order
            .iter()
            .filter(|k| !current.contains(*k))
            .cloned()
            .collect();
        self.anchor = None;
    }

    pub(crate) fn split_picked(&self) -> (Vec<usize>, Vec<String>) {
        let mut sessions = Vec::new();
        let mut tasks = Vec::new();
        for key in &self.picked {
            match key {
                CompletedKey::Session(id) => sessions.push(*id),
                CompletedKey::Task(id) => tasks.push(id.clone()),
            }
        }
        (sessions, tasks)
    }

    /// Handles a click on a Completed row with keyboard modifiers.
    /// Returns `true` when consumed as a selection update (caller must NOT open the row).
    pub(crate) fn handle_row_click(
        &mut self,
        key: Option<CompletedKey>,
        current: Option<CompletedKey>,
        modifiers: Modifiers,
    ) -> bool {
        let mod_only = if cfg!(target_os = "macos") {
            modifiers.platform && !modifiers.control && !modifiers.shift && !modifiers.alt
        } else {
            modifiers.control && !modifiers.platform && !modifiers.shift && !modifiers.alt
        };
        let shift_only =
            modifiers.shift && !modifiers.platform && !modifiers.control && !modifiers.alt;

        let Some(key) = key else {
            return self.active;
        };
        if shift_only {
            self.pick_range(key, current);
            true
        } else if mod_only || self.active {
            self.toggle(key);
            true
        } else {
            false
        }
    }
}

/// Whether a single session has finished work and is a valid candidate for
/// "Archive finished sessions" (excludes drafts, archived, pinned, running, waiting,
/// untouched blank sessions, and sessions blocked by active work or busy terminals).
pub(crate) fn is_finished_archivable_session<F>(
    idx: usize,
    sessions: &[Session],
    has_live_work: &F,
) -> bool
where
    F: Fn(usize) -> bool,
{
    let Some(s) = sessions.get(idx) else {
        return false;
    };
    if !s.session_available() || s.is_draft() || s.archived {
        return false;
    }
    if s.pinned || s.live.project_pinned_at.is_some() {
        return false;
    }
    if s.waiting || session_is_running(s) || has_live_work(idx) {
        return false;
    }
    let has_completed_history = !s.messages.is_empty()
        || s.host_info.updated_at.is_some()
        || matches!(s.host_info.status, Some(Status::Closed | Status::Failed))
        || s.live.source.origin.as_deref() == Some("bot_work");
    if !has_completed_history {
        return false;
    }
    for desc in selection::descendant_indices(idx, sessions) {
        let Some(child) = sessions.get(desc) else {
            continue;
        };
        if child.waiting || session_is_running(child) || has_live_work(desc) {
            return false;
        }
    }
    true
}

/// Splits `candidates` into verified-idle root sessions safe to archive and a count of
/// candidates skipped because they or a descendant still have active work or busy terminals.
pub(crate) fn partition_finished_candidates<F>(
    candidates: &[usize],
    sessions: &[Session],
    has_live_work: F,
) -> FinishedPartition
where
    F: Fn(usize) -> bool,
{
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for &idx in candidates {
        if idx < sessions.len() && seen.insert(idx) {
            unique.push(idx);
        }
    }
    let mut archivable = Vec::new();
    let mut skipped = 0usize;
    for idx in unique {
        let s = &sessions[idx];
        if !s.session_available() || s.is_draft() || s.archived {
            continue;
        }
        let blocked_self = s.waiting || session_is_running(s) || has_live_work(idx);
        let blocked_child = selection::descendant_indices(idx, sessions)
            .into_iter()
            .any(|desc| {
                sessions
                    .get(desc)
                    .is_some_and(|c| c.waiting || session_is_running(c) || has_live_work(desc))
            });
        if blocked_self || blocked_child {
            skipped += 1;
        } else {
            archivable.push(idx);
        }
    }
    let archivable = selection::root_session_indices(&archivable, sessions);
    FinishedPartition {
        archivable,
        skipped,
    }
}

/// Renders the selection checkmark shown at the end of rows in Activity View › Completed
/// while Completed selection mode is active (matching upstream `CompletedPickMark`).
pub(crate) fn render_completed_pick_mark(picked: bool, pickable: bool, t: Theme) -> AnyElement {
    if !pickable {
        return div().size(px(16.)).flex_shrink_0().into_any_element();
    }
    row()
        .size(px(16.))
        .rounded(px(4.))
        .justify_center()
        .flex_shrink_0()
        .border_1()
        .border_color(if picked {
            t.c("accent")
        } else {
            t.c("border-default")
        })
        .when(picked, |el| {
            el.bg(t.c("accent"))
                .child(icon("Tick02Icon", 11., t.c("on-fill")))
        })
        .into_any_element()
}

impl Workbench {
    /// Whether session `idx` currently has sending requests, archive-busy state, a live busy
    /// terminal, or an active bot work request.
    pub(crate) fn session_has_active_work_or_terminal(&self, idx: usize) -> bool {
        let Some(session) = self.sessions.get(idx) else {
            return true;
        };
        let sending = self.host.as_ref().is_some_and(|h| h.sending(idx));
        if session.archive_blocker(sending, self.theme).is_some() {
            return true;
        }
        if let Some(panel) = self.live_terminal.panels.get(&idx)
            && panel
                .tabs
                .iter()
                .any(|tab| tab.info.busy && tab.info.exit_code.is_none())
        {
            return true;
        }
        if session.live.source.origin.as_deref() == Some("bot_work")
            && let Some(key) = session.live.session_key()
            && self
                .live_bots
                .requests
                .iter()
                .any(|req| req.is_active() && req.session_id.as_deref() == Some(key))
        {
            return true;
        }
        false
    }

    /// Collects top-level finished archivable session indices belonging to `project_key`
    /// (`""` matches the No project / scratch group).
    pub(crate) fn project_finished_archivable_indices(&self, project_key: &str) -> Vec<usize> {
        let is_scratch = project_key.trim().is_empty();
        let mut candidates = Vec::new();
        for (idx, session) in self.sessions.iter().enumerate() {
            if !session.session_available() || session.is_draft() || session.archived {
                continue;
            }
            if session.live.is_child() {
                continue;
            }
            let in_group = if is_scratch {
                session.project.trim().is_empty()
            } else {
                session.project == project_key
            };
            if !in_group {
                continue;
            }
            if is_finished_archivable_session(idx, &self.sessions, &|id| {
                self.session_has_active_work_or_terminal(id)
            }) {
                candidates.push(idx);
            }
        }
        selection::root_session_indices(&candidates, &self.sessions)
    }

    /// Count of finished archivable sessions in `project_key` for the project menu badge.
    pub(crate) fn project_finished_archivable_count(&self, project_key: &str) -> usize {
        self.project_finished_archivable_indices(project_key).len()
    }

    /// Archives all verified-idle finished sessions in `project_key` (with undo toast),
    /// re-checking running work, busy terminals, and active subtrees before issuing any RPC.
    pub(crate) fn archive_finished_sessions_in_project(
        &mut self,
        project_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_scratch = project_key.trim().is_empty();
        let mut raw_candidates = Vec::new();
        for (idx, session) in self.sessions.iter().enumerate() {
            if !session.session_available() || session.is_draft() || session.archived {
                continue;
            }
            if session.live.is_child() || session.pinned || session.live.project_pinned_at.is_some()
            {
                continue;
            }
            let in_group = if is_scratch {
                session.project.trim().is_empty()
            } else {
                session.project == project_key
            };
            if !in_group {
                continue;
            }
            let has_history = !session.messages.is_empty()
                || session.host_info.updated_at.is_some()
                || matches!(
                    session.host_info.status,
                    Some(Status::Closed | Status::Failed)
                )
                || session.live.source.origin.as_deref() == Some("bot_work");
            if has_history {
                raw_candidates.push(idx);
            }
        }
        let partition = partition_finished_candidates(&raw_candidates, &self.sessions, |id| {
            self.session_has_active_work_or_terminal(id)
        });
        if partition.archivable.is_empty() {
            if partition.skipped > 0 {
                let msg = if self.theme.zh {
                    format!(
                        "已跳过 {} 个仍有活跃任务或运行中终端的会话。",
                        partition.skipped
                    )
                } else {
                    format!(
                        "Skipped {} session(s) with active work or busy terminals.",
                        partition.skipped
                    )
                };
                self.notice(msg, cx);
            }
            return;
        }
        self.batch_archive_sessions(&partition.archivable, true, window, cx);
    }

    /// Current front Completed key for Shift-click range anchor inside Activity View.
    pub(crate) fn current_completed_front_key(&self) -> Option<CompletedKey> {
        if let Some(task_id) = self.active_sidebar_task_id() {
            return Some(CompletedKey::Task(task_id.to_owned()));
        }
        if self.page == Page::Chat && selection::session_is_listed(self.active, &self.sessions) {
            return Some(CompletedKey::Session(self.active));
        }
        None
    }

    /// Handles a click on a row in Activity View's Completed section.
    /// Returns `true` when consumed as selection toggling (caller should NOT open the row).
    pub(crate) fn handle_completed_row_click(
        &mut self,
        key: Option<CompletedKey>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let front = self.current_completed_front_key();
        let handled = self
            .sidebar
            .completed_selection
            .borrow_mut()
            .handle_row_click(key, front, modifiers);
        if handled {
            cx.notify();
        }
        handled
    }

    /// Archives a batch of completed sessions and workflow tasks from Activity View after
    /// verifying every candidate session has no running work, busy terminals, or active subtrees.
    pub(crate) fn archive_completed_activity_batch(
        &mut self,
        session_ids: &[usize],
        task_ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let partition = partition_finished_candidates(session_ids, &self.sessions, |id| {
            self.session_has_active_work_or_terminal(id)
        });
        let unique_tasks: Vec<String> = {
            let mut seen = HashSet::new();
            task_ids
                .iter()
                .filter(|id| !id.is_empty() && seen.insert((*id).clone()))
                .cloned()
                .collect()
        };

        if partition.archivable.is_empty() && unique_tasks.is_empty() {
            if partition.skipped > 0 {
                let msg = if self.theme.zh {
                    format!(
                        "已跳过 {} 个仍有活跃任务或运行中终端的会话。",
                        partition.skipped
                    )
                } else {
                    format!(
                        "Skipped {} session(s) with active work or busy terminals.",
                        partition.skipped
                    )
                };
                self.notice(msg, cx);
            }
            return;
        }

        self.sidebar.completed_selection.borrow_mut().end();
        if !partition.archivable.is_empty() {
            self.batch_archive_sessions(&partition.archivable, true, window, cx);
        }
        for task_id in unique_tasks {
            self.archive_live_task(task_id, cx);
        }
        cx.notify();
    }

    /// Renders the sticky bottom selection bar for Activity View › Completed
    /// (`Select all`, `Invert`, `Archive selected`), matching upstream `CompletedSelectionBar`.
    pub(super) fn render_completed_selection_bar(
        &self,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let (active, picked, total) = {
            let sel = self.sidebar.completed_selection.borrow();
            (sel.is_active(), sel.picked.len(), sel.order.len())
        };
        if !self.sidebar.activity_view || !active {
            return None;
        }
        let all_picked = picked == total && total > 0;
        let t = self.theme;
        let count_text = if t.zh {
            format!("已选 {picked}/{total}")
        } else {
            format!("{picked} / {total} selected")
        };
        let archive_label = if t.zh {
            format!("归档所选（{picked}）")
        } else {
            format!("Archive selected ({picked})")
        };

        Some(
            col()
                .id("activity-completed-selection-bar")
                .w_full()
                .px(m.snap(10.0))
                .py(m.snap(8.0))
                .gap(m.snap(6.0))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-sidebar"))
                .flex_shrink_0()
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .gap(px(4.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(t.c("shell-muted"))
                                .child(count_text),
                        )
                        .child(
                            row()
                                .gap(px(4.))
                                .flex_shrink_0()
                                .child(
                                    div()
                                        .id("activity-completed-select-all")
                                        .role(Role::Button)
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .focusable()
                                        .tab_stop(true)
                                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-muted"))
                                        .hover(|s| {
                                            s.bg(t.c("shell-hover")).text_color(t.c("shell-ink"))
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar
                                                .completed_selection
                                                .borrow_mut()
                                                .toggle_all();
                                            cx.notify();
                                        }))
                                        .child(if all_picked {
                                            t.tr("Select none", "取消全选")
                                        } else {
                                            t.tr("Select all", "全选")
                                        }),
                                )
                                .child(
                                    div()
                                        .id("activity-completed-invert")
                                        .role(Role::Button)
                                        .px(px(6.))
                                        .py(px(2.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .focusable()
                                        .tab_stop(true)
                                        .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                        .text_size(px(11.5))
                                        .text_color(t.c("shell-muted"))
                                        .hover(|s| {
                                            s.bg(t.c("shell-hover")).text_color(t.c("shell-ink"))
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sidebar.completed_selection.borrow_mut().invert();
                                            cx.notify();
                                        }))
                                        .child(t.tr("Invert", "反选")),
                                ),
                        ),
                )
                .child(
                    row()
                        .id("activity-completed-archive-selected")
                        .role(Role::Button)
                        .aria_label(SharedString::from(archive_label.clone()))
                        .w_full()
                        .h(m.snap(28.0))
                        .px(px(10.))
                        .gap(px(6.))
                        .justify_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if picked > 0 {
                            t.c("border-default")
                        } else {
                            t.c("border-subtle")
                        })
                        .bg(if picked > 0 {
                            t.c("bg-surface")
                        } else {
                            t.c("shell-hover").opacity(0.5)
                        })
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if picked > 0 {
                            t.c("shell-ink")
                        } else {
                            t.c("shell-faint")
                        })
                        .when(picked > 0, |el| {
                            el.cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .hover(|s| s.bg(t.c("shell-hover")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let (sessions, tasks) =
                                        this.sidebar.completed_selection.borrow().split_picked();
                                    this.archive_completed_activity_batch(
                                        &sessions, &tasks, window, cx,
                                    );
                                }))
                        })
                        .child(icon(
                            "Archive01Icon",
                            13.,
                            if picked > 0 {
                                t.c("shell-ink")
                            } else {
                                t.c("shell-faint")
                            },
                        ))
                        .child(archive_label),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Message};

    fn finished_session(key: &str, parent: Option<&str>, project: &str) -> Session {
        let mut s = Session::new(
            project.into(),
            key,
            FAKE_AGENT,
            vec![Message::User("done".into())],
        );
        s.live.bind_test_hierarchy(key, parent, project.is_empty());
        s.host_info.updated_at = Some(100);
        s
    }

    #[test]
    fn completed_selection_toggle_range_all_invert_and_sync_match_upstream() {
        let mut sel = CompletedSelectionState::default();
        let order = vec![
            CompletedKey::Session(1),
            CompletedKey::Session(2),
            CompletedKey::Task("t1".into()),
            CompletedKey::Session(3),
        ];
        sel.sync_order(&order);
        assert!(!sel.is_active());

        // First toggle enters selection mode and records anchor.
        sel.toggle(CompletedKey::Session(2));
        assert!(sel.is_active());
        assert_eq!(sel.picked, vec![CompletedKey::Session(2)]);

        // Shift-click range adds items in section order while keeping prior picks.
        sel.pick_range(CompletedKey::Session(3), None);
        assert_eq!(
            sel.picked,
            vec![
                CompletedKey::Session(2),
                CompletedKey::Task("t1".into()),
                CompletedKey::Session(3),
            ]
        );

        // Invert swaps selection cleanly.
        sel.invert();
        assert_eq!(sel.picked, vec![CompletedKey::Session(1)]);

        // Select all -> Select none.
        sel.toggle_all();
        assert_eq!(sel.picked.len(), 4);
        assert_eq!(sel.split_picked(), (vec![1, 2, 3], vec!["t1".to_owned()]));
        sel.toggle_all();
        assert!(sel.picked.is_empty());

        // Syncing a shorter order prunes removed items; empty order ends selection.
        sel.toggle(CompletedKey::Session(1));
        sel.toggle(CompletedKey::Task("t1".into()));
        sel.sync_order(&[CompletedKey::Task("t1".into())]);
        assert_eq!(sel.picked, vec![CompletedKey::Task("t1".into())]);
        sel.sync_order(&[]);
        assert!(!sel.is_active());
        assert!(sel.picked.is_empty());
    }

    #[test]
    fn finished_archive_filters_out_pinned_running_busy_terminal_and_active_subtrees() {
        let mut sessions = vec![
            finished_session("idle-root", None, "/proj"), // 0: archivable
            finished_session("pinned", None, "/proj"),    // 1: pinned -> excluded
            finished_session("running", None, "/proj"),   // 2: running -> excluded
            finished_session("parent-busy", None, "/proj"), // 3: child is running -> excluded
            finished_session("child-run", Some("parent-busy"), "/proj"), // 4
            finished_session("busy-term", None, "/proj"), // 5: busy terminal -> excluded
            finished_session("parent-idle", None, "/proj"), // 6: idle subtree -> archivable
            finished_session("child-idle", Some("parent-idle"), "/proj"), // 7: covered by root 6
        ];
        sessions[1].pinned = true;
        sessions[2].running = true;
        sessions[4].running = true;

        let is_busy = |idx: usize| idx == 5;
        assert!(is_finished_archivable_session(0, &sessions, &is_busy));
        assert!(!is_finished_archivable_session(1, &sessions, &is_busy));
        assert!(!is_finished_archivable_session(2, &sessions, &is_busy));
        assert!(!is_finished_archivable_session(3, &sessions, &is_busy));
        assert!(!is_finished_archivable_session(5, &sessions, &is_busy));
        assert!(is_finished_archivable_session(6, &sessions, &is_busy));

        let part = partition_finished_candidates(&[0, 2, 3, 5, 6, 7], &sessions, is_busy);
        assert_eq!(part.archivable, vec![0, 6]);
        assert_eq!(part.skipped, 3);
    }
}
