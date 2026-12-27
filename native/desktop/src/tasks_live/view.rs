use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, Hsla, SharedString, Stateful, div, prelude::*, px,
};
use gpui_component::{
    input::{Input, InputState},
    scroll::ScrollableElement as _,
};

use crate::{
    Workbench,
    host::live::{Availability, mark},
    pages::kit::{
        action_btn, agent_display_name, chip_btn, empty_card, pill_badge, seg_btn, seg_track,
        status_dot, surface_card,
    },
    ui::{Theme, col, icon, row},
};

use super::model::{
    CircuitBreakerKind, ConfirmAction, ConfirmKind, DetailTab, ListFilter, RoundView, StepBy,
    StepMode, StepSessionMessage, StepState, StepSubPane, StuckReason, TaskDeliverable, TaskNeed,
    TaskStatus, TaskSummary, TaskView, WorkflowStep, blocked_reason_text, error_label,
    format_timestamp, is_live_round_state, is_reopenable_round_state, latest_round_for_step,
    round_state_label, session_status_label, status_label, step_mode_label, step_state_label,
    step_title, stuck_reason_text, workflow_parallel_stages,
};

const NARROW_BREAKPOINT: f32 = 760.0;

#[derive(Clone, Copy)]
struct ActionCtx {
    ready: bool,
    busy: bool,
}

pub(super) fn render_tasks_view(
    wb: &Workbench,
    width: f32,
    height: f32,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = wb.theme;
    let narrow = width < NARROW_BREAKPOINT;

    let topbar = render_topbar(wb, width, cx);
    let banner = render_status_banner(wb, cx);

    let body = if wb.live.is_none() {
        col()
            .flex_1()
            .min_h_0()
            .p(px(20.0))
            .justify_center()
            .items_center()
            .child(empty_card(
                "FlowIcon",
                t.tr("Live host required", "需要连接本机主机"),
                t.tr(
                    "Tasks are available only when connected to a real local host.",
                    "任务列表和执行闭环仅在连接真实本机主机时可用。",
                ),
                t,
            ))
    } else if narrow {
        if wb.live_tasks.selected_task_id.is_some() {
            render_detail_pane(wb, true, cx)
        } else {
            render_list_pane(wb, true, cx)
        }
    } else {
        row()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_stretch()
            .overflow_hidden()
            .child(render_list_pane(wb, false, cx))
            .child(render_detail_pane(wb, false, cx))
    };

    col()
        .relative()
        .w(px(width.max(0.0)))
        .h(px(height.max(0.0)))
        .bg(t.c("bg-app"))
        .overflow_hidden()
        .child(topbar)
        .when_some(banner, |el, b| el.child(b))
        .child(body)
        .when_some(wb.render_task_archive_undo_toast(width, cx), |el, toast| {
            el.child(toast)
        })
        .into_any_element()
}

fn render_topbar(wb: &Workbench, width: f32, cx: &mut Context<Workbench>) -> Div {
    let t = wb.theme;
    let tight = width < 620.0;
    let ready = wb.services_ready();
    let needs_count = wb.live_tasks.needs_you_count();
    let loading = wb.live_tasks.list_loading() || wb.live_tasks.detail_loading();

    let left = row()
        .min_w_0()
        .flex_1()
        .gap(px(8.0))
        .child(
            action_btn(
                "tasks-back-overview",
                Some("ArrowLeft01Icon"),
                t.tr("Overview", "返回总览"),
                false,
                t,
            )
            .h(px(26.0))
            .text_size(px(12.0))
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_live_tasks(window, cx);
            })),
        )
        .child(
            div()
                .truncate()
                .text_size(px(14.0))
                .line_height(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.c("fill-ink"))
                .child(t.tr("Tasks", "任务")),
        )
        .when(needs_count > 0, |el| {
            let label = if t.zh {
                format!("{needs_count} 待处理")
            } else {
                format!("{needs_count} need you")
            };
            el.child(pill_badge(label, t.c("warning-tint"), t.c("warning")))
        });

    let right = row()
        .flex_none()
        .gap(px(6.0))
        .child(
            action_btn(
                "tasks-new-workflow",
                Some("Add01Icon"),
                t.tr("New task", "新建任务"),
                true,
                t,
            )
            .h(px(26.0))
            .text_size(px(12.0))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_live_workflows(window, cx);
            })),
        )
        .child(
            row()
                .id("tasks-refresh-btn")
                .justify_center()
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .when(!ready, |el| el.opacity(0.45))
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_live_tasks(cx);
                }))
                .child(icon(
                    "RefreshIcon",
                    14.0,
                    if loading {
                        t.c("info")
                    } else {
                        t.c("text-secondary")
                    },
                )),
        );

    row()
        .flex_none()
        .justify_between()
        .w_full()
        .h(px(44.0))
        .px(px(if tight { 12.0 } else { 16.0 }))
        .gap(px(8.0))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-app"))
        .child(left)
        .child(right)
}

fn render_status_banner(wb: &Workbench, cx: &mut Context<Workbench>) -> Option<Div> {
    let t = wb.theme;
    if !wb.services_ready() {
        return Some(
            row()
                .flex_none()
                .justify_between()
                .w_full()
                .px(px(16.0))
                .py(px(8.0))
                .gap(px(10.0))
                .border_b_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("warning-tint"))
                .child(
                    row()
                        .min_w_0()
                        .gap(px(8.0))
                        .child(icon("Alert02Icon", 14.0, t.c("warning")))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(t.c("warning"))
                                .child(t.tr(
                                    "Local host is disconnected. Task actions are unavailable until reconnected.",
                                    "本机主机已断开，恢复连接后可继续操作任务。",
                                )),
                        ),
                ),
        );
    }

    let err_code = wb
        .live_tasks
        .action_error
        .as_deref()
        .or(wb.live_tasks.list_error.as_deref())?;

    Some(
        row()
            .flex_none()
            .justify_between()
            .w_full()
            .px(px(16.0))
            .py(px(8.0))
            .gap(px(10.0))
            .border_b_1()
            .border_color(t.c("danger-border"))
            .bg(t.c("danger-tint"))
            .child(
                row()
                    .min_w_0()
                    .flex_1()
                    .gap(px(8.0))
                    .child(icon("Alert02Icon", 14.0, t.c("danger")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(t.c("danger"))
                            .child(error_label(err_code, t)),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(6.0))
                    .child(
                        action_btn(
                            "tasks-banner-retry",
                            Some("RefreshIcon"),
                            t.tr("Retry", "重试"),
                            false,
                            t,
                        )
                        .h(px(24.0))
                        .text_size(px(11.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_live_tasks(cx);
                        })),
                    )
                    .child(
                        row()
                            .id("tasks-banner-dismiss")
                            .justify_center()
                            .w(px(24.0))
                            .h(px(24.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.c("bg-hover")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.live_tasks.action_error = None;
                                this.live_tasks.list_error = None;
                                cx.notify();
                            }))
                            .child(icon("Cancel01Icon", 13.0, t.c("danger"))),
                    ),
            ),
    )
}

fn render_list_pane(wb: &Workbench, narrow: bool, cx: &mut Context<Workbench>) -> Div {
    let t = wb.theme;
    let filter = wb.live_tasks.filter;
    let all_count = wb.live_tasks.tasks.iter().filter(|x| !x.archived).count();
    let archived_count = wb.live_tasks.tasks.iter().filter(|x| x.archived).count();
    let running_count = wb.live_tasks.running_count();
    let needs_count = wb.live_tasks.needs_you_count();
    let ended_count = wb.live_tasks.ended_count();

    let filters = row()
        .flex_none()
        .flex_wrap()
        .gap(px(6.0))
        .px(px(12.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            chip_btn(
                "tasks-filter-all",
                format!("{} ({all_count})", t.tr("All", "全部")),
                filter == ListFilter::All,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_tasks.filter = ListFilter::All;
                cx.notify();
            })),
        )
        .child(
            chip_btn(
                "tasks-filter-running",
                format!("{} ({running_count})", t.tr("Running", "运行中")),
                filter == ListFilter::Running,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_tasks.filter = ListFilter::Running;
                cx.notify();
            })),
        )
        .child(
            chip_btn(
                "tasks-filter-needs",
                format!("{} ({needs_count})", t.tr("Needs you", "待处理")),
                filter == ListFilter::NeedsYou,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_tasks.filter = ListFilter::NeedsYou;
                cx.notify();
            })),
        )
        .child(
            chip_btn(
                "tasks-filter-ended",
                format!("{} ({ended_count})", t.tr("Ended", "已结束")),
                filter == ListFilter::Ended,
                t,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.live_tasks.filter = ListFilter::Ended;
                cx.notify();
            })),
        );

    let list_body = if !wb.live_tasks.loaded && wb.live_tasks.list_loading() {
        render_list_skeleton(t)
    } else if !wb.live_tasks.loaded && wb.live_tasks.list_error.is_some() {
        let code = wb
            .live_tasks
            .list_error
            .as_deref()
            .unwrap_or("request_failed");
        col().p(px(12.0)).gap(px(10.0)).child(
            empty_card(
                "Alert02Icon",
                t.tr("Failed to load tasks", "无法加载任务列表"),
                error_label(code, t),
                t,
            )
            .child(
                action_btn(
                    "tasks-list-retry",
                    Some("RefreshIcon"),
                    t.tr("Retry", "重试"),
                    false,
                    t,
                )
                .mt(px(6.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_live_tasks(cx);
                })),
            ),
        )
    } else if !wb.live_tasks.loaded {
        col().p(px(12.0)).gap(px(10.0)).child(
            empty_card(
                "FlowIcon",
                t.tr("Tasks not loaded", "任务列表尚未加载"),
                t.tr(
                    "Load the latest tasks from your local host.",
                    "点击下方按钮从本机主机重新加载任务列表。",
                ),
                t,
            )
            .child(
                action_btn(
                    "tasks-list-load-again",
                    Some("RefreshIcon"),
                    t.tr("Retry", "重新加载"),
                    false,
                    t,
                )
                .mt(px(6.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_live_tasks(cx);
                })),
            ),
        )
    } else {
        let visible_tasks: Vec<TaskSummary> = wb
            .live_tasks
            .filtered_tasks()
            .into_iter()
            .cloned()
            .collect();
        if visible_tasks.is_empty() {
            let (title, desc) = if all_count == 0 {
                (
                    t.tr("No tasks yet", "暂无任务"),
                    t.tr(
                        "Start a workflow to run multi-step requirements with reviews and handoffs.",
                        "从工作流发起新任务，按步骤推进并随时人工评审或接管。",
                    ),
                )
            } else {
                (
                    t.tr("No matching tasks", "当前筛选下无任务"),
                    t.tr(
                        "Switch the filter above to see other tasks.",
                        "切换上方筛选条件可查看其他状态的任务。",
                    ),
                )
            };
            col()
                .p(px(12.0))
                .child(
                    empty_card("FlowIcon", title, desc, t).when(all_count == 0, |el| {
                        el.child(
                            action_btn(
                                "tasks-empty-new",
                                Some("Add01Icon"),
                                t.tr("New task", "新建任务"),
                                true,
                                t,
                            )
                            .mt(px(6.0))
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.open_live_workflows(window, cx);
                                },
                            )),
                        )
                    }),
                )
        } else {
            let selected = wb.live_tasks.selected_task_id.as_deref();
            let mut items = col().p(px(10.0)).gap(px(8.0));
            for task in visible_tasks {
                let is_selected = selected == Some(task.id.as_str());
                items = items.child(render_task_card(&task, is_selected, t, cx));
            }
            items
        }
    };

    let mut pane = col().min_h_0().bg(t.c("bg-app")).overflow_hidden();
    if narrow {
        pane = pane.flex_1().w_full();
    } else {
        pane = pane
            .flex_none()
            .w(px(330.0))
            .border_r_1()
            .border_color(t.c("border-subtle"));
    }

    pane.child(filters)
        .child(
            col()
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(list_body),
        )
        .when(archived_count > 0, |el| {
            let label = if t.zh {
                format!("{archived_count} 个已归档任务 · 在设置中查看与恢复")
            } else if archived_count == 1 {
                "1 archived task · Restore in Settings".to_owned()
            } else {
                format!("{archived_count} archived tasks · Restore in Settings")
            };
            el.child(
                row()
                    .id("tasks-list-archived-link")
                    .flex_none()
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.0))
                    .gap(px(6.0))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings_archived_tasks(window, cx);
                    }))
                    .child(icon("Archive01Icon", 13.0, t.c("text-tertiary")))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("text-secondary"))
                            .child(label),
                    )
                    .child(icon("ArrowRight01Icon", 12.0, t.c("text-tertiary"))),
            )
        })
}

fn render_list_skeleton(t: Theme) -> Div {
    let mut stack = col().p(px(12.0)).gap(px(10.0));
    for idx in 0..4 {
        stack = stack.child(
            surface_card(t)
                .id(SharedString::from(format!("tasks-skel-{idx}")))
                .p(px(12.0))
                .gap(px(8.0))
                .child(
                    div()
                        .h(px(14.0))
                        .w(px(180.0))
                        .rounded(px(4.0))
                        .bg(t.c("bg-subtle")),
                )
                .child(
                    div()
                        .h(px(11.0))
                        .w(px(120.0))
                        .rounded(px(4.0))
                        .bg(t.c("bg-subtle")),
                )
                .child(
                    div()
                        .h(px(6.0))
                        .w_full()
                        .rounded(px(999.0))
                        .bg(t.c("bg-subtle")),
                ),
        );
    }
    stack
}

fn render_task_card(
    task: &TaskSummary,
    selected: bool,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    let (status_bg, status_fg) = task_status_colors(task.status, t);
    let task_id = task.id.clone();
    let wf_label = task
        .workflow_short_name
        .as_deref()
        .unwrap_or(&task.workflow_name);
    let progress_ratio = if task.step_total > 0 {
        (task.step_done as f32 / task.step_total as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let progress_pct = format!("{}%", (progress_ratio * 100.0).round() as usize);
    let updated = format_timestamp(task.updated_at, t.zh);

    col()
        .id(SharedString::from(format!("task-row-{}", task.id)))
        .p(px(11.0))
        .gap(px(7.0))
        .rounded(px(10.0))
        .border_1()
        .cursor_pointer()
        .border_color(if selected {
            t.c("border-strong")
        } else {
            t.c("border-subtle")
        })
        .bg(if selected {
            t.c("bg-selected")
        } else {
            t.c("bg-surface")
        })
        .hover(|s| s.bg(t.c("bg-hover")))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.select_live_task(task_id.clone(), window, cx);
        }))
        .child(
            row()
                .justify_between()
                .gap(px(6.0))
                .child(
                    row()
                        .min_w_0()
                        .flex_1()
                        .gap(px(6.0))
                        .when(task.unread, |el| {
                            el.child(status_dot(t.c("attention-dot"), 6.0))
                        })
                        .when(task.pinned, |el| {
                            el.child(icon("PinIcon", 12.0, t.c("text-secondary")))
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(task.title.clone()),
                        ),
                )
                .child(pill_badge(
                    status_label(task.status, t),
                    status_bg,
                    status_fg,
                )),
        )
        .child(
            row()
                .flex_wrap()
                .gap(px(6.0))
                .text_size(px(11.5))
                .text_color(t.c("text-secondary"))
                .child(
                    row()
                        .gap(px(4.0))
                        .child(icon("FlowIcon", 12.0, t.c("icon-default")))
                        .child(wf_label.to_owned()),
                )
                .when(!task.project_name.is_empty(), |el| {
                    el.child(div().text_color(t.c("text-tertiary")).child("·"))
                        .child(task.project_name.clone())
                })
                .when_some(task.branch.clone(), |el, branch| {
                    el.child(div().text_color(t.c("text-tertiary")).child("·"))
                        .child(
                            row()
                                .gap(px(3.0))
                                .child(icon("GitBranchIcon", 11.0, t.c("icon-default")))
                                .child(branch),
                        )
                }),
        )
        .child(
            row()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .h(px(5.0))
                                .rounded(px(999.0))
                                .bg(t.c("bg-subtle"))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(progress_ratio))
                                        .rounded(px(999.0))
                                        .bg(if task.error {
                                            t.c("danger")
                                        } else if task.needs_you {
                                            t.c("warning")
                                        } else if task.status == TaskStatus::Done {
                                            t.c("success")
                                        } else {
                                            t.c("primary-from")
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.0))
                                .text_color(t.c("text-tertiary"))
                                .child(format!(
                                    "{}/{} ({progress_pct})",
                                    task.step_done, task.step_total
                                )),
                        ),
                )
                .when(!updated.is_empty(), |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(t.c("text-tertiary"))
                            .child(updated),
                    )
                }),
        )
        .when(task.needs_you || task.error, |el| {
            let has_question = task.has_question_need();
            let question_preview = task
                .active_question()
                .map(|q| q.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|q| !q.is_empty());
            el.child(
                col()
                    .gap(px(4.0))
                    .child(
                        row()
                            .gap(px(6.0))
                            .when(has_question, |r| {
                                r.child(pill_badge(
                                    t.tr("Question", "等待回答"),
                                    t.c("warning-tint"),
                                    t.c("warning"),
                                ))
                            })
                            .when(task.needs_you && !has_question, |r| {
                                r.child(pill_badge(
                                    t.tr("Needs your action", "等待您处理"),
                                    t.c("warning-tint"),
                                    t.c("warning"),
                                ))
                            })
                            .when(task.error, |r| {
                                r.child(pill_badge(
                                    t.tr("Step error", "步骤异常"),
                                    t.c("danger-tint"),
                                    t.c("danger"),
                                ))
                            }),
                    )
                    .when_some(question_preview, |c, preview| {
                        c.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(t.c("text-secondary"))
                                .child(preview),
                        )
                    }),
            )
        })
}

