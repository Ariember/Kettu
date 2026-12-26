use super::{
    model::{BoardSectionId as Section, PlanStepState},
    widgets::*,
};
use crate::{
    Workbench,
    ui::{col, icon, row},
};
use gpui::{
    Context, CursorStyle, Div, Empty, FontWeight, KeyDownEvent, div, prelude::*, px, relative,
};
use gpui_component::tooltip::Tooltip;

impl Workbench {
    fn rollup(&self, id: Section) -> String {
        let t = self.theme;
        let shown = self.board.section_shown_len(id);
        let history = self.board.section_history_len(id);
        let count = shown + history;
        match id {
            Section::Git => format!(
                "{} · {}",
                self.board.project.branch.as_deref().unwrap_or(""),
                self.board.project.changes(t)
            ),
            Section::Artifacts => {
                let n = count + self.board.demo.len();
                format!(
                    "{n} {}",
                    t.tr(if n == 1 { "artifact" } else { "artifacts" }, "个产物")
                )
            }
            Section::Status => {
                let plugin_count = self.board.plugin_status.len();
                let ref_count = count.saturating_sub(plugin_count);
                if plugin_count == 0 {
                    format!(
                        "{count} {}",
                        t.tr(
                            if count == 1 {
                                "reference"
                            } else {
                                "references"
                            },
                            "条引用"
                        )
                    )
                } else if ref_count == 0 {
                    format!(
                        "{plugin_count} {}",
                        t.tr(
                            if plugin_count == 1 {
                                "status item"
                            } else {
                                "status items"
                            },
                            "条状态"
                        )
                    )
                } else {
                    format!("{count} {}", t.tr("items", "条状态"))
                }
            }
            _ if self.board.section_history_only(id) => {
                format!("{count} {}", t.tr("ended", "条历史"))
            }
            _ => {
                let mut parts = Vec::new();
                let waiting = self.board.section_waiting_len(id);
                let running = shown.saturating_sub(waiting);
                if waiting > 0 {
                    parts.push(format!("{waiting} {}", t.tr("waiting", "待答")));
                }
                if running > 0 {
                    parts.push(format!("{running} {}", t.tr("running", "运行中")));
                }
                parts.join(" · ")
            }
        }
    }

