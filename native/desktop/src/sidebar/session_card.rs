//! Metadata for the hovered row is read from the session already in memory.
use super::{
    HOST_MARK, Metrics, RowSignal, SidebarCacheState, agent_mark_color, cache_ring_label,
    children::DescendantStats, plan_ring, popover_shadows, project_display_name,
    sidebar_cache_state, tasks,
};
use crate::{
    Workbench,
    ui::{
        col, icon,
        motion::{self, HoverPair, HoverPart},
        row, test_target,
    },
};
use gpui::{
    Anchor, AnyElement, Context, Div, FontWeight, MouseButton, Pixels, Point, Stateful, Window,
    anchored, deferred, div, point, prelude::*, px,
};
use std::{cell::Cell, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Row {
    pub index: usize,
    pub scope: &'static str,
    pub subagents: bool,
}

#[derive(Default)]
pub(super) struct State {
    row: Option<Row>,
    live_key: Option<String>,
    hover: HoverPair,
    open: bool,
    pub(super) rendered: Cell<bool>,
    position: Point<Pixels>,
    width: Pixels,
    above: bool,
    pub(super) available_height: Pixels,
    scroll: Pixels,
}

impl State {
    pub(super) fn visible(&self, row: Row) -> bool {
        self.open && self.row == Some(row)
    }

    pub(super) fn dismiss(&mut self) -> bool {
        std::mem::take(self).open
    }
}

impl Workbench {
    pub(super) fn hover_session_card(
        &mut self,
        id: Row,
        over: bool,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if over {
            let Some(anchor) = anchor else { return };
            if self.overlay.is_some() || self.sidebar.has_popup() || cx.has_active_drag() {
                return;
            }
            let viewport = window.viewport_size();
            let scale = self.theme.ui_scale();
            let (position, width, above) = if id.subagents {
                let width = (viewport.width - px(16.)).min(px(360. * scale));
                let above = anchor.y > viewport.height / 2.;
                let offset = px(9. * scale + 6.);
                (
                    point(
                        anchor.x - width / 2.,
                        anchor.y + if above { -offset } else { offset },
                    ),
                    width,
                    above,
                )
            } else {
                let x = self.sidebar.scroll_handle.bounds().right().max(anchor.x) + px(10.);
                let width = (viewport.width - x - px(8.)).min(px(340. * scale));
                (point(x, anchor.y - px(4. + 5. * scale)), width, false)
            };
            if width < px(160.) {
                return;
            }
            let Some(session) = self.sessions.get(id.index) else {
                return;
            };
            if self.sidebar.session_card.row != Some(id)
                || self.sidebar.session_card.live_key.as_deref() != session.live.session_key()
            {
                if self.sidebar.session_card.open {
                    cx.notify();
                }
                self.sidebar.session_card = State {
                    row: Some(id),
                    live_key: session.live.session_key().map(str::to_owned),
                    ..Default::default()
                };
            }
            let card = &mut self.sidebar.session_card;
            card.position = position;
            card.width = width;
            card.above = above;
            card.available_height = if above {
                position.y
            } else {
                viewport.height - position.y
            };
            card.scroll = self.sidebar.scroll_handle.offset().y;
        }
        self.update_session_card(id, HoverPart::Trigger, over, cx);
    }

    pub(super) fn open_subagent_badge(
        &mut self,
        id: Row,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.hover_session_card(id, true, anchor, window, cx);
        if self.sidebar.session_card.row == Some(id) && self.session_card_allowed(id, cx) {
            let card = &mut self.sidebar.session_card;
            card.hover.timer = None;
            card.open = true;
            cx.notify();
        }
    }

    fn update_session_card(
        &mut self,
        id: Row,
        part: HoverPart,
        over: bool,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.sidebar.session_card;
        if state.row != Some(id) {
            return;
        }
        let show = state.hover.update(part, over);
        if show == state.open {
            return;
        }
        let delay = Duration::from_millis(match (id.subagents, show) {
            (true, true) => 300,
            (true, false) => 200,
            (false, true) => 600,
            (false, false) => 150,
        });
        state.hover.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                if this.sidebar.session_card.row != Some(id) {
                    return;
                }
                if show && this.session_card_allowed(id, cx) {
                    this.sidebar.session_card.open = true;
                } else {
                    this.sidebar.session_card = Default::default();
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn session_card_allowed(&self, id: Row, cx: &Context<Self>) -> bool {
        let state = &self.sidebar.session_card;
        self.overlay.is_none()
            && !self.sidebar.has_popup()
            && (!id.subagents || self.sidebar.subagents.borrow().contains_key(&id.index))
            && !cx.has_active_drag()
            && !self.sidebar.plan_ring_hovered
            && self.sidebar.scroll_handle.offset().y == state.scroll
            && self.sessions.get(id.index).is_some_and(|s| {
                s.session_available() && s.live.session_key() == state.live_key.as_deref()
            })
    }

    pub(super) fn render_session_card(
        &self,
        id: Row,
        rolled: DescendantStats,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let session = &self.sessions[id.index];
        let host_name = self.current_computer_label();
        let platform = if self.is_remote_workspace() {
            "ComputerIcon"
        } else {
            HOST_MARK
        };
        let title = if session.title.trim().is_empty() {
            t.tr("Untitled session", "未命名会话").to_owned()
        } else {
            session.title.clone()
        };
        let project = self
            .live
            .as_ref()
            .and_then(|live| live.project(&session.project))
            .map_or_else(
                || project_display_name(&session.project, t),
                |project| project.name.as_str(),
            );
        let branch = tasks::session_worktree_badge(session)
            .map(|badge| badge.branch)
            .filter(|name| !name.is_empty());
        let (mark, agent, model) = self.session_agent_model(id.index);
        let model = if model.is_empty() || model == agent {
            agent
        } else {
            format!("{agent} · {model}")
        };
        let now = plan_ring::now_ms();
        let cache = match sidebar_cache_state(session, now) {
            SidebarCacheState::Ending {
                expires_at,
                estimate,
            }
            | SidebarCacheState::Warm {
                expires_at,
                estimate,
                ..
            } => Some(cache_ring_label(expires_at, estimate, now, t)),
            other => other.gone_label(t).map(str::to_owned),
        };
        let signal = RowSignal::for_session(session, rolled, None);
        let status = signal
            .and_then(|s| s.label(t))
            .unwrap_or_else(|| t.tr("Completed", "已完成"));
        let (glyph, tone) = match signal {
            Some(RowSignal::Waiting | RowSignal::Unread) => ("AlertCircleIcon", "attention-dot"),
            Some(RowSignal::Failed) => ("AlertCircleIcon", "danger"),
            Some(RowSignal::Interrupted) => ("AlertCircleIcon", "warning"),
            Some(RowSignal::Running | RowSignal::Starting) => ("Clock01Icon", "control-on"),
            _ => ("CheckmarkCircle02Icon", "success"),
        };
        let body = self
            .session_card_body(id, m, cx)
            .child(
                col()
                    .w_full()
                    .px(px(14.))
                    .py(px(12.))
                    .gap(px(4.))
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.))
                            .child(icon(
                                platform,
                                if platform == "WindowsMark" { 9.5 } else { 11. },
                                t.c("text-tertiary").opacity(0.78),
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(crate::ui::text_medium(&host_name))
                                    .text_color(t.c("text-secondary"))
                                    .child(host_name),
                            )
                            .when(!project.is_empty(), |r| {
                                r.child("·")
                                    .when(!session.project.is_empty(), |r| {
                                        r.child(
                                            self.render_live_custom_project_icon(
                                                &session.project,
                                                12.,
                                                t.c("text-tertiary"),
                                            )
                                            .unwrap_or_else(|| {
                                                icon("Folder01Icon", 12., t.c("text-tertiary"))
                                                    .into_any_element()
                                            }),
                                        )
                                    })
                                    .child(div().min_w_0().truncate().child(project.to_owned()))
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(m.text(13.))
                            .line_height(m.line_h)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .whitespace_normal()
                            .line_clamp(6)
                            .child(title),
                    )
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(6.))
                            .child(icon(mark, 14., agent_mark_color(mark, t)))
                            .child(div().min_w_0().truncate().child(model))
                            .when_some(branch, |r, name| {
                                r.child(icon("GitBranchIcon", 12., t.c("text-tertiary")))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(self.settings.code_family())
                                            .child(name),
                                    )
                            }),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .px(px(14.))
                    .py(px(8.))
                    .gap(px(6.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(icon(glyph, 13., t.c(tone)))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(crate::ui::ui_medium(t))
                            .text_color(t.c("text-secondary"))
                            .child(status),
                    )
                    .when_some(cache, |r, label| {
                        r.child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_right()
                                .truncate()
                                .child(label),
                        )
                    }),
            );
        self.place_session_card(body)
    }

    pub(super) fn session_card_body(
        &self,
        id: Row,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let state = &self.sidebar.session_card;
        state.rendered.set(true);
        let name = if id.subagents {
            "sidebar-subagents-popup"
        } else {
            "sidebar-session-card"
        };
        test_target(col(), name)
            .id(name)
            .relative()
            .occlude()
            .w(state.width)
            .rounded(px(12.))
            .bg(t.c("popover"))
            .border_1()
            .border_color(t.c("border-subtle"))
            .shadow(popover_shadows(t))
            .text_size(m.text(11.5))
            .line_height(m.text(16.))
            .text_color(t.c("text-tertiary"))
            .on_hover(cx.listener(move |this, &over: &bool, _, cx| {
                this.update_session_card(id, HoverPart::Popup, over, cx)
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    pub(super) fn place_session_card(&self, body: Stateful<Div>) -> AnyElement {
        let state = &self.sidebar.session_card;
        deferred(
            anchored()
                .position(state.position)
                .anchor(if state.above {
                    Anchor::BottomLeft
                } else {
                    Anchor::TopLeft
                })
                .snap_to_window_with_margin(px(8.))
                .child(motion::enter(
                    body,
                    "sidebar-session-enter",
                    (-4., 0.),
                    150,
                    self.theme,
                )),
        )
        .with_priority(29)
        .into_any_element()
    }
}