fn render_detail_pane(wb: &Workbench, narrow: bool, cx: &mut Context<Workbench>) -> Div {
    let t = wb.theme;
    let Some(selected_id) = wb.live_tasks.selected_task_id.clone() else {
        return col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .p(px(24.0))
            .justify_center()
            .items_center()
            .child(empty_card(
                "FlowIcon",
                t.tr("Select a task", "选择一个任务"),
                t.tr(
                    "Inspect step progress, approve or send back reviews, submit human input, retry blocked steps, or pin step agents.",
                    "查看任务步骤进度、审批或附备注打回、提交人工输入、重试阻塞步骤，或固定步骤执行智能体。",
                ),
                t,
            ));
    };

    let Some(view) = wb
        .live_tasks
        .detail
        .as_ref()
        .filter(|d| d.summary.id == selected_id)
        .cloned()
    else {
        let content = if wb.live_tasks.detail_loading() {
            col()
                .p(px(20.0))
                .gap(px(12.0))
                .child(
                    div()
                        .h(px(20.0))
                        .w(px(240.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-subtle")),
                )
                .child(
                    div()
                        .h(px(14.0))
                        .w(px(360.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-subtle")),
                )
                .child(
                    div()
                        .h(px(96.0))
                        .w_full()
                        .rounded(px(10.0))
                        .bg(t.c("bg-subtle")),
                )
        } else if let Some(err) = wb.live_tasks.detail_error.as_deref() {
            let retry_id = selected_id.clone();
            col().p(px(20.0)).child(
                empty_card(
                    "Alert02Icon",
                    t.tr("Couldn’t load task detail", "无法加载任务详情"),
                    error_label(err, t),
                    t,
                )
                .child(
                    action_btn(
                        "tasks-detail-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        t,
                    )
                    .mt(px(6.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_live_task_detail(retry_id.clone(), cx);
                    })),
                ),
            )
        } else {
            let load_id = selected_id.clone();
            col().p(px(20.0)).child(
                empty_card(
                    "FlowIcon",
                    t.tr("Task detail not loaded", "任务详情尚未加载"),
                    t.tr(
                        "Load the latest task details from the host.",
                        "点击下方按钮从主机加载任务详情。",
                    ),
                    t,
                )
                .child(
                    action_btn(
                        "tasks-detail-load",
                        Some("RefreshIcon"),
                        t.tr("Load detail", "加载详情"),
                        false,
                        t,
                    )
                    .mt(px(6.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_live_task_detail(load_id.clone(), cx);
                    })),
                ),
            )
        };

        return col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(narrow, |el| el.child(render_narrow_back_bar(t, cx)))
            .child(content);
    };

    let active_step_id = wb
        .live_tasks
        .effective_step_id(&view)
        .map(str::to_owned)
        .unwrap_or_default();
    let tab = wb.live_tasks.detail_tab;
    let act = ActionCtx {
        ready: wb.services_ready(),
        busy: wb.live_tasks.action_busy(),
    };

    let header = render_detail_header(&view, wb, narrow, act, cx);
    let confirm_bar = render_confirm_action_bar(&view, wb, act, cx);
    let needs_banner = render_needs_summary_banner(&view, t, cx);
    let ended_banner = render_ended_summary_banner(&view, t, cx);
    let steps_strip = render_steps_strip(&view, &active_step_id, t, cx);
    let tab_bar = render_detail_tabs(&view, tab, t, cx);

    let tab_body = match tab {
        DetailTab::Steps => render_steps_tab(&view, &active_step_id, wb, act, cx),
        DetailTab::Timeline => render_timeline_tab(&view, wb, cx),
        DetailTab::Needs => render_needs_tab(&view, wb, act, cx),
        DetailTab::Deliverables => render_deliverables_tab(&view, wb, act, cx),
        DetailTab::Pin => render_pin_tab(&view, &active_step_id, wb, act, cx),
    };

    col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_hidden()
        .child(header)
        .when_some(confirm_bar, |el, b| el.child(b))
        .when_some(needs_banner, |el, b| el.child(b))
        .when_some(ended_banner, |el, b| el.child(b))
        .child(tab_bar)
        .child(
            col()
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .p(px(16.0))
                .gap(px(14.0))
                .child(steps_strip)
                .child(tab_body),
        )
}

fn render_narrow_back_bar(t: Theme, cx: &mut Context<Workbench>) -> Div {
    row()
        .flex_none()
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            action_btn(
                "tasks-narrow-back",
                Some("ArrowLeft01Icon"),
                t.tr("Back to list", "返回任务列表"),
                false,
                t,
            )
            .h(px(26.0))
            .text_size(px(12.0))
            .on_click(cx.listener(|this, _, window, cx| {
                this.back_to_live_tasks_list(window, cx);
            })),
        )
}

fn render_detail_header(
    view: &TaskView,
    wb: &Workbench,
    narrow: bool,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let disabled = !act.ready || act.busy;
    let (status_bg, status_fg) = task_status_colors(view.summary.status, t);
    let task_id_pin = view.summary.id.clone();
    let next_pinned = !view.summary.pinned;
    let task_id_unread = view.summary.id.clone();
    let next_unread = !view.summary.unread;
    let task_id_rename_start = view.summary.id.clone();
    let current_title_for_rename = view.summary.title.clone();
    let task_id_rename_save = view.summary.id.clone();
    let is_renaming = wb.live_tasks.renaming_task_id.as_deref() == Some(view.summary.id.as_str());
    let task_id_cancel = view.summary.id.clone();
    let task_id_delete = view.summary.id.clone();
    let task_id_archive = view.summary.id.clone();
    let task_id_save_wf = view.summary.id.clone();
    let task_id_publish_wf = view.summary.id.clone();
    let is_running = view.summary.status == TaskStatus::Running;
    let confirming_cancel = wb
        .live_tasks
        .confirm_action
        .as_ref()
        .is_some_and(|c| c.kind == ConfirmKind::Cancel && c.task_id == view.summary.id);
    let confirming_delete = wb
        .live_tasks
        .confirm_action
        .as_ref()
        .is_some_and(|c| c.kind == ConfirmKind::Delete && c.task_id == view.summary.id);
    let can_save_wf = view.summary.status == TaskStatus::Done
        && view.save_workflow.eligible
        && !view.workflow_steps.is_empty()
        && !view.summary.workflow_name.trim().is_empty()
        && view.save_workflow.saved.is_none();
    let can_publish_wf = view.summary.status == TaskStatus::Done && view.save_workflow.can_publish;
    let wf_saved_usable = view
        .save_workflow
        .saved
        .as_ref()
        .filter(|_| view.save_workflow.eligible)
        .map(|s| s.usable);

    col()
        .flex_none()
        .w_full()
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .when(narrow, |el| el.child(render_narrow_back_bar(t, cx)))
        .child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(10.0))
                .px(px(16.0))
                .py(px(12.0))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(4.0))
                        .child(if is_renaming && wb.live_tasks.rename_input.is_some() {
                            row()
                                .min_w_0()
                                .flex_wrap()
                                .gap(px(6.0))
                                .when_some(wb.live_tasks.rename_input.as_ref(), |el, inp| {
                                    el.child(
                                        div()
                                            .w(px(220.0))
                                            .min_w(px(140.0))
                                            .child(render_input_box(inp, t)),
                                    )
                                })
                                .child(
                                    action_btn(
                                        "tasks-rename-save",
                                        Some("Tick02Icon"),
                                        t.tr("Save", "保存"),
                                        true,
                                        t,
                                    )
                                    .h(px(26.0))
                                    .text_size(px(12.0))
                                    .when(disabled, |btn| btn.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.commit_live_task_rename(
                                                task_id_rename_save.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    action_btn(
                                        "tasks-rename-cancel",
                                        None,
                                        t.tr("Cancel", "取消"),
                                        false,
                                        t,
                                    )
                                    .h(px(26.0))
                                    .text_size(px(12.0))
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.cancel_live_task_rename(cx);
                                        },
                                    )),
                                )
                        } else {
                            row()
                                .min_w_0()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(15.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.c("fill-ink"))
                                        .child(view.summary.title.clone()),
                                )
                                .child(
                                    action_btn(
                                        "tasks-rename-btn",
                                        Some("Edit02Icon"),
                                        t.tr("Rename", "重命名"),
                                        false,
                                        t,
                                    )
                                    .h(px(22.0))
                                    .text_size(px(11.0))
                                    .when(disabled, |btn| btn.opacity(0.5))
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.start_live_task_rename(
                                                task_id_rename_start.clone(),
                                                current_title_for_rename.clone(),
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(pill_badge(
                                    status_label(view.summary.status, t),
                                    status_bg,
                                    status_fg,
                                ))
                        })
                        .child(
                            row()
                                .flex_wrap()
                                .gap(px(8.0))
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(
                                    row()
                                        .gap(px(4.0))
                                        .child(icon("FlowIcon", 12.5, t.c("icon-default")))
                                        .child(view.summary.workflow_name.clone()),
                                )
                                .when(!view.summary.project_name.is_empty(), |el| {
                                    el.child(div().text_color(t.c("text-tertiary")).child("·"))
                                        .child(view.summary.project_name.clone())
                                })
                                .when_some(view.summary.branch.clone(), |el, branch| {
                                    el.child(div().text_color(t.c("text-tertiary")).child("·"))
                                        .child(
                                            row()
                                                .gap(px(3.0))
                                                .child(icon(
                                                    "GitBranchIcon",
                                                    12.0,
                                                    t.c("icon-default"),
                                                ))
                                                .child(branch),
                                        )
                                }),
                        ),
                )
                .child(
                    row()
                        .flex_none()
                        .flex_wrap()
                        .gap(px(6.0))
                        .when(can_save_wf, |el| {
                            el.child(
                                action_btn(
                                    "tasks-header-save-wf",
                                    Some("FlowIcon"),
                                    t.tr("Save as my workflow", "保存为我的工作流"),
                                    false,
                                    t,
                                )
                                .h(px(26.0))
                                .text_size(px(12.0))
                                .when(disabled, |btn| btn.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.submit_live_task_save_workflow(
                                            task_id_save_wf.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        })
                        .when(can_publish_wf, |el| {
                            el.child(
                                action_btn(
                                    "tasks-header-publish-wf",
                                    Some("Store01Icon"),
                                    t.tr("Publish", "发布到市场"),
                                    false,
                                    t,
                                )
                                .h(px(26.0))
                                .text_size(px(12.0))
                                .when(disabled, |btn| btn.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.submit_live_task_publish_workflow(
                                            task_id_publish_wf.clone(),
                                            cx,
                                        );
                                    },
                                )),
                            )
                        })
                        .when_some(wf_saved_usable, |el, usable| {
                            el.child(
                                action_btn(
                                    "tasks-header-open-wf",
                                    Some(if usable {
                                        "CheckmarkCircle02Icon"
                                    } else {
                                        "Alert02Icon"
                                    }),
                                    if usable {
                                        t.tr("Saved · Workflows", "已保存 · 工作流")
                                    } else {
                                        t.tr("Saved (pending) · Workflows", "已存待批准 · 工作流")
                                    },
                                    false,
                                    t,
                                )
                                .h(px(26.0))
                                .text_size(px(12.0))
                                .text_color(if usable {
                                    t.c("success")
                                } else {
                                    t.c("warning")
                                })
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_live_workflows(window, cx);
                                    },
                                )),
                            )
                        })
                        .child(
                            action_btn(
                                "tasks-toggle-pin",
                                Some("PinIcon"),
                                if view.summary.pinned {
                                    t.tr("Unpin", "取消置顶")
                                } else {
                                    t.tr("Pin", "置顶")
                                },
                                false,
                                t,
                            )
                            .h(px(26.0))
                            .text_size(px(12.0))
                            .when(disabled, |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.toggle_live_task_pinned(
                                        task_id_pin.clone(),
                                        next_pinned,
                                        cx,
                                    );
                                },
                            )),
                        )
                        .child(
                            action_btn(
                                "tasks-toggle-unread",
                                Some("Tick02Icon"),
                                if view.summary.unread {
                                    t.tr("Mark read", "标为已读")
                                } else {
                                    t.tr("Mark unread", "标为未读")
                                },
                                false,
                                t,
                            )
                            .h(px(26.0))
                            .text_size(px(12.0))
                            .when(disabled, |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.toggle_live_task_unread(
                                        task_id_unread.clone(),
                                        next_unread,
                                        cx,
                                    );
                                },
                            )),
                        )
                        .when(is_running && !confirming_cancel, |el| {
                            el.child(
                                action_btn(
                                    "tasks-request-cancel",
                                    Some("Cancel01Icon"),
                                    t.tr("Cancel task", "取消任务"),
                                    false,
                                    t,
                                )
                                .h(px(26.0))
                                .text_size(px(12.0))
                                .text_color(t.c("danger"))
                                .when(disabled, |btn| btn.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.stage_cancel_task(task_id_cancel.clone(), cx);
                                    },
                                )),
                            )
                        })
                        .when(!is_running && !view.summary.archived, |el| {
                            el.child(
                                action_btn(
                                    "tasks-archive-btn",
                                    Some("Archive01Icon"),
                                    t.tr("Archive", "归档"),
                                    false,
                                    t,
                                )
                                .h(px(26.0))
                                .text_size(px(12.0))
                                .when(disabled, |btn| btn.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.archive_live_task(task_id_archive.clone(), cx);
                                    },
                                )),
                            )
                        })
                        .when(view.summary.archived, |el| {
                            let tid_restore = view.summary.id.clone();
                            let archived_label = match view.summary.archived_at {
                                Some(ts) => format!(
                                    "{} · {}",
                                    t.tr("Archived", "已归档"),
                                    format_timestamp(ts, t.zh)
                                ),
                                None => t.tr("Archived", "已归档").to_owned(),
                            };
                            el.child(pill_badge(
                                archived_label,
                                t.c("warning-tint"),
                                t.c("warning"),
                            ))
                            .child(
                                action_btn(
                                    "tasks-restore-btn",
                                    Some("Undo02Icon"),
                                    t.tr("Restore", "恢复"),
                                    true,
                                    t,
                                )
                                .h(px(26.0))
                                .text_size(px(12.0))
                                .when(disabled, |btn| btn.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.restore_live_task(tid_restore.clone(), cx);
                                    },
                                )),
                            )
                        })
                        .when(!is_running && !confirming_delete, |el| {
                            el.child(
                                action_btn(
                                    "tasks-request-delete",
                                    Some("Delete02Icon"),
                                    t.tr("Delete", "删除"),
                                    false,
                                    t,
                                )
                                .h(px(26.0))
                                .text_size(px(12.0))
                                .text_color(t.c("danger"))
                                .when(disabled, |btn| btn.opacity(0.5))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.stage_delete_task(task_id_delete.clone(), cx);
                                    },
                                )),
                            )
                        }),
                ),
        )
}

