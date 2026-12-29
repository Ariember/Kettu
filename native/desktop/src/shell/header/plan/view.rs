use super::{
    Plan, Rows,
    rows::{Row, Tone, duration},
};
use crate::{
    Theme, Workbench,
    board::PlanStepState,
    reminders_live::format_relative_ago,
    thread::render_working_dots,
    ui::{self, col, icon, row},
};
use gpui::{Bounds, Context, Div, Role, canvas, div, fill, point, prelude::*, px, size};

fn meter(plan: &Plan, t: Theme) -> gpui::Stateful<Div> {
    let scale = t.ui_scale();
    let progress = plan.progress.clone();
    let label = if t.zh {
        format!("已完成 {} 步，共 {} 步", progress.done, progress.total)
    } else {
        format!("{} of {} steps done", progress.done, progress.total)
    };
    let (current, waiting) = (plan.current, plan.waiting);
    div()
        .id("plan-meter")
        .role(Role::Group)
        .aria_label(label)
        .w_full()
        .h(px(6. * scale))
        .overflow_hidden()
        .rounded_full()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let width = f32::from(bounds.size.width);
                    let step = width / progress.total as f32;
                    let gap = if step >= 4. * scale { 2. * scale } else { 0. };
                    let mut start = 0;
                    for (i, entry) in progress.steps.iter().enumerate() {
                        if gap == 0.
                            && progress
                                .steps
                                .get(i + 1)
                                .is_some_and(|next| next.state == entry.state)
                        {
                            continue;
                        }
                        let color = match entry.state {
                            PlanStepState::Completed => "status-dot-live",
                            PlanStepState::InProgress if waiting => "attention-dot",
                            PlanStepState::InProgress if current => "control-on",
                            PlanStepState::InProgress => "shell-faint",
                            PlanStepState::Pending => "bg-selected",
                        };
                        let x = start as f32 * step;
                        let end = if i + 1 == progress.total {
                            width
                        } else {
                            (i + 1) as f32 * step - gap
                        };
                        let rect = Bounds::new(
                            point(bounds.origin.x + px(x), bounds.origin.y),
                            size(px(end - x), bounds.size.height),
                        );
                        window.paint_quad(fill(rect, t.c(color)));
                        start = i + 1;
                    }
                },
            )
            .size_full(),
        )
}

fn chevron(open: bool, t: Theme) -> Div {
    let scale = t.ui_scale();
    row()
        .size(px(16. * scale))
        .justify_center()
        .flex_none()
        .child(icon(
            if open {
                "ArrowDown01Icon"
            } else {
                "ArrowRight01Icon"
            },
            13. * scale,
            t.c("shell-muted"),
        ))
}

fn mark(tone: Option<Tone>, id: usize, t: Theme) -> Div {
    let scale = t.ui_scale();
    let mark = row().size(px(16. * scale)).justify_center().flex_none();
    match tone {
        Some(Tone::Done) => mark.child(icon("Tick02Icon", 14. * scale, t.c("status-dot-live"))),
        Some(Tone::Waiting) => {
            mark.child(icon("HelpCircleIcon", 14. * scale, t.c("attention-dot")))
        }
        Some(Tone::Failed) => mark.child(icon("Cancel01Icon", 14. * scale, t.c("danger"))),
        Some(Tone::Running | Tone::Background) => {
            let color = if tone == Some(Tone::Background) {
                "shell-muted"
            } else {
                "control-on"
            };
            mark.child(render_working_dots(
                ("plan-dots", id),
                t,
                12. * scale,
                t.c(color),
            ))
        }
        None => mark.child(
            div()
                .size(px(7. * scale))
                .rounded_full()
                .bg(t.c("shell-line-strong")),
        ),
    }
}

impl Workbench {
    fn pin_plan_panel(&mut self, cx: &mut Context<Self>) {
        self.header_popup.pinned = true;
        self.header_popup.hover.timer = None;
        cx.notify();
    }

