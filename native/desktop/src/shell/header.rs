//! Session context in the native title bar, measured outside the window drag region.
mod details;
mod family;
mod fit;
mod plan;

use super::{TOOL_GAP, TOOL_SIZE, shortcut_slots};
use crate::{
    Pane, Workbench,
    board::PlanStepState,
    sidebar::{
        paint_ring_arc,
        rows::{pr_badge_color, pr_badge_tooltip, summarize_session_prs},
    },
    ui::{self, Theme, col, icon, motion, row},
};
use fit::{Size, Tier};
use gpui::{
    Anchor, AnyElement, Context, Div, Hsla, MouseButton, Role, Window, anchored, canvas, deferred,
    div, point, prelude::*, px,
};
use gpui_component::tooltip::Tooltip;
use plan::Plan;
use std::{
    cell::Cell,
    f32::consts::{FRAC_PI_2, TAU},
    time::Duration,
};

#[derive(Default)]
pub(crate) struct SessionHeader {
    tier: Cell<Tier>,
}

#[derive(Default)]
pub(crate) struct Popup {
    target: Option<(usize, &'static str)>,
    rendered: Cell<bool>,
    open: bool,
    pinned: bool,
    over_trigger: bool,
    hover: motion::HoverPair,
    rows: std::cell::OnceCell<gpui::ListState>,
    usage_requested: Cell<bool>,
    plan: plan::Expansion,
}

impl Popup {
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn finish_frame(&mut self, blocked: bool) -> bool {
        let visible = self.rendered.replace(false);
        if self.target.is_some() && (blocked || !visible) {
            *self = Self::default();
        }
        self.open
    }
}

#[derive(Clone)]
enum Detail {
    Plan(Plan),
    Family(family::Family),
    PullRequests,
    Pane(Pane),
    More,
}

#[derive(Clone)]
struct Chip {
    id: &'static str,
    glyph: &'static str,
    label: String,
    count: String,
    color: Hsla,
    size: Size,
    detail: Detail,
}

impl Chip {
    fn mark(&self, t: Theme) -> AnyElement {
        let scale = t.ui_scale();
        if let Detail::Plan(plan) = &self.detail {
            let progress = plan.progress.clone();
            let current = plan.current;
            let waiting = plan.waiting;
            return canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    // Above twelve steps the source uses a continuous, gapless ring.
                    let part = TAU / progress.total as f32;
                    let gap = if (2..=12).contains(&progress.total) {
                        0.2
                    } else {
                        0.
                    };
                    let arc = |start: usize, end: usize, state, window: &mut Window| {
                        let color = match state {
                            PlanStepState::Completed => t.c("status-dot-live"),
                            PlanStepState::InProgress if waiting => t.c("attention-dot"),
                            PlanStepState::InProgress if current => t.c("control-on"),
                            PlanStepState::InProgress => t.c("shell-faint"),
                            PlanStepState::Pending => t.c("shell-line-strong"),
                        };
                        paint_ring_arc(
                            window,
                            bounds.center(),
                            5.25 * scale,
                            2.1 * scale,
                            part * start as f32 - FRAC_PI_2 + gap,
                            part * (end - start) as f32 - gap * 2.,
                            color,
                        );
                    };
                    let mut start = 0;
                    for (i, step) in progress.steps.iter().enumerate() {
                        if gap > 0.
                            || progress
                                .steps
                                .get(i + 1)
                                .is_none_or(|s| s.state != step.state)
                        {
                            arc(start, i + 1, step.state, window);
                            start = i + 1;
                        }
                    }
                },
            )
            .size(px(14. * scale))
            .flex_none()
            .into_any_element();
        }
        if let Detail::Family(family) = &self.detail
            && let Some(color) = family.dot
        {
            return div()
                .relative()
                .flex_none()
                .size(px(14. * scale))
                .child(icon(self.glyph, 14. * scale, self.color))
                .child(
                    div()
                        .absolute()
                        .top(px(-3. * scale))
                        .right(px(-3. * scale))
                        .size(px(8. * scale))
                        .rounded_full()
                        .bg(color)
                        .border_1()
                        .border_color(t.c("bg-surface")),
                )
                .into_any_element();
        }
        icon(self.glyph, 14. * scale, self.color).into_any_element()
    }
}