fn render_confirm_action_bar(
    view: &TaskView,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    let confirm: &ConfirmAction = wb
        .live_tasks
        .confirm_action
        .as_ref()
        .filter(|c| c.task_id == view.summary.id)?;
    let t = wb.theme;
    let (bg, border, accent) = (t.c("danger-tint"), t.c("danger-border"), t.c("danger"));

    let (summary, confirm_label) = match confirm.kind {
        ConfirmKind::Cancel => {
            let msg = if let Some(branch) = view.summary.branch.as_deref() {
                if t.zh {
                    format!(
                        "确认取消此运行中的任务？当前执行中的步骤将停止，分支 {branch} 会保留。"
                    )
                } else {
                    format!(
                        "Cancel this running task? Active steps will stop; branch {branch} will be kept."
                    )
                }
            } else {
                t.tr(
                    "Cancel this running task? Active steps will stop immediately.",
                    "确认取消此运行中的任务？当前执行中的步骤将立即停止。",
                )
                .to_owned()
            };
            (msg, t.tr("Confirm cancel", "确认取消"))
        }
        ConfirmKind::Delete => {
            let msg = if let Some(branch) = view.summary.branch.as_deref() {
                if t.zh {
                    format!("确认删除该已结束任务及其各步骤会话（分支 {branch}）？此操作不可撤销。")
                } else {
                    format!(
                        "Delete this ended task and its step sessions (branch {branch})? This cannot be undone."
                    )
                }
            } else {
                t.tr(
                    "Delete this ended task and its step sessions? This cannot be undone.",
                    "确认删除该已结束任务及其各步骤会话？此操作不可撤销。",
                )
                .to_owned()
            };
            (msg, t.tr("Confirm delete", "确认删除"))
        }
    };
    let show_archive_instead = confirm.kind == ConfirmKind::Delete && !view.summary.archived;
    let tid_archive_instead = view.summary.id.clone();

    Some(
        row()
            .flex_none()
            .justify_between()
            .flex_wrap()
            .gap(px(10.0))
            .px(px(16.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(border)
            .bg(bg)
            .child(
                row()
                    .min_w_0()
                    .flex_1()
                    .gap(px(8.0))
                    .child(icon("Alert02Icon", 14.5, accent))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(accent)
                            .child(summary),
                    ),
            )
            .child(
                row()
                    .flex_none()
                    .flex_wrap()
                    .gap(px(6.0))
                    .when(show_archive_instead, |el| {
                        el.child(
                            action_btn(
                                "tasks-confirm-archive-instead",
                                Some("Archive01Icon"),
                                t.tr("Archive instead", "改为归档"),
                                false,
                                t,
                            )
                            .h(px(26.0))
                            .text_size(px(12.0))
                            .when(!act.ready || act.busy, |btn| btn.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.live_tasks.confirm_action = None;
                                    this.archive_live_task(tid_archive_instead.clone(), cx);
                                },
                            )),
                        )
                    })
                    .child(
                        action_btn(
                            "tasks-confirm-abort",
                            None,
                            t.tr("Cancel", "取消"),
                            false,
                            t,
                        )
                        .h(px(26.0))
                        .text_size(px(12.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.live_tasks.confirm_action = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        action_btn(
                            "tasks-confirm-exec",
                            Some("Alert02Icon"),
                            confirm_label,
                            true,
                            t,
                        )
                        .h(px(26.0))
                        .text_size(px(12.0))
                        .bg(t.c("danger"))
                        .when(!act.ready || act.busy, |el| el.opacity(0.5))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_live_task_action(cx);
                        })),
                    ),
            ),
    )
}

fn render_needs_summary_banner(
    view: &TaskView,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if view.summary.status != TaskStatus::Running || view.needs.is_empty() {
        return None;
    }
    let count = view.needs.len();
    let first_step = view.needs[0].step_id().to_owned();
    let single_question = count == 1
        && matches!(
            &view.needs[0],
            TaskNeed::Asking {
                question: Some(q),
                ..
            } if !q.trim().is_empty()
        );
    let msg = if single_question {
        t.tr(
            "1 step has a question waiting for your answer.",
            "有 1 项步骤正在等待您回答提问。",
        )
        .to_owned()
    } else if t.zh {
        format!("有 {count} 项步骤等待您的评审、输入或处理。")
    } else if count == 1 {
        "1 step is waiting for your review, input, or action.".to_owned()
    } else {
        format!("{count} steps are waiting for your review, input, or action.")
    };

    Some(
        row()
            .flex_none()
            .justify_between()
            .gap(px(10.0))
            .px(px(16.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("warning-tint"))
            .child(
                row()
                    .min_w_0()
                    .flex_1()
                    .gap(px(8.0))
                    .child(icon("Alert02Icon", 14.0, t.c("warning")))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("warning"))
                            .child(msg),
                    ),
            )
            .child(
                action_btn(
                    "tasks-jump-needs",
                    None,
                    t.tr("Handle now", "去处理"),
                    false,
                    t,
                )
                .h(px(24.0))
                .text_size(px(11.5))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_live_task_step(
                        first_step.clone(),
                        Some(DetailTab::Needs),
                        window,
                        cx,
                    );
                })),
            ),
    )
}

fn render_ended_summary_banner(
    view: &TaskView,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if view.summary.status == TaskStatus::Running {
        return None;
    }
    let text = match view.summary.status {
        TaskStatus::Done => match view.summary.branch.as_deref() {
            Some(branch) if t.zh => format!("任务已完成，产出位于分支 {branch}。"),
            Some(branch) => format!("Task completed on branch {branch}."),
            None => t.tr("Task completed.", "任务已完成。").to_owned(),
        },
        TaskStatus::Dropped => t
            .tr("Task stopped before completion.", "任务已提前终止。")
            .to_owned(),
        TaskStatus::Cancelled => t.tr("Task was cancelled.", "任务已取消。").to_owned(),
        TaskStatus::Running => unreachable!(),
    };
    let tone = if view.summary.status == TaskStatus::Done {
        t.c("success")
    } else {
        t.c("text-secondary")
    };
    let deliv_count = view.deliverables.len();
    Some(
        row()
            .flex_none()
            .justify_between()
            .flex_wrap()
            .gap(px(8.0))
            .px(px(16.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .bg(if view.summary.status == TaskStatus::Done {
                t.c("success-tint")
            } else {
                t.c("bg-subtle")
            })
            .child(
                row()
                    .gap(px(7.0))
                    .child(icon(
                        if view.summary.status == TaskStatus::Done {
                            "CheckmarkCircle02Icon"
                        } else {
                            "Alert02Icon"
                        },
                        14.0,
                        tone,
                    ))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tone)
                            .child(text),
                    ),
            )
            .when(deliv_count > 0, |el| {
                el.child(
                    action_btn(
                        "tasks-ended-open-deliv",
                        Some("File01Icon"),
                        if t.zh {
                            format!("查看 {deliv_count} 项交付物")
                        } else {
                            format!("View {deliv_count} deliverable(s)")
                        },
                        false,
                        t,
                    )
                    .h(px(24.0))
                    .text_size(px(11.5))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_live_task_tab(DetailTab::Deliverables, window, cx);
                    })),
                )
            }),
    )
}

fn render_detail_tabs(
    view: &TaskView,
    active: DetailTab,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let needs_badge = (view.summary.status == TaskStatus::Running && !view.needs.is_empty())
        .then_some(view.needs.len());
    let deliv_badge = (!view.deliverables.is_empty()).then_some(view.deliverables.len());
    let rounds_badge = (!view.rounds.is_empty()).then_some(view.rounds.len());

    row()
        .flex_none()
        .w_full()
        .px(px(16.0))
        .py(px(8.0))
        .border_b_1()
        .border_color(t.c("border-subtle"))
        .child(
            seg_track(t)
                .child(
                    seg_btn(
                        "tasks-tab-steps",
                        t.tr("Flowchart", "流程步骤"),
                        None,
                        active == DetailTab::Steps,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_live_task_tab(DetailTab::Steps, window, cx);
                    })),
                )
                .child(
                    seg_btn(
                        "tasks-tab-timeline",
                        t.tr("Timeline", "时间线"),
                        rounds_badge,
                        active == DetailTab::Timeline,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_live_task_tab(DetailTab::Timeline, window, cx);
                    })),
                )
                .child(
                    seg_btn(
                        "tasks-tab-needs",
                        t.tr("Needs you", "待处理"),
                        needs_badge,
                        active == DetailTab::Needs,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_live_task_tab(DetailTab::Needs, window, cx);
                    })),
                )
                .child(
                    seg_btn(
                        "tasks-tab-deliverables",
                        t.tr("Deliverables", "交付物"),
                        deliv_badge,
                        active == DetailTab::Deliverables,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_live_task_tab(DetailTab::Deliverables, window, cx);
                    })),
                )
                .child(
                    seg_btn(
                        "tasks-tab-pin",
                        t.tr("Pin", "步骤 Pin"),
                        None,
                        active == DetailTab::Pin,
                        t,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_live_task_tab(DetailTab::Pin, window, cx);
                    })),
                ),
        )
}

fn render_steps_strip(
    view: &TaskView,
    active_step_id: &str,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Div {
    let stages = workflow_parallel_stages(&view.workflow_steps);
    let has_parallel = stages.iter().any(|group| group.len() > 1);
    let mut strip = row().flex_wrap().items_center().gap(px(6.0));
    for (stage_idx, group) in stages.iter().enumerate() {
        if stage_idx > 0 {
            strip = strip.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-tertiary"))
                    .child("→"),
            );
        }
        let is_parallel_group = group.len() > 1;
        let mut stage_box = if is_parallel_group {
            col()
                .p(px(5.0))
                .gap(px(4.0))
                .rounded(px(9.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-subtle"))
                .child(
                    div()
                        .px(px(4.0))
                        .text_size(px(10.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("info"))
                        .child(if t.zh {
                            format!("并行 {} 步", group.len())
                        } else {
                            format!("Parallel ({})", group.len())
                        }),
                )
        } else {
            col().gap(px(4.0))
        };

        let mut group_row = row().flex_wrap().gap(px(5.0));
        for &idx in group {
            let step = &view.workflow_steps[idx];
            let summary_step = view.summary.steps.iter().find(|s| s.id == step.id);
            let state = summary_step.map_or(StepState::NotReached, |s| s.state);
            let rounds = summary_step.map_or(0, |s| s.rounds);
            let selected = step.id == active_step_id;
            let dot_color = step_state_color(state, t);
            let step_id = step.id.clone();
            let prefix = step
                .prefix
                .clone()
                .unwrap_or_else(|| format!("{:02} {}", idx + 1, step.name));
            let pinned = view.pins.contains_key(&step.id);

            group_row = group_row.child(
                row()
                    .id(SharedString::from(format!("tasks-step-chip-{}", step.id)))
                    .px(px(10.0))
                    .py(px(6.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .cursor_pointer()
                    .border_color(if selected {
                        t.c("border-strong")
                    } else {
                        t.c("border-subtle")
                    })
                    .bg(if selected {
                        t.c("bg-selected")
                    } else {
                        t.c("bg-surface")
                    })
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_live_task_step(step_id.clone(), None, window, cx);
                    }))
                    .child(status_dot(dot_color, 7.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(t.c("text-primary"))
                            .child(prefix),
                    )
                    .when(rounds > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(t.c("text-tertiary"))
                                .child(format!("R{rounds}")),
                        )
                    })
                    .when(pinned, |el| el.child(icon("PinIcon", 11.0, t.c("info")))),
            );
        }
        stage_box = stage_box.child(group_row);
        strip = strip.child(stage_box);
    }

    let breaker_badge = view.circuit_breaker.as_ref().and_then(|cb| {
        let mut parts = Vec::new();
        if let Some(max_r) = cb.max_rounds {
            parts.push(if t.zh {
                format!("{}/{} 轮", view.rounds.len(), max_r)
            } else {
                format!("{}/{} rounds", view.rounds.len(), max_r)
            });
        }
        if let Some(max_m) = cb.max_duration_minutes {
            parts.push(if t.zh {
                format!("上限 {max_m}m")
            } else {
                format!("cap {max_m}m")
            });
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    });

    surface_card(t)
        .p(px(12.0))
        .gap(px(8.0))
        .child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-secondary"))
                                .child(t.tr("Workflow progress", "流程步骤")),
                        )
                        .when(has_parallel, |el| {
                            el.child(pill_badge(
                                t.tr("Parallel DAG", "含并行分支"),
                                t.c("info-tint"),
                                t.c("info"),
                            ))
                        })
                        .when_some(breaker_badge, |el, txt| {
                            el.child(pill_badge(
                                txt,
                                if view.circuit_breaker_tripped {
                                    t.c("warning-tint")
                                } else {
                                    t.c("bg-subtle")
                                },
                                if view.circuit_breaker_tripped {
                                    t.c("warning")
                                } else {
                                    t.c("text-secondary")
                                },
                            ))
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.c("text-tertiary"))
                        .child(format!(
                            "{}/{} {}",
                            view.summary.step_done,
                            view.summary.step_total,
                            t.tr("done", "已完成")
                        )),
                ),
        )
        .child(strip)
}

fn render_timeline_tab(view: &TaskView, wb: &Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = wb.theme;
    let mut stack = col().gap(px(10.0));
    if !view.text.is_empty() {
        stack = stack.child(
            surface_card(t)
                .p(px(12.0))
                .gap(px(5.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Started with", "任务起始需求")),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.0))
                        .text_color(t.c("text-primary"))
                        .child(view.text.clone()),
                ),
        );
    }

    if view.rounds.is_empty() {
        stack = stack.child(empty_card(
            "Clock01Icon",
            t.tr("No rounds started yet", "尚无已执行的轮次"),
            t.tr(
                "Step execution rounds will appear here in chronological order.",
                "各步骤的执行轮次将按时间顺序展示在这里。",
            ),
            t,
        ));
    } else {
        let mut sorted: Vec<&RoundView> = view.rounds.iter().collect();
        sorted.sort_by_key(|r| (r.started_at.unwrap_or(r.queued_at), r.n));
        for round in sorted {
            let step_label = step_title(view, &round.step_id).to_owned();
            let sid = round.step_id.clone();
            let when = format_timestamp(round.started_at.unwrap_or(round.queued_at), t.zh);
            stack = stack.child(
                surface_card(t)
                    .p(px(12.0))
                    .gap(px(8.0))
                    .child(
                        row()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(6.0))
                            .child(
                                row()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(step_label),
                                    )
                                    .child(pill_badge(
                                        round_state_label(round.state, t),
                                        t.c("bg-subtle"),
                                        t.c("text-secondary"),
                                    )),
                            )
                            .child(
                                row()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.c("text-tertiary"))
                                            .child(when),
                                    )
                                    .child(
                                        action_btn(
                                            SharedString::from(format!(
                                                "tasks-tl-jump-{}",
                                                round.id
                                            )),
                                            None,
                                            t.tr("Inspect step", "查看步骤"),
                                            false,
                                            t,
                                        )
                                        .h(px(22.0))
                                        .text_size(px(11.0))
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.select_live_task_step(
                                                    sid.clone(),
                                                    Some(DetailTab::Steps),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(render_round_summary_box(round, t, cx)),
            );
        }
    }

    let upcoming: Vec<&WorkflowStep> = view
        .workflow_steps
        .iter()
        .filter(|s| {
            view.summary
                .steps
                .iter()
                .find(|st| st.id == s.id)
                .is_none_or(|st| st.state == StepState::NotReached)
        })
        .collect();
    if view.summary.status == TaskStatus::Running && !upcoming.is_empty() {
        let names: Vec<&str> = upcoming.iter().map(|s| s.name.as_str()).collect();
        stack = stack.child(
            surface_card(t)
                .p(px(12.0))
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Upcoming steps", "后续待达步骤")),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(names.join(" → ")),
                ),
        );
    }

    stack
}