    pub(super) fn board_header(&self, id: Section, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let group = &self.board.groups[id.index()];
        let shown_len = self.board.section_shown_len(id);
        let waiting_len = self.board.section_waiting_len(id);
        let failed = self.board.section_failed(id);
        let open = self.board.open(id);
        let first = self.board.visible.first() == Some(&id) && self.board.plan.is_none();
        let multi = self.board.visible.len() > 1;
        let dot = if waiting_len > 0
            || (id == Section::Git && self.board.project.behind > 0)
            || (id == Section::Status && self.board.plugin_status_attention && !failed)
        {
            Some(t.c("attention-dot"))
        } else if (matches!(id, Section::Agents | Section::Terminals) && shown_len > 0)
            || (id == Section::Git
                && (self.board.project.changed > 0 || self.board.project.ahead > 0))
        {
            Some(t.c("code-success"))
        } else if failed {
            Some(t.c("danger"))
        } else {
            None
        };
        let label = id.title(t);
        let prompt = if t.zh {
            format!("折叠或展开{label}")
        } else {
            format!("Toggle {label}")
        };
        let drag_tip = t.tr(
            "Drag to reorder section · Alt + ↑/↓",
            "按住拖拽调整分区顺序 · Alt + ↑/↓",
        );
        let title = trigger(("board-section", id.index()), prompt, t)
            .aria_expanded(open)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.board.toggle(id, false);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if !event.keystroke.modifiers.alt || event.keystroke.is_ime_in_progress() {
                    return;
                }
                let delta = match event.keystroke.key.as_str() {
                    "up" => -1,
                    "down" => 1,
                    _ => return,
                };
                if let Some(i) = this.board.visible.iter().position(|&s| s == id)
                    && let Some(&target) = this.board.visible.get(i.saturating_add_signed(delta))
                {
                    this.board.reorder(id, target);
                    cx.stop_propagation();
                    window.prevent_default();
                    cx.notify();
                }
            }))
            .flex_1()
            .min_w_0()
            .min_h(px(t.ui + 13.))
            .px(px(5.))
            .gap(px(6.))
            .child(
                div()
                    .flex_none()
                    .text_size(px(t.ui - 1.))
                    .font_weight(if self.board.floating {
                        crate::ui::text_medium(label)
                    } else {
                        FontWeight::SEMIBOLD
                    })
                    .text_color(if open {
                        t.c("text-secondary")
                    } else {
                        t.c("text-tertiary")
                    })
                    .child(label),
            )
            .child(crate::ui::chevron(
                ("board-section-chev", id.index()),
                open,
                12.,
                t.c("text-tertiary"),
                t,
            ))
            .when(!open, |d| {
                d.child(
                    row()
                        .ml_auto()
                        .min_w_0()
                        .gap(px(6.))
                        .pl(px(6.))
                        .when_some(dot, |d, c| {
                            d.child(div().size(px(6.)).flex_none().rounded_full().bg(c))
                        })
                        .child(
                            hint(self.rollup(id), t)
                                .truncate()
                                .when(waiting_len > 0, |d| d.text_color(t.c("attention"))),
                        ),
                )
            });
        let mut top = row()
            .group("board-header")
            .relative()
            .w_full()
            .min_w_0()
            .pl(px(16.))
            .pr(px(10.))
            .gap(px(4.));
        if multi {
            top = top.child(
                row()
                    .id(("board-grip", id.index()))
                    .absolute()
                    .left(px(2.))
                    .top(px(2.))
                    .w(px(14.))
                    .h(px(22.))
                    .justify_center()
                    .rounded(px(4.))
                    .cursor(CursorStyle::OpenHand)
                    .opacity(0.)
                    .group_hover("board-header", |s| s.opacity(1.))
                    .tooltip(move |window, cx| Tooltip::new(drag_tip).build(window, cx))
                    .on_drag(id, |_, _, _, cx| cx.new(|_| Empty))
                    .child(icon("DragDropVerticalIcon", 12., t.c("text-tertiary"))),
            );
        }
        top = top.child(title);
        if id == Section::Status {
            let active = self.active;
            let urls = self.board.github_reference_urls();
            if self.live.is_some()
                && !urls.is_empty()
                && self
                    .sessions
                    .get(active)
                    .is_some_and(|s| s.live.current() && !s.is_draft())
            {
                top = top.child(
                    icon_button(
                        "board-github-refresh",
                        "RefreshIcon",
                        t.tr("Refresh GitHub status", "刷新 GitHub 状态"),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.refresh_board_github(active, urls.clone(), true, cx);
                    })),
                );
            }
        }
        if id == Section::Terminals {
            let active = self.active;
            if self.live.is_some()
                && self
                    .sessions
                    .get(active)
                    .is_some_and(|s| s.live.current() && !s.is_draft())
            {
                top = top.child(
                    icon_button(
                        "board-bg-refresh",
                        "RefreshIcon",
                        t.tr("Refresh background tasks", "刷新后台任务"),
                        t,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.refresh_live_board(active, cx);
                    })),
                );
            }
            let bg_first = self
                .board
                .bg_shown
                .first()
                .or(self.board.bg_history.first())
                .and_then(|&ix| self.board.bg_tasks.get(ix))
                .map(|b| b.task.id.clone());
            let cmd_first = group.shown.first().or(group.history.first()).copied();
            if bg_first.is_some() || cmd_first.is_some() {
                let tip = t.tr(
                    "Inspect all command run logs in this session",
                    "查看当前会话全部命令运行记录与完整日志",
                );
                top = top.child(
                    trigger("board-logs", tip, t)
                        .px(px(5.))
                        .h(px(22.))
                        .gap(px(4.))
                        .flex_none()
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .child(icon("ArrowExpand01Icon", 11., t.c("text-tertiary")))
                        .child(hint(t.tr("Logs", "运行记录"), t))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(task_id) = bg_first.clone() {
                                this.open_board_bg_logs(task_id, window, cx);
                            } else if let Some(entry) = cmd_first {
                                this.open_board_logs(entry, window, cx);
                            }
                        })),
                );
            }
        }
        col()
            .w_full()
            .drag_over::<Section>(move |s, source, _, _| {
                if *source != id {
                    s.bg(t.c("control-on-tint"))
                } else {
                    s
                }
            })
            .on_drop(cx.listener(move |this, from: &Section, _, cx| {
                this.board.reorder(*from, id);
                cx.notify();
            }))
            .when(!self.board.floating && !first, |d| {
                let d = d.pt(px(8.));
                d.child(div().mx(px(14.)).h(px(1.)).bg(t.c("border-subtle")))
            })
            .child(
                top.when(!self.board.floating, |d| d.mt(px(9.)))
                    .mb(px(if open {
                        3.
                    } else if self.board.floating {
                        0.
                    } else {
                        1.
                    })),
            )
    }

    pub(super) fn board_drawer(&self, id: Section, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let history_len = self.board.section_history_len(id);
        let failed = self.board.section_failed(id);
        let open = self.board.drawer_open(id);
        let label = match id {
            Section::Artifacts => t.tr("More artifacts", "展开其余产物"),
            Section::Status if !self.board.plugin_status_history.is_empty() => {
                t.tr("More", "展开其余")
            }
            Section::Status => t.tr("More references", "展开其余引用"),
            _ => t.tr("Ended", "已结束"),
        };
        let label = format!("{label} · {history_len}");
        col()
            .mx(px(14.))
            .mt(px(4.))
            .pt(px(4.))
            .when(!self.board.floating, |d| {
                d.border_t_1().border_color(t.c("border-subtle"))
            })
            .child(
                trigger(("board-history", id.index()), label.clone(), t)
                    .h(px(t.ui + 13.))
                    .aria_expanded(open)
                    .gap(px(6.))
                    .px(px(6.))
                    .when(failed, |d| {
                        d.child(div().size(px(5.)).rounded_full().bg(t.c("danger")))
                    })
                    .child(hint(label, t).flex_1().truncate())
                    .child(crate::ui::chevron_down_up(
                        ("board-history-chev", id.index()),
                        open,
                        11.,
                        t.c("text-tertiary"),
                        t,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.board.toggle(id, true);
                        cx.notify();
                    })),
            )
    }

    pub(super) fn board_plan(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let Some(plan) = &self.board.plan else {
            return div();
        };
        let label = t.tr("Task progress", "任务进度");
        let progress = format!("{} / {}", plan.done, plan.total);
        let open = self.board.plan_open();
        let heading = row()
            .min_w_0()
            .w_full()
            .h(px(t.ui + 13.))
            .gap(px(6.))
            .child(title(label, t))
            .child(hint(progress.clone(), t))
            .when(!plan.steps.is_empty(), |d| {
                d.child(crate::ui::chevron_down_up(
                    "board-plan-chev",
                    open,
                    12.,
                    t.c("text-tertiary"),
                    t,
                ))
            });
        let bar = div()
            .h(px(4.))
            .w_full()
            .bg(t.c("bg-selected"))
            .rounded_full()
            .child(
                div()
                    .h_full()
                    .rounded_full()
                    .bg(t.c("success"))
                    .w(relative(plan.done as f32 / plan.total as f32)),
            );
        let body = col()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .child(heading)
            .child(bar);
        let mut plan_row = row()
            .w_full()
            .min_w_0()
            .px(px(14.))
            .when(!self.board.floating, |d| d.pt(px(8.)).pb(px(6.)))
            .when(self.board.floating && open && !plan.steps.is_empty(), |d| {
                d.pb(px(6.))
            })
            .gap(px(4.));
        plan_row = if plan.steps.is_empty() {
            plan_row.child(body)
        } else {
            plan_row.child(
                trigger("board-plan", format!("{label} {progress}"), t)
                    .flex_1()
                    .min_w_0()
                    .px(px(4.))
                    .aria_expanded(open)
                    .child(body)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.board.toggle_plan();
                        cx.notify();
                    })),
            )
        };
        plan_row.when_some(plan.msg_ix, |d, index| {
            d.child(self.locate_button(index, cx))
        })
    }

    pub(super) fn board_step(&self, index: usize) -> Div {
        let t = self.theme;
        let Some(step) = self.board.plan.as_ref().and_then(|p| p.steps.get(index)) else {
            return div();
        };
        let mut line = row().w_full().gap(px(8.)).px(px(18.)).py(px(4.));
        line = match step.state {
            PlanStepState::Completed => {
                line.child(icon("CheckmarkCircle02Icon", 14., t.c("success")))
            }
            PlanStepState::Pending => line.child(
                div()
                    .size(px(12.))
                    .mx(px(1.))
                    .flex_none()
                    .rounded_full()
                    .border_1()
                    .border_color(t.c("text-disabled")),
            ),
            PlanStepState::InProgress => line.child(
                row()
                    .size(px(14.))
                    .justify_center()
                    .child(working_dots(t.c("attention"), t)),
            ),
        };
        line.child(
            hint(step.text.clone(), t)
                .flex_1()
                .when(step.state == PlanStepState::InProgress, |d| {
                    d.text_color(t.c("text-primary"))
                }),
        )
    }
}
