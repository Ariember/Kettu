use super::{Chip, Detail, PlanStepState, Workbench, pr_badge_color, ui};
use crate::ui::{col, icon, row};
use gpui::{Context, Div, ListAlignment, ListState, Role, div, list, prelude::*, px};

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
                body = body.child(
                    row()
                        .px(px(6.))
                        .py(px(5.))
                        .gap(px(7.))
                        .font_weight(ui::ui_medium(t))
                        .child(chip.mark(t))
                        .child(t.tr("Plan", "计划"))
                        .child(div().text_color(t.c("text-secondary")).child(plan.count())),
                );
            }
            Detail::Plan(plan) => {
                let msg_ix = plan.progress.msg_ix;
                let i = item - 1;
                if let Some(step) = plan.progress.steps.get(i) {
                    let (glyph, tone, status) = match step.state {
                        PlanStepState::Completed => {
                            ("Tick02Icon", "thread-trail", t.tr("Completed", "已完成"))
                        }
                        PlanStepState::InProgress => {
                            ("Clock01Icon", "thread-trail", t.tr("In progress", "进行中"))
                        }
                        PlanStepState::Pending => {
                            ("CircleIcon", "shell-faint", t.tr("Pending", "未开始"))
                        }
                    };
                    body = body.child(
                        line("plan-line", i, format!("{status} · {}", step.text))
                            .items_start()
                            .child(div().pt(px(2.)).child(icon(glyph, 14. * scale, t.c(tone))))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .line_height(px(19. * scale))
                                    .when(step.state != PlanStepState::InProgress, |d| {
                                        d.text_color(t.c("text-secondary"))
                                    })
                                    .child(step.text.clone()),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_header_popup(cx);
                                this.focus_split(index, window, cx);
                                if let Some(ix) = msg_ix {
                                    this.sessions[index].reveal(ix);
                                }
                                cx.notify();
                            })),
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