fn render_steps_tab(
    view: &TaskView,
    active_step_id: &str,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let mut stack = col().gap(px(12.0));

    // Requirement brief
    if !view.text.is_empty() {
        stack = stack.child(
            surface_card(t)
                .p(px(12.0))
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Requirement", "任务需求")),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.5))
                        .text_color(t.c("text-primary"))
                        .child(view.text.clone()),
                ),
        );
    }

    // Selected step detail
    if let Some(step) = view.workflow_steps.iter().find(|s| s.id == active_step_id) {
        let summary_step = view.summary.steps.iter().find(|s| s.id == step.id);
        let state = summary_step.map_or(StepState::NotReached, |s| s.state);
        let latest = latest_round_for_step(view, &step.id);
        let pinned = view.pins.get(&step.id);
        let round_session_id = latest.and_then(|r| r.session_id.clone());
        let show_embedded =
            round_session_id.is_some() && wb.live_tasks.step_sub_pane == StepSubPane::Conversation;

        if let (Some(round), Some(sid)) = (latest, round_session_id.clone()) {
            let sid_open = sid.clone();
            let sid_refresh = sid.clone();
            let tid_refresh = view.summary.id.clone();
            let sub_pane = wb.live_tasks.step_sub_pane;
            stack =
                stack.child(
                    surface_card(t).px(px(12.0)).py(px(8.0)).child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .gap(px(7.0))
                                    .child(status_dot(step_state_color(state, t), 8.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(format!("{} · #{}", step.name, round.n)),
                                    )
                                    .child(pill_badge(
                                        round_state_label(round.state, t),
                                        step_state_tint(state, t),
                                        step_state_color(state, t),
                                    )),
                            )
                            .child(
                                row()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .child(
                                        seg_track(t)
                                            .child(
                                                seg_btn(
                                                    "tasks-step-pane-conv",
                                                    t.tr("Live conversation", "实时对话"),
                                                    None,
                                                    sub_pane == StepSubPane::Conversation,
                                                    t,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_live_task_step_sub_pane(
                                                        StepSubPane::Conversation,
                                                        cx,
                                                    );
                                                })),
                                            )
                                            .child(
                                                seg_btn(
                                                    "tasks-step-pane-details",
                                                    t.tr("Step details", "步骤详情"),
                                                    None,
                                                    sub_pane == StepSubPane::Details,
                                                    t,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_live_task_step_sub_pane(
                                                        StepSubPane::Details,
                                                        cx,
                                                    );
                                                })),
                                            ),
                                    )
                                    .child(
                                        action_btn(
                                            "tasks-step-conv-refresh",
                                            Some("RefreshIcon"),
                                            t.tr("Refresh", "刷新"),
                                            false,
                                            t,
                                        )
                                        .when(!act.ready, |b| b.opacity(0.5))
                                        .when(
                                            act.ready,
                                            |b| {
                                                b.on_click(cx.listener(move |this, _, _, cx| {
                                                    this.request_live_task_step_session(
                                                        tid_refresh.clone(),
                                                        sid_refresh.clone(),
                                                        cx,
                                                    );
                                                }))
                                            },
                                        ),
                                    )
                                    .when(
                                        !wb.live_tasks.step_session.as_ref().is_some_and(|s| {
                                            s.session_id == sid_open && s.archived
                                        }),
                                        |el| {
                                            el.child(
                                                action_btn(
                                                    "tasks-step-conv-open-full",
                                                    Some("LinkSquare02Icon"),
                                                    t.tr("Open full session", "打开完整会话"),
                                                    false,
                                                    t,
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_live_task_session(
                                                            &sid_open, window, cx,
                                                        );
                                                    },
                                                )),
                                            )
                                        },
                                    ),
                            ),
                    ),
                );
        }

        if show_embedded && let (Some(round), Some(sid)) = (latest, round_session_id) {
            // Pinned StepActionZone above the embedded conversation (active needs + collab bar).
            if view.summary.status == TaskStatus::Running {
                let matching_needs: Vec<&TaskNeed> = view
                    .needs
                    .iter()
                    .filter(|n| {
                        n.step_id() == step.id || matches!(n, TaskNeed::CircuitBreaker { .. })
                    })
                    .collect();
                for (idx, need) in matching_needs.into_iter().enumerate() {
                    stack = stack.child(render_need_card(view, need, idx, wb, act, cx));
                }
            }
            if let Some(banner) =
                render_collab_awaiting_user_banner(view, step, round, true, act, t, cx)
            {
                stack = stack.child(banner);
            }
            if !view.circuit_breaker_tripped {
                stack = stack.child(render_step_intervention_box(
                    view, step, latest, wb, act, cx,
                ));
            }
            stack = stack.child(render_embedded_step_conversation(
                view, round, &sid, wb, act, cx,
            ));
            return stack;
        }

        let mut card = surface_card(t).p(px(14.0)).gap(px(10.0)).child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(status_dot(step_state_color(state, t), 8.0))
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(step.name.clone()),
                        )
                        .child(pill_badge(
                            step_mode_label(step.mode, t),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        ))
                        .when_some(step.host.clone(), |el, host| {
                            el.child(pill_badge(host, t.c("info-tint"), t.c("info")))
                        }),
                )
                .child(pill_badge(
                    step_state_label(state, t),
                    step_state_tint(state, t),
                    step_state_color(state, t),
                )),
        );

        if let Some(pick) = pinned {
            let mut label = format!(
                "{}: {}",
                t.tr("Pinned", "已固定"),
                agent_display_name(mark(&pick.agent_id))
            );
            if let Some(model) = pick.model.as_deref() {
                label.push_str(&format!(" · {model}"));
            }
            if let Some(effort) = pick.effort.as_deref() {
                label.push_str(&format!(" · {effort}"));
            }
            card = card.child(
                row()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(t.c("info"))
                    .child(icon("PinIcon", 12.5, t.c("info")))
                    .child(label),
            );
        }

        if let Some(round) = latest {
            if let Some(banner) =
                render_collab_awaiting_user_banner(view, step, round, false, act, t, cx)
            {
                card = card.child(banner);
            }
            card = card.child(render_round_summary_box(round, t, cx));
        }

        if !view.circuit_breaker_tripped {
            card = card.child(render_step_intervention_box(
                view, step, latest, wb, act, cx,
            ));
        }

        if !step.prompt.is_empty() {
            card = card.child(
                col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-tertiary"))
                            .child(t.tr("Step instructions", "步骤说明")),
                    )
                    .child(
                        div()
                            .p(px(10.0))
                            .rounded(px(8.0))
                            .bg(t.c("bg-subtle"))
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(t.c("text-secondary"))
                            .child(step.prompt.clone()),
                    ),
            );
        }

        stack = stack.child(card);

        // Inline action cards for active needs on this step
        if view.summary.status == TaskStatus::Running {
            let matching_needs: Vec<&TaskNeed> = view
                .needs
                .iter()
                .filter(|n| n.step_id() == step.id || matches!(n, TaskNeed::CircuitBreaker { .. }))
                .collect();
            for (idx, need) in matching_needs.into_iter().enumerate() {
                stack = stack.child(render_need_card(view, need, idx, wb, act, cx));
            }
        }

        // Round history for this step
        let step_rounds: Vec<&RoundView> = view
            .rounds
            .iter()
            .filter(|r| r.step_id == step.id)
            .collect();
        if step_rounds.len() > 1 {
            let mut hist = surface_card(t).p(px(12.0)).gap(px(8.0)).child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-secondary"))
                    .child(t.tr("Round history", "轮次记录")),
            );
            for round in step_rounds.into_iter().rev() {
                hist = hist.child(
                    row()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(t.c("bg-subtle"))
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(format!("R{}", round.n)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(t.c("text-secondary"))
                                        .child(round_state_label(round.state, t)),
                                )
                                .when_some(round.outcome.clone(), |el, out| {
                                    el.child(pill_badge(
                                        out,
                                        t.c("bg-surface"),
                                        t.c("text-secondary"),
                                    ))
                                }),
                        )
                        .when_some(round.agent_id.as_deref(), |el, aid| {
                            el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.c("text-tertiary"))
                                    .child(agent_display_name(mark(aid))),
                            )
                        }),
                );
            }
            stack = stack.child(hist);
        }
    }

    // Linked sessions card
    if !wb.live_tasks.sessions.is_empty() {
        stack = stack.child(render_linked_sessions_card(view, wb, cx));
    }

    // Task notes section
    stack = stack.child(render_notes_card(view, wb, act, cx));
    stack
}

fn render_embedded_step_conversation(
    view: &TaskView,
    round: &RoundView,
    session_id: &str,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let loading = wb
        .live_tasks
        .pending_step_session
        .as_ref()
        .is_some_and(|p| p.task_id == view.summary.id && p.session_id == session_id);
    let err_code = wb.live_tasks.step_session_error.as_deref();

    // Prefer live-synced in-memory session messages when subscribed; fall back to real host snapshot.
    let live_row = wb
        .sessions
        .iter()
        .find(|s| !s.archived && s.live.session_key() == Some(session_id));
    let (title, status, archived, entries, total_entries, from_live_row) = if let Some(sess) =
        live_row
        && sess.live.current()
        && !sess.messages.is_empty()
    {
        let mapped: Vec<StepSessionMessage> = sess
            .messages
            .iter()
            .enumerate()
            .filter_map(|(ix, msg)| match msg {
                crate::session::Message::User(text) => Some(StepSessionMessage {
                    id: format!("live-u-{ix}"),
                    role: "user".into(),
                    text: text.clone(),
                    tool_name: None,
                    streaming: false,
                    pending: false,
                    at: None,
                }),
                crate::session::Message::Assistant(text) => Some(StepSessionMessage {
                    id: format!("live-a-{ix}"),
                    role: "assistant".into(),
                    text: text.clone(),
                    tool_name: None,
                    streaming: sess.running && ix + 1 == sess.messages.len(),
                    pending: false,
                    at: None,
                }),
                crate::session::Message::Tool { title, body, .. } => Some(StepSessionMessage {
                    id: format!("live-t-{ix}"),
                    role: "tool".into(),
                    text: if body.trim().is_empty() {
                        title.clone()
                    } else {
                        format!("{title}: {}", body.lines().next().unwrap_or_default())
                    },
                    tool_name: Some(title.clone()),
                    streaming: false,
                    pending: false,
                    at: None,
                }),
                crate::session::Message::Permission {
                    title,
                    detail,
                    approved,
                } => Some(StepSessionMessage {
                    id: format!("live-p-{ix}"),
                    role: "notice".into(),
                    text: format!("{title} — {detail}"),
                    tool_name: None,
                    streaming: false,
                    pending: approved.is_none(),
                    at: None,
                }),
                crate::session::Message::Subagent { .. } | crate::session::Message::Deck => None,
            })
            .collect();
        let total = mapped.len();
        let st = if sess.waiting {
            "waiting"
        } else if sess.running {
            "working"
        } else {
            "ready"
        };
        (
            sess.title.clone(),
            st.to_owned(),
            sess.archived,
            mapped,
            total,
            true,
        )
    } else if let Some(snap) = wb
        .live_tasks
        .step_session
        .as_ref()
        .filter(|s| s.task_id == view.summary.id && s.session_id == session_id)
    {
        (
            snap.title.clone(),
            snap.status.clone(),
            snap.archived,
            snap.entries.clone(),
            snap.total_entries,
            false,
        )
    } else {
        (String::new(), String::new(), false, Vec::new(), 0, false)
    };

    let is_running = !archived && (status == "working" || is_live_round_state(round.state));

    let mut card = surface_card(t).p(px(12.0)).gap(px(10.0)).child(
        row()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap(px(6.0))
            .child(
                row()
                    .gap(px(6.0))
                    .child(icon("Message01Icon", 13.5, t.c("text-secondary")))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(if title.is_empty() {
                                t.tr("Step session conversation", "步骤会话对话").to_owned()
                            } else {
                                title
                            }),
                    )
                    .when(!status.is_empty(), |el| {
                        el.child(pill_badge(
                            session_status_label(&status, t),
                            t.c("bg-subtle"),
                            t.c("text-secondary"),
                        ))
                    })
                    .when(archived, |el| {
                        el.child(pill_badge(
                            t.tr("Archived · Read-only", "已归档 · 只读"),
                            t.c("warning-tint"),
                            t.c("warning"),
                        ))
                    })
                    .when(from_live_row, |el| {
                        el.child(pill_badge(
                            t.tr("Live stream", "实时流"),
                            t.c("info-tint"),
                            t.c("info"),
                        ))
                    }),
            )
            .when(total_entries > entries.len(), |el| {
                el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(if t.zh {
                            format!("显示最近 {} / 共 {} 条", entries.len(), total_entries)
                        } else {
                            format!("Showing last {} of {}", entries.len(), total_entries)
                        }),
                )
            }),
    );

    if let Some(code) = err_code {
        let tid_retry = view.summary.id.clone();
        let sid_retry = session_id.to_owned();
        card = card.child(
            row()
                .w_full()
                .justify_between()
                .p(px(9.0))
                .rounded(px(8.0))
                .bg(t.c("danger-tint"))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("danger"))
                        .child(error_label(code, t)),
                )
                .child(
                    action_btn(
                        "tasks-step-conv-retry",
                        Some("RefreshIcon"),
                        t.tr("Retry", "重试"),
                        false,
                        t,
                    )
                    .when(!act.ready, |b| b.opacity(0.5))
                    .when(act.ready, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_task_step_session(
                                tid_retry.clone(),
                                sid_retry.clone(),
                                cx,
                            );
                        }))
                    }),
                ),
        );
    }

    if loading && entries.is_empty() {
        card = card.child(
            div()
                .py(px(18.0))
                .text_size(px(12.5))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "Loading step session conversation…",
                    "正在加载步骤会话对话…",
                )),
        );
    } else if entries.is_empty() {
        let tid_load = view.summary.id.clone();
        let sid_load = session_id.to_owned();
        card = card.child(
            row()
                .w_full()
                .justify_between()
                .p(px(10.0))
                .rounded(px(8.0))
                .bg(t.c("bg-subtle"))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "No messages in this step session yet.",
                            "当前步骤会话暂无消息。",
                        )),
                )
                .child(
                    action_btn(
                        "tasks-step-conv-load",
                        Some("RefreshIcon"),
                        t.tr("Load conversation", "加载对话"),
                        false,
                        t,
                    )
                    .when(!act.ready, |b| b.opacity(0.5))
                    .when(act.ready, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            this.request_live_task_step_session(
                                tid_load.clone(),
                                sid_load.clone(),
                                cx,
                            );
                        }))
                    }),
                ),
        );
    } else {
        let mut feed = col()
            .id("tasks-step-conv-scroll")
            .w_full()
            .max_h(px(380.0))
            .gap(px(8.0))
            .pr(px(4.0))
            .overflow_y_scrollbar();

        for msg in entries {
            let (badge_label, bg, border, text_color) = match msg.role.as_str() {
                "user" => (
                    t.tr("You", "你"),
                    t.c("info-tint"),
                    t.c("border-default"),
                    t.c("text-primary"),
                ),
                "kettu" => (
                    t.tr("Workflow prompt", "工作流指令"),
                    t.c("bg-subtle"),
                    t.c("border-subtle"),
                    t.c("text-secondary"),
                ),
                "assistant" => (
                    t.tr("Agent", "智能体"),
                    t.c("bg-app"),
                    t.c("border-subtle"),
                    t.c("text-primary"),
                ),
                "thought" => (
                    t.tr("Thinking", "思考"),
                    t.c("bg-subtle"),
                    t.c("border-subtle"),
                    t.c("text-tertiary"),
                ),
                "tool" => (
                    msg.tool_name
                        .as_deref()
                        .unwrap_or_else(|| t.tr("Tool", "工具")),
                    t.c("bg-subtle"),
                    t.c("border-subtle"),
                    t.c("text-secondary"),
                ),
                _ => (
                    t.tr("Notice", "提示"),
                    t.c("warning-tint"),
                    t.c("border-subtle"),
                    t.c("text-primary"),
                ),
            };
            let badge_str = badge_label.to_owned();
            feed = feed.child(
                col()
                    .id(SharedString::from(format!("tasks-step-msg-{}", msg.id)))
                    .w_full()
                    .p(px(9.0))
                    .gap(px(4.0))
                    .rounded(px(8.0))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                row()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-secondary"))
                                            .child(badge_str),
                                    )
                                    .when(msg.streaming || msg.pending, |el| {
                                        el.child(pill_badge(
                                            if msg.pending {
                                                t.tr("Waiting", "等待中")
                                            } else {
                                                t.tr("Streaming…", "输出中…")
                                            },
                                            t.c("warning-tint"),
                                            t.c("warning"),
                                        ))
                                    }),
                            )
                            .when_some(msg.at, |el, ts| {
                                el.child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(t.c("text-tertiary"))
                                        .child(format_timestamp(ts, t.zh)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(text_color)
                            .child(msg.text),
                    ),
            );
        }
        card = card.child(feed);
    }

    // Archived sessions stay strictly read-only (matching upstream SessionView ArchivedComposer).
    if archived {
        card = card.child(
            row()
                .w_full()
                .pt(px(6.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(t.c("bg-subtle"))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .gap(px(6.0))
                .child(icon("Archive02Icon", 13.0, t.c("text-tertiary")))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.c("text-secondary"))
                        .child(t.tr(
                            "This step session is archived. Viewing history in read-only mode (not unarchived).",
                            "该步骤会话已归档，当前仅以只读方式浏览历史记录（不会自动取消归档）。",
                        )),
                ),
        );
    } else if let Some(chat_input) = &wb.live_tasks.step_chat_input {
        let tid_send = view.summary.id.clone();
        let sid_send = session_id.to_owned();
        let tid_stop = view.summary.id.clone();
        let sid_stop = session_id.to_owned();
        let send_disabled = !act.ready || loading;
        card = card.child(
            row()
                .w_full()
                .pt(px(4.0))
                .gap(px(6.0))
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.0))
                        .child(Input::new(chat_input)),
                )
                .when(is_running, |el| {
                    el.child(
                        action_btn(
                            "tasks-step-conv-stop",
                            Some("StopCircleIcon"),
                            t.tr("Stop", "停止"),
                            false,
                            t,
                        )
                        .when(send_disabled, |b| b.opacity(0.5))
                        .when(!send_disabled, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.cancel_live_task_step_session(
                                    tid_stop.clone(),
                                    sid_stop.clone(),
                                    cx,
                                );
                            }))
                        }),
                    )
                })
                .child(
                    action_btn(
                        "tasks-step-conv-send",
                        Some("SentIcon"),
                        if loading {
                            t.tr("Sending…", "发送中…")
                        } else {
                            t.tr("Send", "发送")
                        },
                        true,
                        t,
                    )
                    .when(send_disabled, |b| b.opacity(0.5))
                    .when(!send_disabled, |b| {
                        b.on_click(cx.listener(move |this, _, window, cx| {
                            this.send_live_task_step_prompt(
                                tid_send.clone(),
                                sid_send.clone(),
                                window,
                                cx,
                            );
                        }))
                    }),
                ),
        );
    }

    card
}

