use super::{Chip, Detail, PlanStepState, Workbench, pr_badge_color, ui};
use crate::ui::{col, icon, row};
use gpui::{Context, Div, ListAlignment, ListState, Role, div, list, prelude::*, px};

fn step_indicator(state: PlanStepState, running: bool, t: ui::Theme) -> Div {
    let scale = t.ui_scale();
    let accent = t.c("thread-trail");
    row()
        .mt(px(2.5 * scale))
        .size(px(14. * scale))
        .flex_none()
        .justify_center()
        .rounded_full()
        .bg(t.c("bg-surface"))
        .map(|d| match state {
            PlanStepState::Completed => {
                d.bg(accent)
                    .child(icon("Tick02Icon", 11. * scale, t.c("bg-surface")))
            }
            _ if running => d.child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let arc = |sweep, color, window: &mut gpui::Window| {
                            crate::sidebar::paint_ring_arc(
                                window,
                                bounds.center(),
                                6. * scale,
                                1.6 * scale,
                                0.6,
                                sweep,
                                color,
                            );
                        };
                        arc(std::f32::consts::TAU, accent.opacity(0.16), window);
                        arc(2.2, accent, window);
                    },
                )
                .size_full(),
            ),
            _ => d.border_1().border_color(t.c("shell-line-strong")),
        })
}

impl Workbench {
    pub(super) fn header_details(
        &self,
        index: usize,
        chips: &[&Chip],
        height: f32,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let scale = self.theme.ui_scale();
        let count = |chip: &Chip| match &chip.detail {
            Detail::Plan(plan) => 1 + plan.progress.steps.len(),
            Detail::Family(children) => children.len(),
            Detail::PullRequests => self.sessions[index].live.prs().len(),
            Detail::Pane(_) => 1,
            Detail::More => 0,
        };
        let total = chips.iter().map(|chip| count(chip)).sum::<usize>();
        let inner = (height - 16.).max(1.);
        let body = div().max_h(px(height)).p(px(8.));
        // Short popovers hug their contents. Once the minimum row heights
        // fill the viewport, use a single list, including the overflow menu.
        if total as f32 * 28. * scale <= inner {
            let mut rows = col().min_w_0();
            for chip in chips {
                for item in 0..count(chip) {
                    rows = rows.child(self.detail_row(index, chip, item, cx));
                }
            }
            return body
                .id("header-popup-scroll")
                .overflow_y_scroll()
                .child(rows)
                .into_any_element();
        }
        let groups: Vec<_> = chips
            .iter()
            .map(|&chip| (chip.clone(), count(chip)))
            .collect();
        let state = self
            .header_popup
            .rows
            .get_or_init(|| ListState::new(total, ListAlignment::Top, px(64.)));
        let previous = state.item_count();
        if total != previous {
            let unchanged = previous.min(total);
            state.splice(unchanged..previous, total - unchanged);
        }
        let items = list(
            state.clone(),
            cx.processor(move |this, mut item: usize, _, cx| {
                for (chip, len) in &groups {
                    if item < *len {
                        return this.detail_row(index, chip, item, cx).into_any_element();
                    }
                    item -= len;
                }
                div().into_any_element()
            }),
        );
        body.child(
            div()
                .relative()
                .h(px(inner))
                .w_full()
                .overflow_hidden()
                .child(items.size_full())
                .child(ui::scrollbar("header-popup-scroll", state, self.theme)),
        )
        .into_any_element()
    }

