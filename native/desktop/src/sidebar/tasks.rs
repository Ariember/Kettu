//! Sidebar workflow task rows and session worktree status badges / detail jumps.

use gpui::{Context, Div, Hsla, Role, SharedString, Stateful, Window, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;

use super::{
    Metrics, ROW_RADIUS, render_task_progress_ring, render_turn_dots, render_unread_dot,
    render_waiting_dot,
};
use crate::{
    Page, Session, Workbench,
    tasks_live::SidebarTask,
    ui::{Theme, col, icon, row},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorktreeBadgeKind {
    Ready,
    Pending,
    Muted,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorktreeBadge {
    pub(crate) kind: WorktreeBadgeKind,
    pub(crate) state: &'static str,
    pub(crate) branch: String,
}

impl WorktreeBadge {
    pub(crate) fn is_abnormal(&self) -> bool {
        self.kind != WorktreeBadgeKind::Ready
    }

    pub(crate) fn icon_name(&self) -> &'static str {
        match self.kind {
            WorktreeBadgeKind::Ready | WorktreeBadgeKind::Muted => "GitForkIcon",
            WorktreeBadgeKind::Pending => "Clock01Icon",
            WorktreeBadgeKind::Warning | WorktreeBadgeKind::Error => "AlertCircleIcon",
        }
    }

    pub(crate) fn color(&self, t: Theme) -> Hsla {
        match self.kind {
            WorktreeBadgeKind::Ready => t.c("shell-muted"),
            WorktreeBadgeKind::Pending => t.c("shell-accent"),
            WorktreeBadgeKind::Muted => t.c("shell-faint"),
            WorktreeBadgeKind::Warning => t.c("warning"),
            WorktreeBadgeKind::Error => t.c("danger"),
        }
    }

    pub(crate) fn status_label(&self, t: Theme) -> &'static str {
        match self.state {
            "setup-failed" => t.tr("Worktree setup failed", "工作树初始化失败"),
            "missing" => t.tr("Worktree missing", "工作树缺失"),
            "gone" => t.tr("Worktree gone", "工作树已丢失"),
            "removed" => t.tr("Worktree removed", "工作树已移除"),
            "creating" => t.tr("Creating worktree", "正在创建工作树"),
            "setup" => t.tr("Setting up worktree", "正在初始化工作树"),
            "ready" => t.tr("Worktree", "工作树"),
            _ => t.tr("Worktree issue", "工作树异常"),
        }
    }

    pub(crate) fn menu_label(&self, t: Theme) -> &'static str {
        match self.state {
            "setup-failed" => t.tr(
                "Worktree details (setup failed)",
                "工作树详情（初始化失败）",
            ),
            "missing" => t.tr("Worktree details (missing)", "工作树详情（缺失）"),
            "gone" => t.tr("Worktree details (gone)", "工作树详情（已丢失）"),
            "removed" => t.tr("Worktree details (removed)", "工作树详情（已移除）"),
            "creating" | "setup" => t.tr("Worktree details (setting up)", "工作树详情（初始化中）"),
            "ready" => t.tr("Worktree details", "工作树详情"),
            _ => t.tr("Worktree details (issue)", "工作树详情（异常）"),
        }
    }

    pub(crate) fn tooltip_text(&self, t: Theme) -> String {
        format!("{} · {}", self.status_label(t), self.branch)
    }
}

/// Derive a sidebar worktree badge only when the session carries a complete worktree
/// record that `open_live_worktree_info` can safely inspect.
pub(crate) fn session_worktree_badge(session: &Session) -> Option<WorktreeBadge> {
    let wt = session.worktree.as_ref()?;
    let path = wt.path.trim();
    let branch = wt.branch.trim();
    if path.is_empty() || branch.is_empty() {
        return None;
    }
    let (kind, state) = match wt.state.trim() {
        "ready" => (WorktreeBadgeKind::Ready, "ready"),
        "creating" => (WorktreeBadgeKind::Pending, "creating"),
        "setup" => (WorktreeBadgeKind::Pending, "setup"),
        "setup-failed" => (WorktreeBadgeKind::Error, "setup-failed"),
        "missing" => (WorktreeBadgeKind::Warning, "missing"),
        "gone" => (WorktreeBadgeKind::Warning, "gone"),
        "removed" => (WorktreeBadgeKind::Muted, "removed"),
        _ => (WorktreeBadgeKind::Warning, "unknown"),
    };
    Some(WorktreeBadge {
        kind,
        state,
        branch: branch.to_owned(),
    })
}