fn render_collab_awaiting_user_banner(
    view: &TaskView,
    step: &WorkflowStep,
    round: &RoundView,
    in_conversation: bool,
    act: ActionCtx,
    t: Theme,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if view.summary.status != TaskStatus::Running
        || view.circuit_breaker_tripped
        || step.mode != StepMode::Collab
        || !round.awaiting_user
        || !is_live_round_state(round.state)
        || round
            .question
            .as_deref()
            .is_some_and(|q| !q.trim().is_empty())
    {
        return None;
    }

    let disabled = !act.ready || act.busy;
    let step_reply = step.id.clone();
    let tid_complete = view.summary.id.clone();
    let sid_complete = step.id.clone();
    let rid_complete = round.id.clone();
    let first_outcome = step.outcomes.first().map(|o| o.name.clone());
    let single_outcome = step.outcomes.len() <= 1;

    Some(
        col()
            .p(px(12.0))
            .gap(px(8.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(t.c("warning"))
            .bg(t.c("warning-tint"))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.0))
                            .child(icon("Message01Icon", 14.5, t.c("warning")))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(t.tr(
                                        "Waiting for your reply to continue collaborating",
                                        "智能体已完成本轮回复，正等待您继续协作",
                                    )),
                            ),
                    )
                    .child(pill_badge(
                        t.tr("Awaiting you", "等待回复"),
                        t.c("bg-surface"),
                        t.c("warning"),
                    )),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(17.5))
                    .text_color(t.c("text-secondary"))
                    .child(t.tr(
                        "Reply in the step conversation to keep iterating, or click Complete & continue when this step is ready to hand off.",
                        "可在步骤对话中继续交流迭代，确认完成后点击「完成并继续」推进到下一步。",
                    )),
            )
            .child(
                row()
                    .justify_end()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            SharedString::from(format!("tasks-collab-reply-{}", round.id)),
                            Some("Message01Icon"),
                            if in_conversation {
                                t.tr("Reply in conversation", "聚焦回复输入框")
                            } else {
                                t.tr("Open conversation to reply", "去对话中回复")
                            },
                            !single_outcome,
                            t,
                        )
                        .h(px(26.0))
                        .text_size(px(11.5))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.focus_live_task_step_reply(step_reply.clone(), window, cx);
                        })),
                    )
                    .when(single_outcome, |el| {
                        el.child(
                            action_btn(
                                SharedString::from(format!("tasks-collab-complete-{}", round.id)),
                                Some("CheckmarkCircle02Icon"),
                                t.tr("Complete & continue", "完成并继续"),
                                true,
                                t,
                            )
                            .h(px(26.0))
                            .text_size(px(11.5))
                            .when(disabled, |b| b.opacity(0.5))
                            .when(!disabled, |b| {
                                b.on_click(cx.listener(move |this, _, _, cx| {
                                    this.submit_live_task_complete_step(
                                        tid_complete.clone(),
                                        sid_complete.clone(),
                                        rid_complete.clone(),
                                        first_outcome.clone(),
                                        cx,
                                    );
                                }))
                            }),
                        )
                    }),
            ),
    )
}

fn render_step_intervention_box(
    view: &TaskView,
    step: &WorkflowStep,
    latest: Option<&RoundView>,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let disabled = !act.ready || act.busy;
    let running = view.summary.status == TaskStatus::Running;
    let collab_awaiting =
        running && step.mode == StepMode::Collab && latest.is_some_and(|r| r.awaiting_user);
    let can_complete = running
        && step.mode == StepMode::Collab
        && latest.is_some_and(|r| is_live_round_state(r.state));
    let can_reopen = running
        && latest.is_some_and(|r| {
            is_reopenable_round_state(r.state)
                && r.stuck
                    .as_ref()
                    .is_none_or(|s| s.reason != StuckReason::SendBackLimit)
        });

    let mut box_el = col()
        .p(px(10.0))
        .gap(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-app"))
        .child(
            row()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-secondary"))
                        .child(t.tr("Step controls", "步骤操作")),
                )
                .child(
                    row()
                        .gap(px(6.0))
                        .when(collab_awaiting, |el| {
                            el.child(pill_badge(
                                t.tr("Awaiting your reply", "等待您的回复"),
                                t.c("warning-tint"),
                                t.c("warning"),
                            ))
                        })
                        .when_some(latest, |el, r| {
                            el.child(pill_badge(
                                format!("R{} · {}", r.n, round_state_label(r.state, t)),
                                t.c("bg-subtle"),
                                t.c("text-tertiary"),
                            ))
                        }),
                ),
        );

    if let Some(inp) = wb.live_tasks.step_action_input.as_ref() {
        box_el = box_el.child(render_input_box(inp, t));
    }
    let allow_step_attach = step
        .input
        .as_ref()
        .and_then(|cfg| cfg.allow_attachments)
        .unwrap_or(true);
    if let Some(attach_bar) = render_step_attachments_bar(
        &view.summary.id,
        &step.id,
        allow_step_attach,
        disabled,
        "step-act",
        wb,
        cx,
    ) {
        box_el = box_el.child(attach_bar);
    }

    let mut actions = row().justify_end().flex_wrap().gap(px(6.0));

    if can_complete && let Some(round) = latest {
        if step.outcomes.len() > 1 {
            for (o_idx, outcome) in step.outcomes.iter().enumerate() {
                let tid = view.summary.id.clone();
                let sid = step.id.clone();
                let rid = round.id.clone();
                let oname = outcome.name.clone();
                actions = actions.child(
                    action_btn(
                        SharedString::from(format!("tasks-complete-{}-{o_idx}", step.id)),
                        Some("CheckmarkCircle02Icon"),
                        if t.zh {
                            format!("完成: {}", outcome.label)
                        } else {
                            format!("Complete: {}", outcome.label)
                        },
                        o_idx == 0,
                        t,
                    )
                    .h(px(26.0))
                    .text_size(px(11.5))
                    .when(disabled, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_complete_step(
                            tid.clone(),
                            sid.clone(),
                            rid.clone(),
                            Some(oname.clone()),
                            cx,
                        );
                    })),
                );
            }
        } else {
            let tid = view.summary.id.clone();
            let sid = step.id.clone();
            let rid = round.id.clone();
            let first = step.outcomes.first().map(|o| o.name.clone());
            actions = actions.child(
                action_btn(
                    SharedString::from(format!("tasks-complete-{}", step.id)),
                    Some("CheckmarkCircle02Icon"),
                    if collab_awaiting {
                        t.tr("Complete & continue", "完成并继续")
                    } else {
                        t.tr("Complete step", "手动完成此步")
                    },
                    true,
                    t,
                )
                .h(px(26.0))
                .text_size(px(11.5))
                .when(disabled, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.submit_live_task_complete_step(
                        tid.clone(),
                        sid.clone(),
                        rid.clone(),
                        first.clone(),
                        cx,
                    );
                })),
            );
        }
    }

    if can_reopen && let Some(round) = latest {
        let tid = view.summary.id.clone();
        let sid = step.id.clone();
        let rid = round.id.clone();
        actions = actions.child(
            action_btn(
                SharedString::from(format!("tasks-reopen-{}", round.id)),
                Some("RefreshIcon"),
                if t.zh {
                    format!("重开 R{}", round.n)
                } else {
                    format!("Reopen R{}", round.n)
                },
                false,
                t,
            )
            .h(px(26.0))
            .text_size(px(11.5))
            .when(disabled, |el| el.opacity(0.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.submit_live_task_reopen_round(
                    tid.clone(),
                    sid.clone(),
                    rid.clone(),
                    false,
                    cx,
                );
            })),
        );
    }

    let tid_retrigger = view.summary.id.clone();
    let sid_retrigger = step.id.clone();
    actions = actions.child(
        action_btn(
            SharedString::from(format!("tasks-retrigger-{}", step.id)),
            Some("PlayIcon"),
            t.tr("Re-run from step", "从此步骤重跑"),
            false,
            t,
        )
        .h(px(26.0))
        .text_size(px(11.5))
        .when(disabled, |el| el.opacity(0.5))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.submit_live_task_retrigger_step(tid_retrigger.clone(), sid_retrigger.clone(), cx);
        })),
    );

    box_el.child(actions)
}

fn render_step_attachments_bar(
    task_id: &str,
    step_id: &str,
    allow_attachments: bool,
    disabled: bool,
    id_prefix: &str,
    wb: &Workbench,
    cx: &mut Context<Workbench>,
) -> Option<Div> {
    if !allow_attachments {
        return None;
    }
    let t = wb.theme;
    let items = wb.live_tasks.drafts.attachments(task_id, step_id);
    let tid_add = task_id.to_owned();
    let sid_add = step_id.to_owned();

    let mut bar = row().w_full().flex_wrap().gap(px(6.0)).items_center();
    bar = bar.child(
        action_btn(
            SharedString::from(format!("tasks-attach-add-{id_prefix}")),
            Some("Attachment01Icon"),
            t.tr("Attach files", "添加附件"),
            false,
            t,
        )
        .h(px(24.0))
        .text_size(px(11.0))
        .when(disabled, |el| el.opacity(0.5))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.prompt_live_task_attachments(tid_add.clone(), sid_add.clone(), cx);
        })),
    );
    for (idx, item) in items.iter().enumerate() {
        let tid_rm = task_id.to_owned();
        let sid_rm = step_id.to_owned();
        let icon_name = if item.kind == "image" {
            "Image01Icon"
        } else {
            "File02Icon"
        };
        bar = bar.child(
            row()
                .id(SharedString::from(format!(
                    "tasks-attach-chip-{id_prefix}-{idx}"
                )))
                .h(px(24.0))
                .px(px(8.0))
                .gap(px(5.0))
                .rounded(px(6.0))
                .bg(t.c("bg-subtle"))
                .border_1()
                .border_color(t.c("border-subtle"))
                .text_size(px(11.0))
                .text_color(t.c("text-primary"))
                .child(icon(icon_name, 12.0, t.c("text-secondary")))
                .child(item.name.clone())
                .child(
                    row()
                        .id(SharedString::from(format!(
                            "tasks-attach-rm-{id_prefix}-{idx}"
                        )))
                        .size(px(16.0))
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(t.c("bg-hover")))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_live_task_attachment(
                                tid_rm.clone(),
                                sid_rm.clone(),
                                idx,
                                cx,
                            );
                        }))
                        .child(icon("Cancel01Icon", 10.0, t.c("text-tertiary"))),
                ),
        );
    }
    Some(bar)
}

fn render_linked_sessions_card(
    view: &TaskView,
    wb: &Workbench,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let mut card = surface_card(t).p(px(12.0)).gap(px(8.0)).child(
        row()
            .gap(px(6.0))
            .child(icon("LinkSquare02Icon", 13.5, t.c("icon-default")))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-secondary"))
                    .child(format!(
                        "{} ({})",
                        t.tr("Linked step sessions", "关联步骤会话"),
                        wb.live_tasks.sessions.len()
                    )),
            ),
    );

    for (idx, sess) in wb.live_tasks.sessions.iter().enumerate() {
        let sid = sess.id.clone();
        let label = sess
            .title
            .clone()
            .unwrap_or_else(|| agent_display_name(mark(&sess.agent_id)).to_owned());
        let step_tag = sess
            .step_id
            .as_deref()
            .map(|id| step_title(view, id).to_owned());
        card = card.child(
            row()
                .justify_between()
                .gap(px(8.0))
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(7.0))
                .bg(t.c("bg-subtle"))
                .child(
                    row()
                        .min_w_0()
                        .flex_1()
                        .gap(px(6.0))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(label),
                        )
                        .when_some(step_tag, |el, tag| {
                            el.child(pill_badge(tag, t.c("bg-surface"), t.c("text-secondary")))
                        })
                        .child(pill_badge(
                            session_status_label(&sess.status, t),
                            t.c("bg-surface"),
                            t.c("text-tertiary"),
                        ))
                        .when(sess.permission_count > 0, |el| {
                            el.child(pill_badge(
                                format!("{} {}", sess.permission_count, t.tr("pending", "待确认")),
                                t.c("warning-tint"),
                                t.c("warning"),
                            ))
                        }),
                )
                .child(
                    action_btn(
                        SharedString::from(format!("tasks-linked-sess-{idx}")),
                        Some("LinkSquare02Icon"),
                        t.tr("Open", "打开"),
                        false,
                        t,
                    )
                    .h(px(24.0))
                    .text_size(px(11.5))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_task_session(&sid, window, cx);
                    })),
                ),
        );
    }
    card
}

fn render_round_summary_box(round: &RoundView, t: Theme, cx: &mut Context<Workbench>) -> Div {
    let mut box_el = col()
        .p(px(10.0))
        .gap(px(6.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(t.c("border-subtle"))
        .bg(t.c("bg-subtle"))
        .child(
            row()
                .justify_between()
                .flex_wrap()
                .gap(px(6.0))
                .child(
                    row()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(format!(
                                    "{} #{} · {}",
                                    t.tr("Round", "轮次"),
                                    round.n,
                                    round_state_label(round.state, t)
                                )),
                        )
                        .when_some(round.agent_id.as_deref(), |el, aid| {
                            let mut label = agent_display_name(mark(aid)).to_owned();
                            if let Some(m) = round.model.as_deref() {
                                label.push_str(&format!(" ({m})"));
                            }
                            if let Some(e) = round.effort.as_deref() {
                                label.push_str(&format!(" · {e}"));
                            }
                            el.child(pill_badge(label, t.c("bg-surface"), t.c("text-secondary")))
                        })
                        .when_some(round.host_name.clone(), |el, host| {
                            el.child(pill_badge(host, t.c("info-tint"), t.c("info")))
                        }),
                )
                .when_some(round.session_id.clone(), |el, sid| {
                    el.child(
                        action_btn(
                            SharedString::from(format!("tasks-open-sess-{}", round.id)),
                            Some("LinkSquare02Icon"),
                            t.tr("Open session", "打开会话"),
                            false,
                            t,
                        )
                        .h(px(24.0))
                        .text_size(px(11.5))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_live_task_session(&sid, window, cx);
                            },
                        )),
                    )
                }),
        );

    if let Some(note) = round.note.as_deref() {
        box_el = box_el.child(
            div()
                .text_size(px(12.0))
                .line_height(px(17.5))
                .text_color(t.c("text-primary"))
                .child(note.to_owned()),
        );
    }

    if let Some(doc) = &round.document {
        let art_id = doc.artifact_id.clone();
        box_el = box_el.child(
            row()
                .id(SharedString::from(format!("tasks-doc-{}", round.id)))
                .px(px(9.0))
                .py(px(6.0))
                .gap(px(6.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(t.c("border-default"))
                .bg(t.c("bg-surface"))
                .cursor_pointer()
                .hover(|s| s.bg(t.c("bg-hover")))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_live_task_artifact(art_id.clone(), window, cx);
                }))
                .child(icon("File01Icon", 13.5, t.c("info")))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-primary"))
                        .child(format!("{} (v{})", doc.title, doc.version)),
                ),
        );
    }

    if let Some(sb) = &round.sent_back {
        let mut msg = if t.zh {
            format!("打回重做（第 {}/{} 次）", sb.count, sb.limit)
        } else {
            format!("Sent back ({}/{})", sb.count, sb.limit)
        };
        if let Some(note) = sb.note.as_deref() {
            msg.push_str(&format!(": {note}"));
        } else if sb.comment_count > 0 {
            msg.push_str(&format!(" ({} comments)", sb.comment_count));
        }
        box_el = box_el.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("warning"))
                .child(msg),
        );
    }

    if let Some(input) = &round.user_input {
        let parts: Vec<&str> = [input.choice.as_deref(), input.text.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        if !parts.is_empty() {
            box_el = box_el.child(div().text_size(px(11.5)).text_color(t.c("info")).child(
                format!(
                    "{}: {}",
                    t.tr("Submitted input", "已提交输入"),
                    parts.join(" · ")
                ),
            ));
        }
    }

    if let Some(q) = round
        .question
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        box_el = box_el.child(
            col()
                .p(px(9.0))
                .gap(px(4.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(t.c("warning"))
                .bg(t.c("warning-tint"))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("warning"))
                        .child(t.tr("Question for you", "待回答提问")),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(17.5))
                        .text_color(t.c("text-primary"))
                        .child(q.to_owned()),
                ),
        );
    } else if round.awaiting_user {
        box_el = box_el.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("warning"))
                .child(t.tr(
                    "Waiting for your reply in the step conversation or manual completion.",
                    "正等待您在步骤对话中回复或点击完成并继续。",
                )),
        );
    }

    if let Some(stuck) = &round.stuck {
        let msg = match stuck.detail.as_deref() {
            Some(d) => format!("{} ({d})", stuck_reason_text(stuck.reason, t)),
            None => stuck_reason_text(stuck.reason, t).to_owned(),
        };
        box_el = box_el.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("danger"))
                .child(msg),
        );
    }

    if round.paused_by_circuit_breaker {
        box_el = box_el.child(
            div()
                .text_size(px(11.5))
                .text_color(t.c("warning"))
                .child(t.tr(
                    "Paused by global circuit breaker.",
                    "已因全局熔断保护暂停。",
                )),
        );
    }

    box_el
}

fn render_needs_tab(
    view: &TaskView,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    if view.summary.status != TaskStatus::Running || view.needs.is_empty() {
        return col().child(empty_card(
            "CheckmarkCircle02Icon",
            t.tr("Nothing waiting on you", "暂无待您处理的事项"),
            t.tr(
                "All steps are running automatically or this task has finished.",
                "所有步骤正在自动推进，或该任务已经结束。",
            ),
            t,
        ));
    }
    let mut stack = col().gap(px(12.0));
    for (idx, need) in view.needs.iter().enumerate() {
        stack = stack.child(render_need_card(view, need, idx, wb, act, cx));
    }
    stack
}