    fn detail_row(&self, index: usize, chip: &Chip, item: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let line = |id: &'static str, i: usize, label: String| {
            let line = row();
            #[cfg(feature = "visual-tests")]
            let line = ui::test_target(line, &format!("{id}-{i}"));
            line.id((id, i))
                .role(Role::Button)
                .aria_label(label)
                .w_full()
                .min_w_0()
                .rounded(px(7.))
                .gap(px(8.))
                .p(px(7. * scale))
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .hover(|s| s.bg(t.c("bg-hover")))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
        };
        let mut body = col().min_w_0().pb(px(2.));
        match &chip.detail {
            Detail::Plan(plan) if item == 0 => {
                let updated = self.sessions[index]
                    .host_info
                    .task_plan
                    .as_ref()
                    .and_then(|p| p.updated_at)
                    .map(|at| {
                        let age = crate::reminders_live::format_relative_ago(
                            at,
                            crate::reminders_live::now_millis(),
                            t.zh,
                        );
                        if t.zh {
                            format!("{age}更新")
                        } else {
                            format!("Updated {age}")
                        }
                    });
                body = body.child(
                    row()
                        .px(px(7. * scale))
                        .py(px(4. * scale))
                        .gap(px(9. * scale))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(ui::ui_medium(t))
                                .child(t.tr("Task progress", "任务进度")),
                        )
                        .when_some(updated, |d, text| {
                            d.child(
                                ui::test_target(div(), "plan-updated")
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("text-tertiary"))
                                    .child(text),
                            )
                        })
                        .child(div().text_color(t.c("text-secondary")).child(plan.count())),
                );
            }
            Detail::Plan(plan) => {
                let msg_ix = plan.progress.msg_ix;
                let i = item - 1;
                if let Some(step) = plan.progress.steps.get(i) {
                    let running = step.state == PlanStepState::InProgress && plan.current;
                    let status = match step.state {
                        PlanStepState::Completed => t.tr("Completed", "已完成"),
                        PlanStepState::InProgress if running => t.tr("In progress", "进行中"),
                        PlanStepState::InProgress => t.tr("Unfinished", "未完成"),
                        PlanStepState::Pending => t.tr("Pending", "未开始"),
                    };
                    let accent = t.c("thread-trail");
                    let mark = step_indicator(step.state, running, t);
                    let label = format!("{status} · {}", step.text);
                    let step_row = if let Some(ix) = msg_ix {
                        line("plan-line", i, label).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.close_header_popup(cx);
                                this.focus_split(index, window, cx);
                                this.sessions[index].reveal(ix);
                                cx.notify();
                            },
                        ))
                    } else {
                        row()
                            .id(("plan-line", i))
                            .role(Role::Group)
                            .aria_label(label)
                            .w_full()
                            .px(px(7. * scale))
                            .gap(px(8.))
                    };
                    body = body
                        .pb(px(0.))
                        .relative()
                        .when(plan.progress.total > 1, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .left(px(14. * scale - 0.5))
                                    .top(px(if i == 0 { 15. * scale } else { 0. }))
                                    .when(i + 1 == plan.progress.total, |d| d.h(px(15. * scale)))
                                    .when(i + 1 < plan.progress.total, |d| d.bottom_0())
                                    .w(px(1.))
                                    .bg(t.c("shell-line-strong")),
                            )
                        })
                        .child(
                            step_row
                                .relative()
                                .items_start()
                                .py(px(5.5 * scale))
                                .child(mark)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .line_height(px(19. * scale))
                                        .when(!running, |d| d.text_color(t.c("text-secondary")))
                                        .child(step.text.clone()),
                                )
                                .when(running, |d| {
                                    d.child(
                                        ui::test_target(div(), "plan-running")
                                            .flex_none()
                                            .line_height(px(19. * scale))
                                            .text_size(px(t.ui - 1.))
                                            .text_color(accent)
                                            .child(status),
                                    )
                                }),
                        );
                }
            }
            Detail::Family(children) => {
                if let Some(&child) = children.get(item)
                    && let Some(session) = self.sessions.get(child)
                {
                    let label = session.title.clone();
                    let status = if session.waiting {
                        t.tr("Waiting", "待处理")
                    } else if session.running {
                        t.tr("Running", "运行中")
                    } else {
                        t.tr("Idle", "空闲")
                    };
                    body = body.child(
                        line("child-session", child, format!("{label} · {status}"))
                            .child(icon(
                                session.agent,
                                15.,
                                crate::sidebar::agent_mark_color(session.agent, t),
                            ))
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .child(
                                div()
                                    .text_size(px(t.ui - 1.))
                                    .text_color(t.c("text-secondary"))
                                    .child(status),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_header_popup(cx);
                                if this.header_children(index, true).rows.contains(&child) {
                                    this.focus_split(index, window, cx);
                                    this.open_session(child, window, cx);
                                }
                            })),
                    );
                }
            }
            Detail::PullRequests => {
                if let Some(pr) = self.sessions[index].live.prs().get(item) {
                    let label = format!("{}/{}#{}", pr.owner, pr.repo, pr.number);
                    let url = pr.url.clone();
                    body = body.child(
                        line("session-pr", item, label.clone())
                            .child(icon(chip.glyph, 14. * scale, pr_badge_color(pr.state, t)))
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .child(icon("ArrowUpRight01Icon", 12., t.c("shell-muted")))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_header_popup(cx);
                                this.request_link(&url, window, cx);
                            })),
                    );
                }
            }
            Detail::Pane(pane) => {
                let key = (index, chip.id);
                let pane = *pane;
                body = body.child(
                    line(chip.id, index, chip.label.clone())
                        .child(chip.mark(t))
                        .child(div().min_w_0().truncate().child(chip.label.clone()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.activate_header_chip(key, Some(pane), window, cx);
                        })),
                );
            }
            Detail::More => {}
        }
        body
    }
}