    pub(in crate::shell::header) fn render_plan_row(
        &self,
        parent: usize,
        plan: &Plan,
        rows: &Rows,
        item: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let muted = t.c("shell-muted");
        let line = |id: &'static str, i: usize, label: String| {
            let line = row();
            #[cfg(feature = "visual-tests")]
            let line = ui::test_target(line, &format!("{id}-{i}"));
            line.id((id, i))
                .role(Role::Group)
                .aria_label(label)
                .w_full()
                .min_w_0()
                .rounded(px(7.))
                .gap(px(7. * scale))
                .px(px(6. * scale))
                .py(px(5. * scale))
                .line_height(px(19. * scale))
        };
        let button = |d: gpui::Stateful<Div>| {
            d.role(Role::Button)
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(|s| s.bg(t.c("bg-hover")))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
        };
        let meta = |time: String| {
            div()
                .flex_none()
                .text_size(px(t.ui - 1.))
                .text_color(muted)
                .child(time)
        };
        let mid = || div().min_w_0().flex_1();
        let Some(&kind) = rows.items.get(item) else {
            return div();
        };
        match kind {
            Row::Header => {
                let updated = self.sessions[parent]
                    .host_info
                    .task_plan
                    .as_ref()
                    .and_then(|task| task.updated_at);
                let header = row()
                    .gap(px(6. * scale))
                    .min_w_0()
                    .w_full()
                    .child(
                        div()
                            .flex_none()
                            .font_weight(ui::ui_medium(t))
                            .text_color(t.c("shell-strong"))
                            .child(t.tr("Plan", "任务进度")),
                    )
                    .child(meta(plan.count()))
                    .child(mid())
                    .map(|d| {
                        if let Some((fact, color)) = &rows.fact {
                            d.child(
                                ui::test_target(div(), "plan-panel-fact")
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(*color)
                                    .child(fact.clone()),
                            )
                        } else if let Some(at) = updated {
                            let ago = format_relative_ago(at, rows.now, t.zh);
                            let label = if t.zh {
                                format!("{ago}更新")
                            } else {
                                format!("Updated {ago}")
                            };
                            d.child(
                                ui::test_target(div(), "plan-updated")
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(muted)
                                    .child(label),
                            )
                        } else {
                            d
                        }
                    });
                col()
                    .flex_none()
                    .h(px(44. * scale))
                    .px(px(6. * scale))
                    .gap(px(6. * scale))
                    .mb(px(4. * scale))
                    .border_b_1()
                    .border_color(t.c("border-subtle"))
                    .child(header)
                    .child(meter(plan, t))
            }
            Row::Early(count, elapsed) => {
                let label = if t.zh {
                    format!("前 {count} 步")
                } else {
                    format!("First {count} steps")
                };
                let open = self.header_popup.plan.early;
                ui::test_target(div(), "plan-fold-early").child(
                    button(line("plan-early", parent, label.clone()))
                        .aria_expanded(open)
                        .text_color(muted)
                        .child(chevron(open, t))
                        .child(mid().child(label))
                        .when_some(elapsed.and_then(|ms| duration(ms, t.zh)), |d, text| {
                            d.child(meta(text))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.header_popup.plan.early = !open;
                            this.pin_plan_panel(cx);
                        })),
                )
            }
            Row::Step {
                index,
                folds,
                open,
                elapsed,
            } => {
                let step = &plan.progress.steps[index];
                let (tone, status) = match step.state {
                    PlanStepState::Completed => (Some(Tone::Done), t.tr("Done", "已完成")),
                    PlanStepState::Pending => (None, t.tr("Not started", "待开始")),
                    PlanStepState::InProgress if plan.waiting => {
                        (Some(Tone::Waiting), t.tr("Needs your answer", "等你回答"))
                    }
                    PlanStepState::InProgress if plan.current => {
                        (Some(Tone::Running), t.tr("In progress", "进行中"))
                    }
                    PlanStepState::InProgress => (None, t.tr("Stopped", "已停下")),
                };
                let time = elapsed.and_then(|ms| duration(ms, t.zh));
                let mut label = format!("{} · {status}", step.text);
                if let Some(time) = &time {
                    label.push_str(&format!(" · {time}"));
                }
                let indicator = mark(tone, item, t);
                let indicator = if tone == Some(Tone::Running) {
                    ui::test_target(indicator, "plan-running")
                } else {
                    indicator
                };
                let line = line("plan-line", index, label)
                    .items_start()
                    .child(indicator.mt(px(1.5 * scale)))
                    .child(
                        mid()
                            .when(tone != Some(Tone::Running), |d| {
                                d.text_color(t.c("text-secondary"))
                            })
                            .child(step.text.clone()),
                    )
                    .when(folds, |d| d.child(chevron(open, t)))
                    .when_some(time, |d, text| d.child(meta(text)));
                if !folds {
                    return div().child(line);
                }
                let key = step.text.clone();
                div().child(button(line).aria_expanded(open).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.header_popup.plan.toggle(index, key.clone(), false);
                        this.pin_plan_panel(cx);
                    },
                )))
            }
            Row::Kid(id, tone) => {
                let Some(child) = self.sessions.get(id) else {
                    return div();
                };
                let title = if child.title.trim().is_empty() {
                    t.tr("Subagent", "子智能体").to_owned()
                } else {
                    child.title.clone()
                };
                let agent = (self.sessions[parent].live.agent_id != child.live.agent_id
                    && !child.live.agent_id.is_empty())
                .then(|| self.session_agent_model(id).1)
                .filter(|name| !name.is_empty());
                let (status, color) = match tone {
                    Tone::Waiting => (t.tr("Needs approval", "等你确认"), t.c("warning")),
                    Tone::Failed => (t.tr("Failed", "出错"), t.c("danger")),
                    Tone::Running => (t.tr("Running", "运行中"), muted),
                    Tone::Background => (t.tr("Background", "后台运行"), muted),
                    Tone::Done => (t.tr("Done", "已完成"), muted),
                };
                let time = tone
                    .elapsed(child, rows.now)
                    .and_then(|ms| duration(ms, t.zh));
                let detail = time
                    .as_ref()
                    .map_or_else(|| status.to_owned(), |time| format!("{status} · {time}"));
                let label = if t.zh {
                    format!("跳转到子会话 {title}（{detail}）")
                } else {
                    format!("Open sub-session {title} ({detail})")
                };
                let right = match tone {
                    Tone::Waiting | Tone::Failed => Some(status.to_owned()),
                    _ => time,
                };
                div().child(
                    button(line("plan-kid", item, label))
                        .pl(px(29. * scale))
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("text-secondary"))
                        .child(mark(Some(tone), item, t))
                        .child(mid().truncate().child(title))
                        .when_some(agent, |d, name| {
                            d.child(
                                div()
                                    .max_w(px(76. * scale))
                                    .truncate()
                                    .text_color(muted)
                                    .child(name),
                            )
                        })
                        .when_some(right, |d, text| d.child(meta(text).text_color(color)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_header_popup(cx);
                            if this.workspace_includes_local()
                                && this.parent_session(id) == Some(parent)
                            {
                                this.focus_split(parent, window, cx);
                                this.open_session(id, window, cx);
                            }
                        })),
                )
            }
            Row::More { index, count, open } => {
                let label = if open {
                    t.tr("Show less", "收起").to_owned()
                } else if t.zh {
                    format!("还有 {count} 个")
                } else {
                    format!("{count} more")
                };
                let key = plan.progress.steps[index].text.clone();
                div().child(
                    button(line("plan-more", index, label.clone()))
                        .aria_expanded(open)
                        .pl(px(29. * scale))
                        .text_size(px(t.ui - 1.))
                        .text_color(muted)
                        .child(chevron(open, t))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.header_popup.plan.toggle(index, key.clone(), true);
                            this.pin_plan_panel(cx);
                        })),
                )
            }
        }
    }
}