fn render_need_card(
    view: &TaskView,
    need: &TaskNeed,
    idx: usize,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    match need {
        TaskNeed::Review { step_id, round_id } => {
            render_review_card(view, step_id, round_id, idx, wb, act, cx)
        }
        TaskNeed::Person { step_id, round_id } => {
            render_person_card(view, step_id, round_id, idx, wb, act, cx)
        }
        TaskNeed::Asking {
            step_id,
            round_id,
            session_id,
            host_name,
            question,
        } => {
            let sid = session_id.clone();
            let tid_clear = view.summary.id.clone();
            let step_clear = step_id.clone();
            let round_clear = round_id.clone();
            let disabled = !act.ready || act.busy;
            let trimmed_question = question.as_deref().map(str::trim).filter(|q| !q.is_empty());

            if let Some(q_text) = trimmed_question {
                let step_reply = step_id.clone();
                let tid_send = view.summary.id.clone();
                let sid_send = session_id.clone();
                let step_sending = wb.live_tasks.pending_step_session.is_some();
                let showing_embedded_conv = wb.live_tasks.detail_tab == DetailTab::Steps
                    && wb.live_tasks.step_sub_pane == StepSubPane::Conversation
                    && wb.live_tasks.effective_step_id(view) == Some(step_id.as_str());
                let can_inline_reply = !showing_embedded_conv
                    && wb.live_tasks.effective_step_id(view) == Some(step_id.as_str())
                    && wb.live_tasks.step_chat_input.is_some();
                let title = if t.zh {
                    format!("步骤「{}」向您提问", step_title(view, step_id))
                } else {
                    format!("{} has a question for you", step_title(view, step_id))
                };
                let helper = match host_name.as_deref() {
                    Some(h) if t.zh => {
                        format!("远端主机 {h} 上的智能体正在等待您的回答，回复后将自动继续。")
                    }
                    Some(h) => {
                        format!(
                            "The agent on {h} is paused waiting for your answer. Reply to continue, or skip without answering."
                        )
                    }
                    None => t
                        .tr(
                            "Reply to answer and resume this step, or continue without answering.",
                            "回复此问题以继续执行该步骤，或选择不回答直接继续。",
                        )
                        .to_owned(),
                };
                let mut card = surface_card(t)
                    .p(px(14.0))
                    .gap(px(10.0))
                    .child(
                        row()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .gap(px(8.0))
                                    .child(icon("HelpCircleIcon", 15.0, t.c("warning")))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(title),
                                    ),
                            )
                            .child(pill_badge(
                                t.tr("Question", "等待回答"),
                                t.c("warning-tint"),
                                t.c("warning"),
                            )),
                    )
                    .child(
                        div()
                            .p(px(11.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(t.c("warning"))
                            .bg(t.c("warning-tint"))
                            .text_size(px(13.0))
                            .line_height(px(19.0))
                            .text_color(t.c("text-primary"))
                            .child(q_text.to_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(helper),
                    );

                if can_inline_reply && let Some(chat_input) = &wb.live_tasks.step_chat_input {
                    let send_disabled = !act.ready || step_sending;
                    card = card.child(
                        row()
                            .w_full()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(160.0))
                                    .child(render_input_box(chat_input, t)),
                            )
                            .child(
                                action_btn(
                                    SharedString::from(format!("tasks-asking-send-{idx}")),
                                    Some("SentIcon"),
                                    if step_sending {
                                        t.tr("Sending…", "发送中…")
                                    } else {
                                        t.tr("Send answer", "发送回答")
                                    },
                                    true,
                                    t,
                                )
                                .when(send_disabled, |el| el.opacity(0.5))
                                .when(!send_disabled, |el| {
                                    el.on_click(cx.listener(move |this, _, window, cx| {
                                        this.send_live_task_step_prompt(
                                            tid_send.clone(),
                                            sid_send.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                }),
                            ),
                    );
                }

                let mut actions = row()
                    .justify_end()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        action_btn(
                            SharedString::from(format!("tasks-asking-clear-{idx}")),
                            Some("RefreshIcon"),
                            t.tr("Continue without answering", "不回答直接继续"),
                            false,
                            t,
                        )
                        .when(disabled, |el| el.opacity(0.5))
                        .when(!disabled, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                this.submit_live_task_clear_asking(
                                    tid_clear.clone(),
                                    step_clear.clone(),
                                    round_clear.clone(),
                                    cx,
                                );
                            }))
                        }),
                    )
                    .child(
                        action_btn(
                            SharedString::from(format!("tasks-asking-open-{idx}")),
                            Some("LinkSquare02Icon"),
                            t.tr("Open session", "打开会话"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.open_live_task_session(&sid, window, cx);
                            },
                        )),
                    );

                if can_inline_reply {
                    actions = actions.child(
                        action_btn(
                            SharedString::from(format!("tasks-asking-conv-{idx}")),
                            Some("Message01Icon"),
                            t.tr("View conversation", "查看对话"),
                            false,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.focus_live_task_step_reply(step_reply.clone(), window, cx);
                            },
                        )),
                    );
                } else {
                    actions = actions.child(
                        action_btn(
                            SharedString::from(format!("tasks-asking-reply-{idx}")),
                            Some("Message01Icon"),
                            if showing_embedded_conv {
                                t.tr("Reply below", "回复此提问")
                            } else {
                                t.tr("Reply in conversation", "去对话回复")
                            },
                            true,
                            t,
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.focus_live_task_step_reply(step_reply.clone(), window, cx);
                            },
                        )),
                    );
                }

                card.child(actions)
            } else {
                let title = if t.zh {
                    format!("步骤「{}」正在会话中等待回复", step_title(view, step_id))
                } else {
                    format!("{} is asking in its session", step_title(view, step_id))
                };
                let desc = match host_name.as_deref() {
                    Some(h) if t.zh => format!("请打开远端主机 {h} 上的会话查看并答复。"),
                    Some(h) => format!("Open the session on {h} to review and respond."),
                    None => t
                        .tr(
                            "Open the backing step session to answer its permission or question prompt.",
                            "请打开对应步骤会话查看权限或提问并回复。",
                        )
                        .to_owned(),
                };
                surface_card(t)
                    .p(px(14.0))
                    .gap(px(10.0))
                    .child(
                        row()
                            .gap(px(8.0))
                            .child(icon("HelpCircleIcon", 15.0, t.c("warning")))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.c("text-primary"))
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.c("text-secondary"))
                            .child(desc),
                    )
                    .child(
                        row()
                            .justify_end()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                action_btn(
                                    SharedString::from(format!("tasks-asking-clear-{idx}")),
                                    Some("RefreshIcon"),
                                    t.tr("Clear stale prompt", "清除卡死提问"),
                                    false,
                                    t,
                                )
                                .when(disabled, |el| el.opacity(0.5))
                                .when(!disabled, |el| {
                                    el.on_click(cx.listener(move |this, _, _, cx| {
                                        this.submit_live_task_clear_asking(
                                            tid_clear.clone(),
                                            step_clear.clone(),
                                            round_clear.clone(),
                                            cx,
                                        );
                                    }))
                                }),
                            )
                            .child(
                                action_btn(
                                    SharedString::from(format!("tasks-asking-open-{idx}")),
                                    Some("LinkSquare02Icon"),
                                    t.tr("Open session", "打开会话"),
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.open_live_task_session(&sid, window, cx);
                                    },
                                )),
                            ),
                    )
            }
        }
        TaskNeed::Stuck {
            step_id,
            round_id,
            reason,
            detail,
        } => {
            let is_send_back_limit = *reason == StuckReason::SendBackLimit;
            let can_retry = !view.circuit_breaker_tripped;
            let body = match detail.as_deref() {
                Some(d) => format!("{} ({d})", stuck_reason_text(*reason, t)),
                None => stuck_reason_text(*reason, t).to_owned(),
            };
            render_retry_card(
                view,
                RetryCardSpec {
                    step_id,
                    round_id: if is_send_back_limit {
                        None
                    } else {
                        Some(round_id.clone())
                    },
                    retry_round_id: Some(round_id.clone()),
                    title: if t.zh {
                        format!("步骤「{}」已阻塞", step_title(view, step_id))
                    } else {
                        format!("{} is stuck", step_title(view, step_id))
                    },
                    body,
                    can_retry,
                    show_extend_send_back: is_send_back_limit && !view.circuit_breaker_tripped,
                    show_run_local: false,
                    show_ignore_limits: false,
                    show_allow_shared_review: false,
                    show_use_auto_pool: false,
                    show_reset_auto_pool: false,
                    idx,
                },
                wb,
                act,
                cx,
            )
        }
        TaskNeed::Blocked {
            step_id,
            reason_kind,
            conflict,
            issues,
            ..
        } => {
            let can_retry = !view.circuit_breaker_tripped;
            let body = blocked_reason_text(need, t);
            let is_remote = reason_kind == "host_offline" || reason_kind == "host_unknown";
            let is_limit = reason_kind == "limit"
                || (reason_kind == "pool_unavailable" && issues.iter().any(|i| i.why == "limit"));
            let is_pool = reason_kind == "pool_unavailable" || reason_kind == "pool_conflict";
            let is_pin_conflict =
                reason_kind == "pool_conflict" && conflict.as_deref() == Some("pin");
            let is_review_conflict =
                reason_kind == "pool_conflict" && conflict.as_deref() == Some("review");
            render_retry_card(
                view,
                RetryCardSpec {
                    step_id,
                    round_id: None,
                    retry_round_id: None,
                    title: if t.zh {
                        format!("步骤「{}」受阻等待中", step_title(view, step_id))
                    } else {
                        format!("{} is blocked", step_title(view, step_id))
                    },
                    body,
                    can_retry,
                    show_extend_send_back: false,
                    show_run_local: is_remote && !view.circuit_breaker_tripped,
                    show_ignore_limits: is_limit && !view.circuit_breaker_tripped,
                    show_allow_shared_review: is_review_conflict && !view.circuit_breaker_tripped,
                    show_use_auto_pool: is_pin_conflict && !view.circuit_breaker_tripped,
                    show_reset_auto_pool: is_pool && !view.circuit_breaker_tripped,
                    idx,
                },
                wb,
                act,
                cx,
            )
        }
        TaskNeed::EndMerge {
            step_id,
            conflicts,
            error,
        } => {
            let mut body = if conflicts.is_empty() {
                t.tr(
                    "Merging the task’s branches failed. Resolve conflicts and retry.",
                    "合并任务分支失败，请处理冲突后重试。",
                )
                .to_owned()
            } else if t.zh {
                format!("存在合并冲突文件：{}", conflicts.join(", "))
            } else {
                format!("Merge conflicts: {}", conflicts.join(", "))
            };
            if let Some(err) = error.as_deref() {
                body.push_str(&format!(" ({err})"));
            }
            render_retry_card(
                view,
                RetryCardSpec {
                    step_id,
                    round_id: None,
                    retry_round_id: None,
                    title: t
                        .tr("Merge conflict at task end", "任务收尾分支合并冲突")
                        .to_owned(),
                    body,
                    can_retry: !view.circuit_breaker_tripped,
                    show_extend_send_back: false,
                    show_run_local: false,
                    show_ignore_limits: false,
                    show_allow_shared_review: false,
                    show_use_auto_pool: false,
                    show_reset_auto_pool: false,
                    idx,
                },
                wb,
                act,
                cx,
            )
        }
        TaskNeed::CircuitBreaker {
            reason,
            rounds,
            elapsed_ms,
            limit,
            ..
        } => {
            let disabled = !act.ready || act.busy;
            let mins = (*elapsed_ms / 60_000).max(0);
            let is_rounds = *reason == CircuitBreakerKind::MaxRounds;
            let desc = if is_rounds {
                if t.zh {
                    format!(
                        "已运行 {rounds} 轮，触及全局上限（{limit} 轮）。可追加轮数或解除上限后继续。"
                    )
                } else {
                    format!(
                        "Reached {rounds} rounds (limit: {limit}). Extend the limit or remove it to resume."
                    )
                }
            } else if t.zh {
                format!(
                    "已运行 {mins} 分钟，触及全局时长上限（{limit} 分钟）。可追加时长或解除上限后继续。"
                )
            } else {
                format!(
                    "Reached {mins}m active runtime (limit: {limit}m). Extend the limit or remove it to resume."
                )
            };
            let tid_ext = view.summary.id.clone();
            let tid_unlim = view.summary.id.clone();
            let tid_cancel = view.summary.id.clone();
            let chosen_rounds = if wb.live_tasks.cb_extend_rounds > 0 {
                wb.live_tasks.cb_extend_rounds
            } else {
                5
            };
            let chosen_minutes = if wb.live_tasks.cb_extend_minutes > 0 {
                wb.live_tasks.cb_extend_minutes
            } else {
                30
            };
            let mut amount_row = row().flex_wrap().gap(px(6.0)).items_center().child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.c("text-tertiary"))
                    .child(if is_rounds {
                        t.tr("Add rounds:", "追加轮数：")
                    } else {
                        t.tr("Add duration:", "追加时长：")
                    }),
            );
            if is_rounds {
                for (c_idx, amt) in [3u32, 5, 10, 20].into_iter().enumerate() {
                    amount_row = amount_row.child(
                        chip_btn(
                            SharedString::from(format!("tasks-cb-amt-r-{idx}-{c_idx}")),
                            format!("+{amt}"),
                            chosen_rounds == amt,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_tasks.cb_extend_rounds = amt;
                            cx.notify();
                        })),
                    );
                }
            } else {
                for (c_idx, amt) in [15u32, 30, 60, 120].into_iter().enumerate() {
                    amount_row = amount_row.child(
                        chip_btn(
                            SharedString::from(format!("tasks-cb-amt-m-{idx}-{c_idx}")),
                            format!("+{amt}m"),
                            chosen_minutes == amt,
                            t,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.live_tasks.cb_extend_minutes = amt;
                            cx.notify();
                        })),
                    );
                }
            }
            surface_card(t)
                .p(px(14.0))
                .gap(px(10.0))
                .border_color(t.c("danger-border"))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(icon("Shield01Icon", 15.0, t.c("warning")))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(t.tr("Paused by circuit breaker", "全局熔断已暂停任务")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(18.0))
                        .text_color(t.c("text-secondary"))
                        .child(desc),
                )
                .child(amount_row)
                .when_some(wb.live_tasks.cb_note_input.as_ref(), |el, inp| {
                    el.child(render_input_box(inp, t))
                })
                .child(
                    row()
                        .justify_end()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            action_btn(
                                SharedString::from(format!("tasks-cb-cancel-{idx}")),
                                Some("Cancel01Icon"),
                                t.tr("Cancel task", "取消任务"),
                                false,
                                t,
                            )
                            .when(disabled, |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.stage_cancel_task(tid_cancel.clone(), cx);
                                },
                            )),
                        )
                        .child(
                            action_btn(
                                SharedString::from(format!("tasks-cb-unlim-{idx}")),
                                Some("Shield01Icon"),
                                t.tr("Remove limit", "解除上限"),
                                false,
                                t,
                            )
                            .when(disabled, |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.submit_live_task_extend_circuit_breaker(
                                        tid_unlim.clone(),
                                        None,
                                        None,
                                        true,
                                        cx,
                                    );
                                },
                            )),
                        )
                        .child(
                            action_btn(
                                SharedString::from(format!("tasks-cb-extend-{idx}")),
                                Some("PlayIcon"),
                                if is_rounds {
                                    if t.zh {
                                        format!("追加 +{chosen_rounds} 轮并继续")
                                    } else {
                                        format!("Add +{chosen_rounds} rounds")
                                    }
                                } else if t.zh {
                                    format!("追加 +{chosen_minutes} 分钟并继续")
                                } else {
                                    format!("Add +{chosen_minutes} min")
                                },
                                true,
                                t,
                            )
                            .when(disabled, |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.submit_live_task_extend_circuit_breaker(
                                        tid_ext.clone(),
                                        is_rounds.then_some(chosen_rounds),
                                        (!is_rounds).then_some(chosen_minutes),
                                        false,
                                        cx,
                                    );
                                },
                            )),
                        ),
                )
        }
    }
}