pub(super) struct TaskRowParams<'a> {
    pub(super) task: SidebarTask<'a>,
    pub(super) scope: &'static str,
    pub(super) indented: bool,
    pub(super) subtitle: Option<String>,
    pub(super) is_active: bool,
    pub(super) completed_pick: bool,
    pub(super) m: Metrics,
}

fn render_error_dot(t: Theme) -> Div {
    row()
        .size(px(14.))
        .rounded_full()
        .bg(t.c("danger").opacity(0.18))
        .justify_center()
        .flex_shrink_0()
        .child(div().size(px(8.)).rounded_full().bg(t.c("danger")))
}

fn render_question_badge(t: Theme) -> Div {
    row()
        .size(px(16.))
        .rounded_full()
        .bg(t.c("warning").opacity(0.16))
        .justify_center()
        .flex_shrink_0()
        .child(icon("HelpCircleIcon", 11.5, t.c("warning")))
}

fn sidebar_task_question_line(question: Option<&str>) -> Option<String> {
    let single = question?.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.is_empty() {
        return None;
    }
    const MAX_CHARS: usize = 96;
    if single.chars().count() > MAX_CHARS {
        let truncated: String = single.chars().take(MAX_CHARS - 1).collect();
        Some(format!("{truncated}…"))
    } else {
        Some(single)
    }
}

fn sidebar_task_subtitle(
    base: Option<String>,
    has_question: bool,
    question: Option<&str>,
    t: Theme,
) -> Option<String> {
    if !has_question {
        return base;
    }
    let q_line = sidebar_task_question_line(question);
    let label = t.tr("Question", "有提问");
    let q_text = match q_line {
        Some(q) => {
            if t.zh {
                format!("{label}：{q}")
            } else {
                format!("{label}: {q}")
            }
        }
        None => t.tr("Waiting for your answer", "等待回答").to_owned(),
    };
    match base {
        Some(sub) if !sub.trim().is_empty() => Some(format!("{sub} · {q_text}")),
        _ => Some(q_text),
    }
}

fn sidebar_task_tooltip(
    workflow_name: &str,
    progress_text: Option<&str>,
    has_question: bool,
    question: Option<&str>,
    t: Theme,
) -> String {
    let mut base = match progress_text {
        Some(prog) => format!("{workflow_name} · {prog}"),
        None => workflow_name.to_owned(),
    };
    if has_question {
        let q_part = match sidebar_task_question_line(question) {
            Some(q) if t.zh => format!("等待回答：{q}"),
            Some(q) => format!("Question: {q}"),
            None => t.tr("Waiting for your answer", "等待回答").to_owned(),
        };
        base.push_str(" · ");
        base.push_str(&q_part);
    }
    base
}

impl Workbench {
    /// Switch to the exact target session if needed, verify it became active and still
    /// owns a valid worktree, and open the live worktree panel.
    pub(crate) fn open_session_worktree_info(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_session_worktree_panel(index, false, window, cx);
    }

    /// Switch to the exact target session and open the worktree panel directly into
    /// the upstream-matching Remove worktree confirmation card.
    pub(crate) fn open_session_worktree_remove(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_session_worktree_panel(index, true, window, cx);
    }

    fn open_session_worktree_panel(
        &mut self,
        index: usize,
        open_remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() {
            self.notice(crate::host::live::label("unsupported_op", self.theme), cx);
            return;
        }
        if !self.services_ready() {
            self.notice(
                self.theme.tr(
                    "Local host is disconnected. Cannot inspect worktree.",
                    "本机主机已断开，无法查看工作树详情。",
                ),
                cx,
            );
            return;
        }
        let Some(session) = self.sessions.get(index) else {
            return;
        };
        if !session.session_available() || session_worktree_badge(session).is_none() {
            self.notice(
                self.theme.tr(
                    "This session is not using an isolated worktree.",
                    "当前会话未使用独立工作树。",
                ),
                cx,
            );
            return;
        }
        if self.active != index || self.page != Page::Chat {
            self.open_session(index, window, cx);
        }
        if self.active != index
            || self
                .sessions
                .get(index)
                .and_then(session_worktree_badge)
                .is_none()
        {
            return;
        }
        if open_remove {
            self.open_live_worktree_remove(window, cx);
        } else {
            self.open_live_worktree_info(window, cx);
        }
    }