impl Workbench {
    pub(super) fn header_tool_slots(&self, index: usize, room: f32) -> (usize, usize) {
        let session = &self.sessions[index];
        let rail = index != self.active || self.pane.is_none();
        let fixed = usize::from(self.split.is_split()) + usize::from(rail);
        let board = session.live.source.origin.as_deref() != Some("subagent")
            && !self.is_remote_workspace();
        let slots = if session.is_draft() && session.project.is_empty() {
            0
        } else {
            shortcut_slots(room, fixed).min(1 + usize::from(board))
        };
        (slots, fixed + slots)
    }

    fn session_chips(&self, index: usize) -> Vec<Chip> {
        let s = &self.sessions[index];
        let t = self.theme;
        let muted = t.c("shell-muted");
        let mut chips = Vec::new();
        if let Some(swarm) = &s.host_info.swarm
            && (swarm.is_active() || !swarm.members.is_empty())
        {
            let running = swarm.active_count();
            let total = swarm.live_member_count().max(swarm.total_members);
            let label = if running > 0 {
                if t.zh {
                    format!("{running} 运行中")
                } else {
                    format!("{running} running")
                }
            } else {
                format!("{} · {total}", t.tr("Swarm", "协作群"))
            };
            chips.push(Chip {
                id: "header-swarm",
                glyph: "UserMultiple02Icon",
                label,
                count: if running > 0 { running } else { total }.to_string(),
                color: if running > 0 { t.c("success") } else { muted },
                size: Size {
                    priority: if running > 0 { 12 } else { 36 },
                    widths: [104., 72., 72., 72.],
                },
                detail: Detail::Pane(Pane::Swarm),
            });
        }
        if !s.archived
            && !matches!(
                s.live.source.origin.as_deref(),
                Some("subagent" | "bot_work")
            )
            && let Some(plan) = Plan::get(s)
        {
            let step = plan.label();
            let widths = if plan.waiting {
                let compact = if t.zh { 88. } else { 150. };
                [236., 176., compact, 26.]
            } else if step.is_some() {
                [236., 176., 56., 26.]
            } else {
                [56., 56., 56., 26.]
            };
            let count = if plan.waiting {
                t.tr("Needs your answer", "等你回答").to_owned()
            } else {
                plan.count()
            };
            let title = format!("{} · {count}", t.tr("Plan", "任务进度"));
            chips.push(Chip {
                id: "header-plan",
                glyph: "Task01Icon",
                label: step.map_or(title.clone(), |text| format!("{title} · {text}")),
                count,
                color: t.c(if plan.waiting {
                    "warning"
                } else if plan.current {
                    "shell-ink"
                } else {
                    "shell-muted"
                }),
                size: Size {
                    priority: if plan.current { 25 } else { 38 },
                    widths,
                },
                detail: Detail::Plan(plan),
            });
        }
        if self.parent_session(index).is_none()
            && let Some(chip) = self.family_chip(index)
        {
            chips.push(chip);
        }
        let prs = s.live.prs();
        if let Some(summary) = summarize_session_prs(prs) {
            chips.push(Chip {
                id: "header-pr",
                glyph: "GitPullRequestIcon",
                label: pr_badge_tooltip(prs, &summary, t),
                count: if prs.len() == 1 {
                    format!("#{}", prs[0].number)
                } else {
                    prs.len().to_string()
                },
                color: if summary.failing_count > 0 {
                    t.c("danger")
                } else {
                    pr_badge_color(summary.top_state, t)
                },
                size: Size {
                    priority: 35,
                    widths: [64.; 4],
                },
                detail: Detail::PullRequests,
            });
        }
        if let Some(worktree) = &s.worktree {
            chips.push(Chip {
                id: "header-worktree",
                glyph: "GitBranchIcon",
                label: format!("{} · {}", t.tr("Worktree", "工作树"), worktree.branch),
                count: String::new(),
                color: muted,
                size: Size {
                    priority: 30,
                    widths: [26.; 4],
                },
                detail: Detail::Pane(Pane::Git),
            });
        }
        chips
    }

    pub(crate) fn close_header_popup(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.header_popup.open;
        self.header_popup = Popup::default();
        if open {
            cx.notify();
        }
        open
    }