fn render_review_card(
    view: &TaskView,
    step_id: &str,
    round_id: &str,
    idx: usize,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let disabled = !act.ready || act.busy;
    let round = view.rounds.iter().find(|r| r.id == round_id);
    let step_label = step_title(view, step_id);
    let title = if t.zh {
        format!("评审步骤「{step_label}」")
    } else {
        format!("Review {step_label}")
    };

    let mut card = surface_card(t).p(px(14.0)).gap(px(10.0)).child(
        row()
            .justify_between()
            .gap(px(8.0))
            .child(
                row()
                    .gap(px(8.0))
                    .child(icon("FileEditIcon", 15.0, t.c("warning")))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(title),
                    ),
            )
            .when_some(round, |el, r| {
                el.child(pill_badge(
                    format!("R{}", r.n),
                    t.c("warning-tint"),
                    t.c("warning"),
                ))
            }),
    );

    if let Some(r) = round {
        if let Some(note) = r.note.as_deref() {
            card = card.child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(t.c("bg-subtle"))
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(t.c("text-primary"))
                    .child(note.to_owned()),
            );
        }
        if let Some(doc) = &r.document {
            let art_id = doc.artifact_id.clone();
            card = card.child(
                row()
                    .id(SharedString::from(format!("tasks-rev-doc-{idx}")))
                    .px(px(10.0))
                    .py(px(7.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(t.c("border-default"))
                    .bg(t.c("bg-surface"))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_task_artifact(art_id.clone(), window, cx);
                    }))
                    .child(icon("File01Icon", 14.0, t.c("info")))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("text-primary"))
                            .child(format!("{} (v{})", doc.title, doc.version)),
                    ),
            );
        }
    }

    let bound = wb
        .live_tasks
        .active_inputs
        .matches_review(&view.summary.id, step_id, round_id);
    if !bound {
        let focus_step = step_id.to_owned();
        return card.child(
            row().justify_end().child(
                action_btn(
                    SharedString::from(format!("tasks-rev-focus-{idx}")),
                    None,
                    t.tr("Focus this step to review", "切换至此步骤评审"),
                    true,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_live_task_step(
                        focus_step.clone(),
                        Some(DetailTab::Needs),
                        window,
                        cx,
                    );
                })),
            ),
        );
    }

    if let Some(inp) = wb.live_tasks.review_note_input.as_ref() {
        card = card.child(render_input_box(inp, t));
    }

    let task_approve = view.summary.id.clone();
    let step_approve = step_id.to_owned();
    let round_approve = round_id.to_owned();
    let task_back = view.summary.id.clone();
    let step_back = step_id.to_owned();
    let round_back = round_id.to_owned();

    card.child(
        row()
            .justify_end()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                action_btn(
                    SharedString::from(format!("tasks-rev-back-{idx}")),
                    Some("ArrowTurnBackwardIcon"),
                    t.tr("Send back with note", "附备注打回"),
                    false,
                    t,
                )
                .when(disabled, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.submit_live_task_review(
                        task_back.clone(),
                        step_back.clone(),
                        round_back.clone(),
                        false,
                        cx,
                    );
                })),
            )
            .child(
                action_btn(
                    SharedString::from(format!("tasks-rev-approve-{idx}")),
                    Some("CheckmarkCircle02Icon"),
                    t.tr("Approve & continue", "通过并继续"),
                    true,
                    t,
                )
                .when(disabled, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.submit_live_task_review(
                        task_approve.clone(),
                        step_approve.clone(),
                        round_approve.clone(),
                        true,
                        cx,
                    );
                })),
            ),
    )
}

fn render_person_card(
    view: &TaskView,
    step_id: &str,
    round_id: &str,
    idx: usize,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let disabled = !act.ready || act.busy;
    let step = view.workflow_steps.iter().find(|s| s.id == step_id);
    let step_label = step_title(view, step_id);
    let title = if t.zh {
        format!("人工步骤「{step_label}」")
    } else {
        format!("Your input: {step_label}")
    };

    let mut card = surface_card(t).p(px(14.0)).gap(px(10.0)).child(
        row()
            .gap(px(8.0))
            .child(icon("UserIcon", 15.0, t.c("warning")))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-primary"))
                    .child(title),
            ),
    );

    let bound = wb
        .live_tasks
        .active_inputs
        .matches_person(&view.summary.id, step_id, round_id);
    if let Some(s) = step {
        if !s.prompt.is_empty() {
            card = card.child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(t.c("text-secondary"))
                    .child(s.prompt.clone()),
            );
        }
        if bound
            && let Some(cfg) = &s.input
            && !cfg.choices.is_empty()
        {
            let mut choices_row = row().flex_wrap().gap(px(6.0));
            for (c_idx, choice) in cfg.choices.iter().enumerate() {
                let active = wb.live_tasks.input_choice.as_deref() == Some(choice.as_str());
                let val = choice.clone();
                choices_row = choices_row.child(
                    chip_btn(
                        SharedString::from(format!("tasks-choice-{idx}-{c_idx}")),
                        choice.clone(),
                        active,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_live_task_input_choice(val.clone(), cx);
                    })),
                );
            }
            card = card.child(choices_row);
        }
    }

    if !bound {
        let focus_step = step_id.to_owned();
        return card.child(
            row().justify_end().child(
                action_btn(
                    SharedString::from(format!("tasks-person-focus-{idx}")),
                    None,
                    t.tr("Focus this step to respond", "切换至此步骤填写"),
                    true,
                    t,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_live_task_step(
                        focus_step.clone(),
                        Some(DetailTab::Needs),
                        window,
                        cx,
                    );
                })),
            ),
        );
    }

    if let Some(inp) = wb.live_tasks.person_input.as_ref() {
        card = card.child(render_input_box(inp, t));
    }
    let allow_person_attach = step
        .and_then(|s| s.input.as_ref())
        .and_then(|cfg| cfg.allow_attachments)
        .unwrap_or(true);
    if let Some(attach_bar) = render_step_attachments_bar(
        &view.summary.id,
        step_id,
        allow_person_attach,
        disabled,
        &format!("person-{idx}"),
        wb,
        cx,
    ) {
        card = card.child(attach_bar);
    }

    let outcomes = step.map(|s| s.outcomes.as_slice()).unwrap_or(&[]);
    let mut actions = row().justify_end().flex_wrap().gap(px(8.0));
    if outcomes.len() > 1 {
        for (o_idx, outcome) in outcomes.iter().enumerate() {
            let tid = view.summary.id.clone();
            let sid = step_id.to_owned();
            let rid = round_id.to_owned();
            let oname = outcome.name.clone();
            actions = actions.child(
                action_btn(
                    SharedString::from(format!("tasks-person-out-{idx}-{o_idx}")),
                    None,
                    outcome.label.clone(),
                    o_idx == 0,
                    t,
                )
                .when(disabled, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.submit_live_task_person(
                        tid.clone(),
                        sid.clone(),
                        rid.clone(),
                        Some(oname.clone()),
                        cx,
                    );
                })),
            );
        }
    } else {
        let tid = view.summary.id.clone();
        let sid = step_id.to_owned();
        let rid = round_id.to_owned();
        let first_outcome = outcomes.first().map(|o| o.name.clone());
        actions = actions.child(
            action_btn(
                SharedString::from(format!("tasks-person-submit-{idx}")),
                Some("CheckmarkCircle02Icon"),
                t.tr("Submit & continue", "提交并继续"),
                true,
                t,
            )
            .when(disabled, |el| el.opacity(0.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.submit_live_task_person(
                    tid.clone(),
                    sid.clone(),
                    rid.clone(),
                    first_outcome.clone(),
                    cx,
                );
            })),
        );
    }

    card.child(actions)
}

struct RetryCardSpec<'a> {
    step_id: &'a str,
    round_id: Option<String>,
    retry_round_id: Option<String>,
    title: String,
    body: String,
    can_retry: bool,
    show_extend_send_back: bool,
    show_run_local: bool,
    show_ignore_limits: bool,
    show_allow_shared_review: bool,
    show_use_auto_pool: bool,
    show_reset_auto_pool: bool,
    idx: usize,
}

fn render_retry_card(
    view: &TaskView,
    spec: RetryCardSpec<'_>,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let RetryCardSpec {
        step_id,
        round_id,
        retry_round_id,
        title,
        body,
        can_retry,
        show_extend_send_back,
        show_run_local,
        show_ignore_limits,
        show_allow_shared_review,
        show_use_auto_pool,
        show_reset_auto_pool,
        idx,
    } = spec;
    let disabled = !act.ready || act.busy;
    let is_agent_step = view
        .workflow_steps
        .iter()
        .any(|s| s.id == step_id && s.by == StepBy::Agent);
    let mut card = surface_card(t)
        .p(px(14.0))
        .gap(px(10.0))
        .child(
            row()
                .gap(px(8.0))
                .child(icon("Alert02Icon", 15.0, t.c("danger")))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.c("text-primary"))
                        .child(title),
                ),
        )
        .child(
            div()
                .text_size(px(12.5))
                .line_height(px(18.0))
                .text_color(t.c("text-secondary"))
                .child(body),
        );

    let retry_bound = !can_retry
        || wb.live_tasks.active_inputs.matches_retry(
            &view.summary.id,
            step_id,
            retry_round_id.as_deref(),
        );

    if can_retry
        && retry_bound
        && let Some(inp) = wb.live_tasks.retry_note_input.as_ref()
    {
        card = card.child(render_input_box(inp, t));
    }

    let tid = view.summary.id.clone();
    let tid_reopen = view.summary.id.clone();
    let tid_extend = view.summary.id.clone();
    let tid_local = view.summary.id.clone();
    let tid_limits = view.summary.id.clone();
    let tid_shared = view.summary.id.clone();
    let tid_clear_pin = view.summary.id.clone();
    let tid_pool = view.summary.id.clone();
    let sid_retry = step_id.to_owned();
    let sid_reopen = step_id.to_owned();
    let sid_extend = step_id.to_owned();
    let sid_local = step_id.to_owned();
    let sid_limits = step_id.to_owned();
    let sid_shared = step_id.to_owned();
    let sid_clear_pin = step_id.to_owned();
    let sid_pin = step_id.to_owned();
    let sid_focus = step_id.to_owned();
    let reopen_round = if can_retry && retry_bound {
        round_id.clone()
    } else {
        None
    };

    card.child(
        row()
            .justify_end()
            .flex_wrap()
            .gap(px(8.0))
            .when(show_extend_send_back, |el| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-stuck-extend-{idx}")),
                        Some("PlayIcon"),
                        t.tr("Allow +1 send-back", "追加 +1 次退回上限"),
                        true,
                        t,
                    )
                    .when(disabled, |btn| btn.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_extend_send_back_limit(
                            tid_extend.clone(),
                            sid_extend.clone(),
                            cx,
                        );
                    })),
                )
            })
            .when(show_run_local, |el| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-blocked-local-{idx}")),
                        Some("ComputerIcon"),
                        t.tr("Run locally", "切回本机执行"),
                        false,
                        t,
                    )
                    .when(disabled, |btn| btn.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_run_local(tid_local.clone(), sid_local.clone(), cx);
                    })),
                )
            })
            .when(show_ignore_limits, |el| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-blocked-ignore-limit-{idx}")),
                        Some("Shield01Icon"),
                        t.tr("Ignore plan limits", "忽略限额继续"),
                        false,
                        t,
                    )
                    .when(disabled, |btn| btn.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_ignore_plan_limits(
                            tid_limits.clone(),
                            sid_limits.clone(),
                            cx,
                        );
                    })),
                )
            })
            .when(show_allow_shared_review, |el| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-blocked-shared-review-{idx}")),
                        Some("CheckmarkCircle02Icon"),
                        t.tr("Allow same-model review", "允许同模型复核"),
                        false,
                        t,
                    )
                    .when(disabled, |btn| btn.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_allow_shared_review(
                            tid_shared.clone(),
                            sid_shared.clone(),
                            cx,
                        );
                    })),
                )
            })
            .when(show_use_auto_pool, |el| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-blocked-use-pool-{idx}")),
                        Some("SparklesIcon"),
                        t.tr("Use Auto pool", "改用自动候选池"),
                        false,
                        t,
                    )
                    .when(disabled, |btn| btn.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_pin(
                            tid_clear_pin.clone(),
                            sid_clear_pin.clone(),
                            true,
                            cx,
                        );
                    })),
                )
            })
            .when(show_reset_auto_pool, |el| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-blocked-reset-pool-{idx}")),
                        Some("RefreshIcon"),
                        t.tr("Reset Auto pool", "解除候选池限制"),
                        false,
                        t,
                    )
                    .when(disabled, |btn| btn.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_reset_auto_pool(tid_pool.clone(), cx);
                    })),
                )
            })
            .when(is_agent_step, |el| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-stuck-pin-{idx}")),
                        Some("PinIcon"),
                        t.tr("Pin another agent", "切换步骤 Pin"),
                        false,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_live_task_step(
                            sid_pin.clone(),
                            Some(DetailTab::Pin),
                            window,
                            cx,
                        );
                    })),
                )
            })
            .when(can_retry && !retry_bound, |el| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-retry-focus-{idx}")),
                        None,
                        t.tr("Focus this step to retry", "切换至此步骤重试"),
                        true,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_live_task_step(
                            sid_focus.clone(),
                            Some(DetailTab::Needs),
                            window,
                            cx,
                        );
                    })),
                )
            })
            .when_some(reopen_round, |el, rid| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-stuck-reopen-{idx}")),
                        Some("PlayIcon"),
                        t.tr("Reopen round", "重开本轮"),
                        false,
                        t,
                    )
                    .when(disabled, |btn| btn.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_reopen_round(
                            tid_reopen.clone(),
                            sid_reopen.clone(),
                            rid.clone(),
                            true,
                            cx,
                        );
                    })),
                )
            })
            .when(can_retry && retry_bound, |el| {
                el.child(
                    action_btn(
                        SharedString::from(format!("tasks-retry-btn-{idx}")),
                        Some("RefreshIcon"),
                        t.tr("Retry step", "重试该步骤"),
                        !show_extend_send_back,
                        t,
                    )
                    .when(disabled, |btn| btn.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_retry(
                            tid.clone(),
                            sid_retry.clone(),
                            retry_round_id.clone(),
                            cx,
                        );
                    })),
                )
            }),
    )
}

fn render_notes_card(
    view: &TaskView,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let is_running = view.summary.status == TaskStatus::Running;
    let mut card = surface_card(t).p(px(12.0)).gap(px(8.0)).child(
        row()
            .gap(px(6.0))
            .child(icon("Message01Icon", 13.5, t.c("icon-default")))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.c("text-secondary"))
                    .child(format!(
                        "{} ({})",
                        t.tr("Task notes", "任务备注"),
                        view.notes.len()
                    )),
            ),
    );

    for note in &view.notes {
        card = card.child(
            row()
                .justify_between()
                .gap(px(8.0))
                .p(px(8.0))
                .rounded(px(7.0))
                .bg(t.c("bg-subtle"))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(12.0))
                        .text_color(t.c("text-primary"))
                        .child(note.text.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.0))
                        .text_color(t.c("text-tertiary"))
                        .child(format_timestamp(note.at, t.zh)),
                ),
        );
    }

    if is_running && let Some(inp) = wb.live_tasks.task_note_input.as_ref() {
        let tid = view.summary.id.clone();
        card = card.child(
            row()
                .gap(px(8.0))
                .child(div().flex_1().min_w_0().child(render_input_box(inp, t)))
                .child(
                    action_btn(
                        "tasks-add-note",
                        None,
                        t.tr("Send note", "发送备注"),
                        false,
                        t,
                    )
                    .when(!act.ready || act.busy, |el| el.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.submit_live_task_note(tid.clone(), cx);
                    })),
                ),
        );
    }

    card
}