    pub(super) fn render_worktree_badge(
        &self,
        index: usize,
        scope: &'static str,
        badge: &WorktreeBadge,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let tip = SharedString::from(badge.tooltip_text(t));
        let aria = tip.clone();
        let chip = t.c("shell-chip");
        let color = badge.color(t);
        let abnormal = badge.is_abnormal();
        let pill_bg = match badge.kind {
            WorktreeBadgeKind::Error => Some(t.c("danger").opacity(0.14)),
            WorktreeBadgeKind::Warning => Some(t.c("warning").opacity(0.14)),
            _ => None,
        };
        row()
            .id(SharedString::from(format!("sess-wt:{scope}:{index}")))
            .role(Role::Button)
            .aria_label(aria)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .size(px(20.))
            .rounded(px(5.))
            .justify_center()
            .flex_shrink_0()
            .cursor_pointer()
            .focusable()
            .tab_stop(false)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .when_some(pill_bg, |el, bg| el.bg(bg))
            .hover(move |s| s.bg(chip))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.sidebar.close_popups();
                this.open_session_worktree_info(index, window, cx);
            }))
            .child(icon(
                badge.icon_name(),
                if abnormal { 13. } else { 12.5 },
                color,
            ))
    }

    pub(super) fn render_sidebar_task_row(
        &self,
        params: TaskRowParams<'_>,
        cx: &mut Context<Self>,
    ) -> super::row_focus::Button {
        let t = self.theme;
        let task = params.task;
        let scope = params.scope;
        let m = params.m;
        let has_question = task.active && self.live_tasks.task_has_question(task.id);
        let active_question = task
            .active
            .then(|| self.live_tasks.task_question(task.id))
            .flatten();
        let subtitle = sidebar_task_subtitle(params.subtitle, has_question, active_question, t);
        let has_sub = subtitle.is_some();
        let task_id = task.id.to_owned();
        let completed_pick = params.completed_pick;
        let completed_selecting =
            completed_pick && self.sidebar.completed_selection.borrow().is_active();
        let completed_picked = completed_pick
            && self.sidebar.completed_selection.borrow().contains(
                &super::completed_archive::CompletedKey::Task(task_id.clone()),
            );
        let is_selected = params.is_active || completed_picked;
        let row_fg = if is_selected || task.unread {
            t.c("shell-ink")
        } else {
            t.c("shell-row")
        };
        let hover = super::HoveredItem::Task(task_id.clone(), scope);
        let progress_text =
            (task.step_total > 0).then(|| format!("{}/{}", task.step_done, task.step_total));
        let tooltip_text = SharedString::from(sidebar_task_tooltip(
            task.workflow_name,
            progress_text.as_deref(),
            has_question,
            active_question,
            t,
        ));
        let aria_title = SharedString::from(task.title.to_owned());

        let indicator = if task.error {
            Some(render_error_dot(t).into_any_element())
        } else if has_question {
            Some(render_question_badge(t).into_any_element())
        } else if task.needs_you {
            Some(render_waiting_dot(t).into_any_element())
        } else if task.running {
            Some(render_turn_dots(
                SharedString::from(format!("task-turn:{scope}:{}", task.id)),
                t,
            ))
        } else if task.unread {
            Some(render_unread_dot(t).into_any_element())
        } else {
            None
        };
        let has_end = progress_text.is_some() || indicator.is_some() || completed_selecting;

        row()
            .id(SharedString::from(format!("task-row:{scope}:{}", task.id)))
            .role(Role::Button)
            .aria_label(aria_title)
            .aria_selected(is_selected)
            .when(task.error, |el| el.aria_description(t.tr("Error", "异常")))
            .when(!task.error && has_question, |el| {
                el.aria_description(t.tr("Waiting for your answer", "等待回答"))
            })
            .when(!task.error && !has_question && task.needs_you, |el| {
                el.aria_description(t.tr("Waiting for you", "等你处理"))
            })
            .when(!task.error && !task.needs_you && task.running, |el| {
                el.aria_description(t.tr("Running", "运行中"))
            })
            .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
            .w_full()
            .mt(m.nav_gap)
            .when(!has_sub, |el| el.h(m.row_h))
            .when(has_sub, |el| {
                el.min_h(m.text(44.)).py(m.snap(5.0)).items_start()
            })
            .pl(if params.indented {
                m.indent_pad
            } else {
                m.row_pad
            })
            .pr(m.row_pad)
            .rounded(px(crate::settings::themes::radius(
                "sidebar-item-radius",
                ROW_RADIUS,
            )))
            .flex_shrink_0()
            .cursor_pointer()
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .text_color(row_fg)
            .when(is_selected, |el| el.bg(t.c("shell-select")))
            .when(!is_selected, |el| {
                el.hover(|s| s.text_color(t.c("shell-ink")))
                    .when(self.sidebar.hovered.as_ref() == Some(&hover), |el| {
                        el.child(self.sidebar.hover_fill.target())
                    })
                    .on_hover(cx.listener(move |this, &over, _, cx| {
                        this.set_hovered(hover.clone(), over, cx)
                    }))
            })
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                this.sidebar.close_popups();
                if completed_pick
                    && this.handle_completed_row_click(
                        Some(super::completed_archive::CompletedKey::Task(
                            task_id.clone(),
                        )),
                        ev.modifiers(),
                        cx,
                    )
                {
                    cx.stop_propagation();
                    return;
                }
                this.hide_archives();
                this.open_live_tasks(Some(task_id.clone()), window, cx);
            }))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .child(
                        row()
                            .w_full()
                            .min_w_0()
                            .gap(m.snap(8.0))
                            .child(row().size(px(16.)).justify_center().flex_shrink_0().child(
                                render_task_progress_ring(
                                    task.step_done,
                                    task.step_total,
                                    task.needs_you || task.error,
                                    task.running,
                                    t,
                                ),
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(task.unread && !params.is_active, |el| {
                                        el.font_weight(crate::ui::text_medium(task.title))
                                    })
                                    .child(task.title.to_owned()),
                            ),
                    )
                    .when_some(subtitle, |el, sub| {
                        el.child(
                            div()
                                .pl(m.snap(24.0))
                                .mt(m.snap(2.))
                                .min_w_0()
                                .truncate()
                                .text_size(m.text(11.5))
                                .line_height(m.text(16.))
                                .text_color(if has_question && !task.error {
                                    t.c("warning")
                                } else {
                                    t.c("shell-faint")
                                })
                                .child(sub),
                        )
                    }),
            )
            .when(has_end, |el| {
                el.child(
                    row()
                        .ml(m.snap(6.0))
                        .gap(m.snap(6.0))
                        .flex_shrink_0()
                        .when_some(progress_text, |end, prog| {
                            end.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(m.text(11.5))
                                    .text_color(t.c("shell-faint"))
                                    .child(prog),
                            )
                        })
                        .when_some(indicator, |end, mark| end.child(mark))
                        .when(completed_selecting, |end| {
                            end.child(super::completed_archive::render_completed_pick_mark(
                                completed_picked,
                                true,
                                t,
                            ))
                        }),
                )
            })
            .map(|button| {
                self.sidebar
                    .row_focus
                    .row(button, super::FocusRow::Item, params.is_active, cx)
            })
    }

    pub(super) fn render_tasks_load_error_strip(
        &self,
        id: &'static str,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let label = self
            .live_tasks
            .list_error_label(t)
            .unwrap_or_else(|| t.tr("Tasks unavailable", "任务加载失败"));
        row()
            .id(id)
            .w_full()
            .mt(m.snap(4.0))
            .px(m.row_pad)
            .py(m.snap(4.0))
            .gap(px(6.))
            .rounded(px(6.))
            .bg(t.c("danger").opacity(0.08))
            .justify_between()
            .flex_shrink_0()
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.))
                    .child(icon("AlertCircleIcon", 12.5, t.c("danger")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("shell-muted"))
                            .child(label),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id}-retry")))
                    .role(Role::Button)
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(|s| s.bg(t.c("control-on-tint")))
                    .text_size(px(11.5))
                    .text_color(t.c("shell-ink"))
                    .hover(|s| s.bg(t.c("shell-hover")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_live_tasks(cx);
                    }))
                    .child(t.tr("Retry", "重试")),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::worktree::SessionWorktree;

    fn session_with_worktree(state: &str, path: &str, branch: &str) -> Session {
        let mut session = Session::new("/work/repo".into(), "Test", "Codex", Vec::new());
        session.worktree = Some(SessionWorktree {
            branch: branch.into(),
            path: path.into(),
            cwd: None,
            base: "main".into(),
            state: state.into(),
        });
        session
    }

    #[test]
    fn worktree_badge_classifies_all_states_and_rejects_incomplete_metadata() {
        let plain = Session::new("/work/repo".into(), "Plain", "Codex", Vec::new());
        assert!(session_worktree_badge(&plain).is_none());

        let incomplete_path = session_with_worktree("ready", "   ", "kettu/fix");
        assert!(session_worktree_badge(&incomplete_path).is_none());

        let incomplete_branch = session_with_worktree("setup-failed", "/wt/a", "");
        assert!(session_worktree_badge(&incomplete_branch).is_none());

        let ready = session_worktree_badge(&session_with_worktree("ready", "/wt/a", "kettu/ok"))
            .expect("ready badge");
        assert_eq!(ready.kind, WorktreeBadgeKind::Ready);
        assert!(!ready.is_abnormal());

        let failed =
            session_worktree_badge(&session_with_worktree("setup-failed", "/wt/a", "kettu/bad"))
                .expect("failed badge");
        assert_eq!(failed.kind, WorktreeBadgeKind::Error);
        assert!(failed.is_abnormal());
        assert_eq!(failed.icon_name(), "AlertCircleIcon");

        for warn_state in ["missing", "gone", "unexpected-state"] {
            let badge =
                session_worktree_badge(&session_with_worktree(warn_state, "/wt/a", "kettu/w"))
                    .expect("warning badge");
            assert_eq!(badge.kind, WorktreeBadgeKind::Warning);
            assert!(badge.is_abnormal());
        }

        for pending_state in ["creating", "setup"] {
            let badge =
                session_worktree_badge(&session_with_worktree(pending_state, "/wt/a", "kettu/p"))
                    .expect("pending badge");
            assert_eq!(badge.kind, WorktreeBadgeKind::Pending);
            assert!(badge.is_abnormal());
        }

        let removed =
            session_worktree_badge(&session_with_worktree("removed", "/wt/a", "kettu/old"))
                .expect("removed badge");
        assert_eq!(removed.kind, WorktreeBadgeKind::Muted);
        assert!(removed.is_abnormal());
    }

    #[test]
    fn sidebar_task_question_subtitle_and_tooltip_format_en_and_zh() {
        let en = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let zh = Theme {
            dark: true,
            zh: true,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };

        assert_eq!(sidebar_task_subtitle(None, false, None, en), None);
        assert_eq!(
            sidebar_task_subtitle(Some("demo-repo".into()), false, None, en).as_deref(),
            Some("demo-repo")
        );
        assert_eq!(
            sidebar_task_subtitle(None, true, Some("Pick DB?\nSQLite or PG"), en).as_deref(),
            Some("Question: Pick DB? SQLite or PG")
        );
        assert_eq!(
            sidebar_task_subtitle(
                Some("demo-repo".into()),
                true,
                Some("选择数据库？\nSQLite 还是 PG"),
                zh
            )
            .as_deref(),
            Some("demo-repo · 有提问：选择数据库？ SQLite 还是 PG")
        );
        assert_eq!(
            sidebar_task_subtitle(None, true, None, en).as_deref(),
            Some("Waiting for your answer")
        );
        assert_eq!(
            sidebar_task_subtitle(None, true, None, zh).as_deref(),
            Some("等待回答")
        );

        assert_eq!(
            sidebar_task_tooltip("Delivery", Some("1/3"), true, Some("Ship now?"), en),
            "Delivery · 1/3 · Question: Ship now?"
        );
        assert_eq!(
            sidebar_task_tooltip("交付流程", Some("1/3"), true, Some("现在发布吗？"), zh),
            "交付流程 · 1/3 · 等待回答：现在发布吗？"
        );
        assert_eq!(
            sidebar_task_tooltip("Delivery", None, true, None, en),
            "Delivery · Waiting for your answer"
        );
    }
}