    fn hover_chip(
        &mut self,
        key: (usize, &'static str),
        part: motion::HoverPart,
        over: bool,
        cx: &mut Context<Self>,
    ) {
        let popup = &mut self.header_popup;
        if popup.target != Some(key) {
            if !over || popup.pinned {
                return;
            }
            *popup = Popup {
                target: Some(key),
                ..Default::default()
            };
            cx.notify();
        }
        if matches!(part, motion::HoverPart::Trigger) {
            popup.over_trigger = over;
        }
        let show = popup.hover.update(part, over);
        if popup.pinned || popup.open == show {
            return;
        }
        popup.hover.timer = Some(cx.spawn(async move |weak, cx| {
            let delay = if show && key.1 == "header-plan" {
                100
            } else {
                200
            };
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.header_popup.target == Some(key) {
                    this.header_popup.open = show;
                    if !show {
                        this.header_popup = Popup::default();
                    }
                    cx.notify();
                }
            });
        }));
    }

    fn activate_header_chip(
        &mut self,
        key: (usize, &'static str),
        pane: Option<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_split(key.0, window, cx);
        if let Some(pane) = pane {
            self.close_header_popup(cx);
            self.toggle_tab(pane, window, cx);
        } else if self.header_popup.target == Some(key) && self.header_popup.pinned {
            self.close_header_popup(cx);
        } else {
            self.header_popup = Popup {
                target: Some(key),
                open: true,
                pinned: true,
                over_trigger: self.header_hover == Some(key),
                ..Default::default()
            };
            cx.notify();
        }
    }

    fn header_panel(
        &self,
        index: usize,
        chip: &Chip,
        group: &[&Chip],
        left: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = (index, chip.id);
        let t = self.theme;
        let scale = t.ui_scale();
        if group
            .iter()
            .any(|item| matches!(item.detail, Detail::Family(_)))
            && self.services_ready()
            && !self.header_popup.usage_requested.replace(true)
        {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    if this.header_popup.target == Some(key)
                        && this.header_popup.open
                        && !this
                            .thread_insights
                            .row(index)
                            .is_some_and(|r| r.usages.loading)
                    {
                        this.load_family_usages(index, cx);
                    }
                });
            });
        }
        let window_height = f32::from(window.viewport_size().height);
        let max_height = if matches!(chip.detail, Detail::Plan(_)) {
            (320. * scale).min(0.6 * window_height) + 48. * scale + 16.
        } else {
            440. * scale
        }
        .min(window_height - 86.)
        .max(1.);
        let body = self.header_details(index, group, max_height, cx);
        let panel_width = if matches!(chip.detail, Detail::Plan(_)) {
            320.
        } else {
            380.
        };
        let surface = ui::test_target(col(), "header-popup")
            .id("header-popup")
            .role(Role::Group)
            .aria_label(chip.label.clone())
            .w(px((panel_width * scale)
                .min(f32::from(window.viewport_size().width) - 24.)
                .max(1.)))
            .rounded(px(12.))
            .border_1()
            .border_color(t.c("border-subtle"))
            .bg(t.c("bg-surface"))
            .shadow(ui::dialog_shadow(t))
            .text_color(t.c("text-primary"))
            .text_size(px(t.ui))
            .occlude()
            .on_hover(cx.listener(move |this, &over, _, cx| {
                this.hover_chip(key, motion::HoverPart::Popup, over, cx);
            }))
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                if this.header_popup.target == Some(key) && !this.header_popup.over_trigger {
                    this.close_header_popup(cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(body);
        let panel = motion::enter(surface, ("header-details", index), (0., -4.), 180, t);
        div()
            .absolute()
            .bottom_0()
            .when(left, |d| d.left_0())
            .when(!left, |d| d.right_0())
            .child(
                deferred(
                    anchored()
                        .anchor(if left {
                            Anchor::TopLeft
                        } else {
                            Anchor::TopRight
                        })
                        .offset(point(px(0.), px(8.)))
                        .snap_to_window_with_margin(px(8.))
                        .child(panel),
                )
                .with_priority(90),
            )
    }

    pub(super) fn header_context(
        &self,
        index: usize,
        room: f32,
        crumb: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let t = self.theme;
        let scale = t.ui_scale();
        let s = &self.sessions[index];
        let chips = self.session_chips(index);
        if chips.is_empty() {
            return None;
        }
        let (_, n) = self.header_tool_slots(index, room);
        let tools = n as f32 * (TOOL_SIZE + TOOL_GAP);
        let available = ((room - tools - 48.) / scale).max(0.);
        let sizes = chips.iter().map(|chip| chip.size).collect::<Vec<_>>();
        let fit = fit::fit(available, crumb, s.header.tier.get(), &sizes);
        let tier = fit.tier;
        s.header.tier.set(tier);
        let hidden: Vec<_> = chips
            .iter()
            .zip(&fit.visible)
            .filter_map(|(chip, visible)| (!visible).then_some(chip))
            .collect();
        let fill = motion::GlideFill::default();
        let mut group = row()
            .id(("header-context", index))
            .relative()
            .flex_none()
            .gap(px(if tier == Tier::Wide { 8. } else { 4. } * scale))
            .child(fill.layer(motion::Fill::Title, t));
        let more = (!hidden.is_empty()).then(|| Chip {
            id: "header-more",
            glyph: "MoreHorizontalIcon",
            label: t.tr("More session details", "更多会话信息").into(),
            count: format!("+{}", hidden.len()),
            color: t.c("shell-muted"),
            size: Size {
                priority: 0,
                widths: [36.; 4],
            },
            detail: Detail::More,
        });
        let visible = chips
            .iter()
            .zip(&fit.visible)
            .filter_map(|(chip, visible)| visible.then_some(chip));
        for chip in visible.chain(more.iter()) {
            let id = chip.id;
            let key = (index, id);
            let pane = match chip.detail {
                Detail::Pane(p) => Some(p),
                _ => None,
            };
            let hoverable = match chip.detail {
                Detail::Pane(_) => false,
                Detail::More => hidden
                    .iter()
                    .any(|item| matches!(item.detail, Detail::Plan(_))),
                _ => true,
            };
            let targeted = self.header_popup.target == Some(key);
            if targeted {
                self.header_popup.rendered.set(true);
            }
            let open = targeted && self.header_popup.open && self.overlay.is_none();
            let active = self.header_hover == Some(key);
            let label = chip.label.clone();
            let ink = if active || open {
                t.c("shell-ink")
            } else {
                chip.color
            };
            let icon_only = chip.size.width(tier) <= 26.;
            let mut button = ui::test_target(row(), id)
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .focusable()
                .tab_stop(true)
                .when(pane.is_none(), |b| b.aria_expanded(open))
                .cursor_pointer()
                .relative()
                .flex_none()
                .justify_center()
                .h(px(26. * scale))
                .max_w(px(chip.size.width(tier) * scale))
                .px(px(if icon_only { 6. } else { 7. } * scale))
                .gap(px(5. * scale))
                .rounded(px(7. * scale))
                .text_size(px(12.5 * scale))
                .text_color(ink)
                .when(open, |d| d.bg(t.c("bg-selected")))
                .when(active && !open, |d| d.child(fill.target()))
                .focus_visible(|st| st.bg(t.c("control-on-tint")))
                .when(!hoverable, |d| {
                    d.tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
                })
                .on_hover(cx.listener(move |this, &over, _, cx| {
                    this.hover_header(index, id, over, cx);
                    if hoverable {
                        this.hover_chip(key, motion::HoverPart::Trigger, over, cx);
                    } else if this.header_popup.target == Some(key) {
                        this.header_popup.over_trigger = over;
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.activate_header_chip(key, pane, window, cx);
                }));
            if !matches!(chip.detail, Detail::More) {
                button = button.child(chip.mark(t));
            }
            if !icon_only {
                if let Detail::Plan(plan) = &chip.detail
                    && !tier.compact()
                    && let Some(step) = plan.label()
                {
                    button = button.child(motion::enter(
                        div().min_w_0().truncate().child(step.to_owned()),
                        ("plan-step", plan.progress.step.unwrap_or_default()),
                        (0., 4.),
                        180,
                        t,
                    ));
                }
                let count =
                    if tier == Tier::Wide && matches!(chip.detail, Detail::Pane(Pane::Swarm)) {
                        &chip.label
                    } else {
                        &chip.count
                    };
                button = button.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(matches!(chip.detail, Detail::Plan(_)), |d| {
                            let waiting =
                                matches!(&chip.detail, Detail::Plan(plan) if plan.waiting);
                            d.flex_none().text_color(t.c(if waiting {
                                "warning"
                            } else {
                                "shell-muted"
                            }))
                        })
                        .child(count.clone()),
                );
            }
            let mut slot = div().relative().flex_none().child(button);
            if open {
                let group = if matches!(chip.detail, Detail::More) {
                    hidden.as_slice()
                } else {
                    std::slice::from_ref(&chip)
                };
                slot = slot.child(self.header_panel(index, chip, group, false, window, cx));
            }
            group = group.child(slot);
        }
        let mut container = row().flex_none().child(group);
        if n > 0 {
            container = container.child(
                div()
                    .ml(px(10.))
                    .w(px(1.))
                    .h(px(16. * scale))
                    .bg(t.c("border-subtle")),
            );
        }
        Some(container)
    }
}