fn render_deliverables_tab(
    view: &TaskView,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let disabled = !act.ready || act.busy;
    let mut stack = col().gap(px(8.0));

    if view.save_workflow.eligible
        && !view.workflow_steps.is_empty()
        && !view.summary.workflow_name.trim().is_empty()
    {
        let wf_card = if let Some(saved) = &view.save_workflow.saved {
            let (badge_icon, badge_color, heading, subtitle) = if saved.usable {
                (
                    "CheckmarkCircle02Icon",
                    t.c("success"),
                    if t.zh {
                        format!("已保存并批准工作流「{}」为可复用", saved.name)
                    } else {
                        format!(
                            "Saved & approved workflow “{}” as reusable",
                            saved.name
                        )
                    },
                    t.tr(
                        "Available in your local Workflows library (not started or published). Unsaved workflow edits are preserved.",
                        "已加入本地工作流库并批准可复用（未自动运行或发布），前往工作流不会覆盖未保存草稿。",
                    ),
                )
            } else {
                (
                    "Alert02Icon",
                    t.c("warning"),
                    if t.zh {
                        format!("已保存工作流「{}」（仅保存未批准/暂不可用）", saved.name)
                    } else {
                        format!(
                            "Saved workflow “{}” (not approved/usable yet)",
                            saved.name
                        )
                    },
                    t.tr(
                        "Saved to your local library, but it is not approved or usable yet. Open Workflows to inspect and approve.",
                        "仅保存到本地库，当前尚未处于批准可用状态，请前往「工作流」页面核对后批准。",
                    ),
                )
            };
            surface_card(t).p(px(12.0)).child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.0))
                            .child(icon(badge_icon, 15.0, badge_color))
                            .child(
                                col()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(heading),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-secondary"))
                                            .child(subtitle),
                                    ),
                            ),
                    )
                    .child(
                        action_btn(
                            "tasks-deliv-open-wf",
                            Some("LinkSquare02Icon"),
                            t.tr("Open in Workflows", "在工作流中查看"),
                            false,
                            t,
                        )
                        .h(px(26.0))
                        .text_size(px(12.0))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_live_workflows(window, cx);
                        })),
                    ),
            )
        } else {
            let tid = view.summary.id.clone();
            let tid_pub = view.summary.id.clone();
            let can_publish = view.save_workflow.can_publish;
            surface_card(t).p(px(12.0)).child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        row()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.0))
                            .child(icon("FlowIcon", 15.0, t.c("warning")))
                            .child(
                                col()
                                    .min_w_0()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("text-primary"))
                                            .child(t.tr(
                                                "Save as my workflow",
                                                "保存为我的工作流",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(t.c("text-secondary"))
                                            .child(t.tr(
                                                "Keep this completed agent-written workflow in your local library for reuse.",
                                                "将此已完成任务中智能体编写的工作流保存到本地库以便后续复用。",
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap(px(6.0))
                            .when(can_publish, |el| {
                                el.child(
                                    action_btn(
                                        "tasks-deliv-publish-wf",
                                        Some("Store01Icon"),
                                        t.tr("Publish", "发布到市场"),
                                        false,
                                        t,
                                    )
                                    .h(px(26.0))
                                    .text_size(px(12.0))
                                    .when(disabled, |btn| btn.opacity(0.5))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.submit_live_task_publish_workflow(tid_pub.clone(), cx);
                                    })),
                                )
                            })
                            .child(
                                action_btn(
                                    "tasks-deliv-save-wf",
                                    Some("FlowIcon"),
                                    t.tr("Save as my workflow", "保存为我的工作流"),
                                    true,
                                    t,
                                )
                                .h(px(26.0))
                                .text_size(px(12.0))
                                .when(disabled, |btn| btn.opacity(0.5))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.submit_live_task_save_workflow(tid.clone(), cx);
                                })),
                            ),
                    ),
            )
        };
        stack = stack.child(wf_card);
    }

    if view.deliverables.is_empty() {
        return stack.child(empty_card(
            "File01Icon",
            t.tr("No deliverables yet", "暂无交付物"),
            t.tr(
                "Documents, files, pull requests, and links reported by steps will appear here.",
                "步骤产出的文档、文件、PR 与链接会汇总显示在这里。",
            ),
            t,
        ));
    }
    for (idx, item) in view.deliverables.iter().enumerate() {
        let card: AnyElement = match item {
            TaskDeliverable::Document {
                artifact_id,
                version,
                title,
            } => {
                let aid = artifact_id.clone();
                surface_card(t)
                    .id(SharedString::from(format!("tasks-deliv-{idx}")))
                    .p(px(12.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_live_task_artifact(aid.clone(), window, cx);
                    }))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(8.0))
                                    .child(icon("File01Icon", 15.0, t.c("info")))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(title.clone()),
                                    ),
                            )
                            .child(pill_badge(
                                format!("v{version}"),
                                t.c("bg-subtle"),
                                t.c("text-secondary"),
                            )),
                    )
                    .into_any_element()
            }
            TaskDeliverable::PullRequest { url } => {
                let copy_url = url.clone();
                surface_card(t)
                    .p(px(12.0))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(8.0))
                                    .child(icon("GitMergeIcon", 15.0, t.c("success")))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .text_color(t.c("text-primary"))
                                            .child(url.clone()),
                                    ),
                            )
                            .child(
                                action_btn(
                                    SharedString::from(format!("tasks-deliv-pr-copy-{idx}")),
                                    Some("Copy01Icon"),
                                    t.tr("Copy URL", "复制链接"),
                                    false,
                                    t,
                                )
                                .h(px(24.0))
                                .text_size(px(11.0))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            copy_url.clone(),
                                        ));
                                        this.notice(
                                            this.theme.tr("Copied link.", "已复制链接。"),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    )
                    .into_any_element()
            }
            TaskDeliverable::File { title, detail } => surface_card(t)
                .p(px(12.0))
                .gap(px(4.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(icon("File01Icon", 15.0, t.c("icon-default")))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("text-primary"))
                                .child(title.clone()),
                        ),
                )
                .when_some(detail.clone(), |el, d| {
                    el.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.c("text-secondary"))
                            .child(d),
                    )
                })
                .into_any_element(),
            TaskDeliverable::Link { title, detail, url } => {
                let copy_url = url.clone();
                surface_card(t)
                    .p(px(12.0))
                    .gap(px(4.0))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                row()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(8.0))
                                    .child(icon("LinkSquare02Icon", 15.0, t.c("info")))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("text-primary"))
                                            .child(title.clone()),
                                    ),
                            )
                            .child(
                                action_btn(
                                    SharedString::from(format!("tasks-deliv-link-copy-{idx}")),
                                    Some("Copy01Icon"),
                                    t.tr("Copy URL", "复制链接"),
                                    false,
                                    t,
                                )
                                .h(px(24.0))
                                .text_size(px(11.0))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            copy_url.clone(),
                                        ));
                                        this.notice(
                                            this.theme.tr("Copied link.", "已复制链接。"),
                                            cx,
                                        );
                                    },
                                )),
                            ),
                    )
                    .when_some(detail.clone(), |el, d| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.c("text-secondary"))
                                .child(d),
                        )
                    })
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(t.c("text-tertiary"))
                            .child(url.clone()),
                    )
                    .into_any_element()
            }
        };
        stack = stack.child(card);
    }
    stack
}

fn render_pin_tab(
    view: &TaskView,
    active_step_id: &str,
    wb: &Workbench,
    act: ActionCtx,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = wb.theme;
    let step_id = wb
        .live_tasks
        .pin_step_id
        .as_deref()
        .filter(|sid| view.workflow_steps.iter().any(|s| s.id == *sid))
        .unwrap_or(active_step_id);

    let step: Option<&WorkflowStep> = view.workflow_steps.iter().find(|s| s.id == step_id);
    let Some(step) = step else {
        return col().child(empty_card(
            "PinIcon",
            t.tr("No steps available", "暂无可配置步骤"),
            t.tr("This task has no workflow steps.", "该任务没有工作流步骤。"),
            t,
        ));
    };

    if step.by != StepBy::Agent {
        return col().child(empty_card(
            "UserIcon",
            t.tr("Human step", "人工步骤"),
            t.tr(
                "Only agent steps can be pinned to a specific agent or model. Select an agent step above.",
                "仅智能体步骤支持固定执行智能体与模型，请在上方选择智能体步骤。",
            ),
            t,
        ));
    }

    let current_pin = view.pins.get(&step.id);
    let agents: Vec<(String, String)> = wb
        .live
        .as_ref()
        .map(|live| {
            live.agents()
                .iter()
                .filter(|a| {
                    matches!(a.state, Availability::Available | Availability::Unchecked)
                        && a.id != "fake-agent"
                })
                .map(|a| (a.id.clone(), a.name.clone()))
                .collect()
        })
        .unwrap_or_default();

    let mut agent_chips = row().flex_wrap().gap(px(6.0));
    if agents.is_empty() {
        agent_chips = agent_chips.child(
            div()
                .text_size(px(12.0))
                .text_color(t.c("text-tertiary"))
                .child(t.tr(
                    "No available agents reported by host.",
                    "主机尚未报告可用智能体。",
                )),
        );
    } else {
        for (a_idx, (aid, aname)) in agents.iter().enumerate() {
            let selected = wb.live_tasks.pin_agent_id.as_deref() == Some(aid.as_str());
            let aid_click = aid.clone();
            agent_chips = agent_chips.child(
                chip_btn(
                    SharedString::from(format!("tasks-pin-agent-{a_idx}")),
                    aname.clone(),
                    selected,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.live_tasks.pin_agent_id = Some(aid_click.clone());
                    cx.notify();
                })),
            );
        }
    }

    let mut card = surface_card(t)
        .p(px(14.0))
        .gap(px(10.0))
        .child(
            row()
                .justify_between()
                .gap(px(8.0))
                .child(
                    row()
                        .gap(px(8.0))
                        .child(icon("PinIcon", 15.0, t.c("info")))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.c("text-primary"))
                                .child(if t.zh {
                                    format!("步骤「{}」执行模型固定", step.name)
                                } else {
                                    format!("Pin agent for {}", step.name)
                                }),
                        ),
                )
                .child(pill_badge(
                    if current_pin.is_some() {
                        t.tr("Pinned", "已固定")
                    } else {
                        t.tr("Auto", "自动")
                    },
                    if current_pin.is_some() {
                        t.c("info-tint")
                    } else {
                        t.c("bg-subtle")
                    },
                    if current_pin.is_some() {
                        t.c("info")
                    } else {
                        t.c("text-secondary")
                    },
                )),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(t.c("text-secondary"))
                .child(t.tr(
                    "Override which agent and model run this step for this task only. Permission policy is inherited and cannot be escalated here.",
                    "仅针对当前任务覆盖此步骤的执行智能体与模型。权限策略保持继承，不可在此提权。",
                )),
        )
        .child(
            col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Agent", "智能体")),
                )
                .child(agent_chips),
        );

    if let Some(model_inp) = wb.live_tasks.pin_model_input.as_ref() {
        card = card.child(
            col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Model (optional)", "模型（可选）")),
                )
                .child(render_input_box(model_inp, t)),
        );
    }

    if let Some(effort_inp) = wb.live_tasks.pin_effort_input.as_ref() {
        card = card.child(
            col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("text-tertiary"))
                        .child(t.tr("Effort (optional)", "推理强度（可选）")),
                )
                .child(render_input_box(effort_inp, t)),
        );
    }

    let tid_clear = view.summary.id.clone();
    let sid_clear = step.id.clone();
    let tid_save = view.summary.id.clone();
    let sid_save = step.id.clone();

    let pin_card = card.child(
        row()
            .justify_end()
            .flex_wrap()
            .gap(px(8.0))
            .child(
                action_btn(
                    "tasks-pin-reset",
                    Some("SparklesIcon"),
                    t.tr("Back to Auto", "恢复自动"),
                    false,
                    t,
                )
                .when(!act.ready || act.busy, |el| el.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.submit_live_task_pin(tid_clear.clone(), sid_clear.clone(), true, cx);
                })),
            )
            .child(
                action_btn(
                    "tasks-pin-save",
                    Some("PinIcon"),
                    t.tr("Save pin", "保存固定"),
                    true,
                    t,
                )
                .when(
                    !act.ready || act.busy || wb.live_tasks.pin_agent_id.is_none(),
                    |el| el.opacity(0.5),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.submit_live_task_pin(tid_save.clone(), sid_save.clone(), false, cx);
                })),
            ),
    );

    let mut stack = col().gap(px(10.0)).child(pin_card);
    if view.summary.status == TaskStatus::Running {
        let current_perm = view.permission_level.as_deref();
        let tid_perm = view.summary.id.clone();
        let modes: [(&'static str, &'static str, &'static str); 4] = [
            ("ask", "Ask", "询问确认"),
            ("accept-edits", "Accept edits", "自动同意编辑"),
            ("auto", "Auto", "自动执行"),
            ("full-access", "Full access", "完全权限"),
        ];
        stack =
            stack.child(
                surface_card(t)
                    .p(px(14.0))
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Task permission mode", "任务权限级别")),
                    )
                    .child(row().flex_wrap().gap(px(6.0)).children(
                        modes.into_iter().enumerate().map(|(m_idx, (key, en, zh))| {
                            let selected = current_perm == Some(key);
                            let tid_m = tid_perm.clone();
                            chip_btn(
                                SharedString::from(format!("tasks-perm-mode-{m_idx}")),
                                t.tr(en, zh),
                                selected,
                                t,
                            )
                            .when(!act.ready || act.busy, |el| el.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.update_live_task_permission_mode(tid_m.clone(), key, cx);
                                },
                            ))
                        }),
                    )),
            );

        let tid_reset_pool = view.summary.id.clone();
        let tid_add_pool = view.summary.id.clone();
        let pool_items = view.auto_pool.as_deref().unwrap_or(&[]);
        let restricted = view.auto_pool.is_some();
        let desc = if restricted {
            if pool_items.is_empty() {
                t.tr(
                    "Auto pool is empty; add at least one candidate or reset to unrestricted.",
                    "当前自动候选池为空，请至少添加一个候选模型或解除限制。",
                )
                .to_owned()
            } else if t.zh {
                format!("当前任务自动候选池已限定为 {} 项。", pool_items.len())
            } else {
                format!(
                    "Task Auto pool currently restricts selection to {} candidate(s).",
                    pool_items.len()
                )
            }
        } else {
            t.tr(
                "Unrestricted: Auto may pick any allowed agent/model. Add candidates below to narrow this task's pool.",
                "未限制：自动模式可从所有允许的智能体中选模。可在下方添加候选模型以限定本任务范围。",
            )
            .to_owned()
        };
        let mut pool_card = surface_card(t)
            .p(px(14.0))
            .gap(px(8.0))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(t.tr("Auto model pool", "自动选模候选池")),
                    )
                    .when(restricted, |el| {
                        el.child(
                            action_btn(
                                "tasks-pin-reset-pool",
                                Some("RefreshIcon"),
                                t.tr("Reset to unrestricted", "解除候选池限制"),
                                false,
                                t,
                            )
                            .h(px(24.0))
                            .text_size(px(11.5))
                            .when(!act.ready || act.busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.submit_live_task_reset_auto_pool(
                                        tid_reset_pool.clone(),
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.c("text-secondary"))
                    .child(desc),
            );
        if !pool_items.is_empty() {
            let mut chips = row().flex_wrap().gap(px(6.0));
            for (c_idx, cand) in pool_items.iter().enumerate() {
                let tid_rm = view.summary.id.clone();
                let label = format!(
                    "{} · {}",
                    agent_display_name(mark(&cand.agent_id)),
                    cand.model
                );
                chips = chips.child(
                    row()
                        .id(SharedString::from(format!("tasks-pool-cand-{c_idx}")))
                        .h(px(24.0))
                        .px(px(8.0))
                        .gap(px(5.0))
                        .rounded(px(6.0))
                        .bg(t.c("bg-subtle"))
                        .border_1()
                        .border_color(t.c("border-subtle"))
                        .text_size(px(11.5))
                        .text_color(t.c("text-primary"))
                        .child(label)
                        .child(
                            row()
                                .id(SharedString::from(format!("tasks-pool-rm-{c_idx}")))
                                .size(px(16.0))
                                .justify_center()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(t.c("bg-hover")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_live_task_auto_pool_candidate(
                                        tid_rm.clone(),
                                        c_idx,
                                        cx,
                                    );
                                }))
                                .child(icon("Cancel01Icon", 10.0, t.c("text-tertiary"))),
                        ),
                );
            }
            pool_card = pool_card.child(chips);
        }
        if !agents.is_empty() {
            let active_pool_agent = wb
                .live_tasks
                .pool_add_agent_id
                .as_deref()
                .unwrap_or_else(|| agents[0].0.as_str());
            let mut pool_agents_row = row().flex_wrap().gap(px(5.0));
            for (pa_idx, (aid, aname)) in agents.iter().enumerate() {
                let selected = active_pool_agent == aid.as_str();
                let aid_pick = aid.clone();
                pool_agents_row = pool_agents_row.child(
                    chip_btn(
                        SharedString::from(format!("tasks-pool-ag-{pa_idx}")),
                        aname.clone(),
                        selected,
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_tasks.pool_add_agent_id = Some(aid_pick.clone());
                        cx.notify();
                    })),
                );
            }
            pool_card = pool_card.child(pool_agents_row);
            if let Some(pool_inp) = wb.live_tasks.pool_model_input.as_ref() {
                pool_card = pool_card.child(
                    row()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(render_input_box(pool_inp, t)),
                        )
                        .child(
                            action_btn(
                                "tasks-pool-add-btn",
                                Some("SparklesIcon"),
                                t.tr("Add candidate", "加入候选池"),
                                false,
                                t,
                            )
                            .h(px(30.0))
                            .text_size(px(11.5))
                            .when(!act.ready || act.busy, |b| b.opacity(0.5))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.add_live_task_auto_pool_candidate(
                                        tid_add_pool.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        ),
                );
            }
        }
        stack = stack.child(pool_card);
    }
    stack
}

fn render_input_box(inp: &Entity<InputState>, t: Theme) -> Div {
    row()
        .min_h(px(34.0))
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(t.c("border-default"))
        .bg(t.c("bg-surface"))
        .child(
            Input::new(inp)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .w_full()
                .text_size(px(12.5))
                .text_color(t.c("text-primary"))
                .px_0()
                .py_0(),
        )
}

fn task_status_colors(status: TaskStatus, t: Theme) -> (Hsla, Hsla) {
    match status {
        TaskStatus::Running => (t.c("info-tint"), t.c("info")),
        TaskStatus::Done => (t.c("success-tint"), t.c("success")),
        TaskStatus::Dropped => (t.c("danger-tint"), t.c("danger")),
        TaskStatus::Cancelled => (t.c("bg-subtle"), t.c("text-secondary")),
    }
}

fn step_state_color(state: StepState, t: Theme) -> Hsla {
    match state {
        StepState::Done => t.c("success"),
        StepState::Running => t.c("attention-dot"),
        StepState::NeedsYou => t.c("warning"),
        StepState::Error => t.c("danger"),
        StepState::Waiting => t.c("info"),
        StepState::NotReached => t.c("text-tertiary"),
    }
}

fn step_state_tint(state: StepState, t: Theme) -> Hsla {
    match state {
        StepState::Done => t.c("success-tint"),
        StepState::Running => t.c("info-tint"),
        StepState::NeedsYou => t.c("warning-tint"),
        StepState::Error => t.c("danger-tint"),
        StepState::Waiting => t.c("info-tint"),
        StepState::NotReached => t.c("bg-subtle"),
    }
}
