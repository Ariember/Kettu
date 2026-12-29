use super::{Chip, Detail, Workbench, plan, pr_badge_color, ui};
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
        let plan_rows = chips.iter().find_map(|chip| {
            let Detail::Plan(plan) = &chip.detail else {
                return None;
            };
            Some(plan::Rows::build(self, index, plan, cx))
        });
        // Keep the meter visible while a standalone plan scrolls. The overflow
        // popover has a single scroll container shared by all its sections.
        let fixed_header = if chips.len() == 1
            && let Detail::Plan(plan) = &chips[0].detail
            && let Some(rows) = &plan_rows
        {
            Some(self.render_plan_row(index, plan, rows, 0, cx))
        } else {
            None
        };
        let offset = usize::from(fixed_header.is_some());
        let count = |chip: &Chip| match &chip.detail {
            Detail::Plan(_) => plan_rows.as_ref().map_or(0, |rows| rows.len() - offset),
            Detail::Family(family) => 1 + family.members.len(),
            Detail::PullRequests => self.sessions[index].live.prs().len(),
            Detail::Pane(_) => 1,
            Detail::More => 0,
        };
        let total = chips.iter().map(|chip| count(chip)).sum::<usize>();
        let inner = (height - 16. - offset as f32 * 48. * scale).max(1.);
        let body = col().max_h(px(height)).p(px(8.)).children(fixed_header);
        // Short popovers hug their contents. Once the minimum row heights
        // fill the viewport, use a single list, including the overflow menu.
        if total as f32 * 28. * scale <= inner {
            let mut rows = col().min_w_0();
            for chip in chips {
                for item in 0..count(chip) {
                    rows = rows.child(self.detail_row(
                        index,
                        chip,
                        item + offset,
                        plan_rows.as_ref(),
                        cx,
                    ));
                }
            }
            return body
                .child(
                    div()
                        .id("header-popup-scroll")
                        .max_h(px(inner))
                        .overflow_y_scroll()
                        .child(rows),
                )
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
        if chips.len() == 1
            && let Some(rows) = &plan_rows
            && !self.header_popup.plan.scrolled.replace(true)
            && let Some(first) = rows.first_unfinished
        {
            state.scroll_to_reveal_item(first.saturating_sub(offset));
        }
        let items = list(
            state.clone(),
            cx.processor(move |this, mut item: usize, _, cx| {
                for (chip, len) in &groups {
                    if item < *len {
                        return this
                            .detail_row(index, chip, item + offset, plan_rows.as_ref(), cx)
                            .into_any_element();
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

    fn detail_row(
        &self,
        index: usize,
        chip: &Chip,
        item: usize,
        plan_rows: Option<&plan::Rows>,
        cx: &mut Context<Self>,
    ) -> Div {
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
            Detail::Plan(plan) => {
                if let Some(rows) = plan_rows {
                    return self.render_plan_row(index, plan, rows, item, cx);
                }
            }
            Detail::Family(family) => {
                return if item == 0 {
                    self.family_summary(index, chip, family, cx)
                } else {
                    let (id, depth) = family.members[item - 1];
                    self.family_member(index, id, depth, cx)
                };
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
