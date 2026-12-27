use super::{Chip, Detail, Size, Workbench, ui};
use crate::{
    Session, Theme,
    composer::{format_live_tokens, usage::cost_text},
    host::live::Status,
    session::UsageCost,
    sidebar::{agent_mark_color, render_turn_dots},
    ui::{col, icon, row},
};
use gpui::{Context, Div, Hsla, Role, Window, div, prelude::*, px};
use gpui_component::tooltip::Tooltip;
use std::rc::Rc;

#[derive(Clone)]
pub(super) struct Family {
    pub(super) members: Rc<[(usize, usize)]>,
    pub(super) dot: Option<Hsla>,
}

fn status(s: &Session, t: Theme) -> (&'static str, Hsla) {
    let muted = t.c("text-tertiary");
    if s.waiting || s.host_info.status == Some(Status::AwaitingPermission) {
        (t.tr("Waiting", "待处理"), t.c("warning"))
    } else if s.subagent_failed() {
        (t.tr("Failed", "失败"), t.c("danger"))
    } else if s.host_info.status == Some(Status::Starting) {
        (t.tr("Starting", "启动中"), muted)
    } else if s.running || s.host_info.status == Some(Status::Running) {
        (t.tr("Running", "运行中"), muted)
    } else if s.live.digest.cancelled {
        (t.tr("Cancelled", "已取消"), muted)
    } else if s.live.is_summary_busy() {
        (t.tr("In background", "后台运行中"), muted)
    } else if s.live.source.origin.as_deref() == Some("subagent") {
        (t.tr("Done", "已完成"), muted)
    } else {
        (t.tr("Idle", "空闲"), muted)
    }
}

impl Workbench {
    pub(super) fn family_chip(&self, index: usize) -> Option<Chip> {
        let session = &self.sessions[index];
        if !self.workspace_includes_local() || !session.session_available() {
            return None;
        }
        let key = session.live.session_key()?;
        if session.live.parent_key().is_none()
            && !self
                .sessions
                .iter()
                .any(|s| s.live.parent_key() == Some(key) && s.session_available())
        {
            return None;
        }
        let members = self.session_family(index);
        if members.len() < 2 {
            return None;
        }
        let mut waiting = 0;
        let mut running = 0;
        let mut failed = 0;
        let mut background = 0;
        for &(id, _) in &members[1..] {
            let s = &self.sessions[id];
            if s.waiting || s.host_info.status == Some(Status::AwaitingPermission) {
                waiting += 1;
            } else if s.subagent_failed() {
                failed += 1;
            } else if s.subagent_running() {
                running += 1;
            } else if s.live.is_summary_busy() {
                background += 1;
            }
        }
        let t = self.theme;
        let (count, label, dot, priority) = if waiting > 0 {
            (
                waiting,
                t.tr("waiting", "个待处理"),
                Some(t.c("warning")),
                10,
            )
        } else if running > 0 {
            (
                running,
                t.tr(
                    if running == 1 {
                        "subagent running"
                    } else {
                        "subagents running"
                    },
                    "个子智能体运行中",
                ),
                Some(t.c("shell-accent")),
                20,
            )
        } else if background > 0 {
            (
                background,
                t.tr("in background", "个在后台运行"),
                Some(t.c("shell-accent")),
                20,
            )
        } else if failed > 0 {
            (failed, t.tr("failed", "个失败"), Some(t.c("danger")), 30)
        } else {
            (
                members.len() - 1,
                t.tr(
                    if members.len() == 2 {
                        "child session"
                    } else {
                        "child sessions"
                    },
                    "个子会话",
                ),
                None,
                40,
            )
        };
        Some(Chip {
            id: "header-family",
            glyph: "CellsIcon",
            label: format!("{count} {label}"),
            count: count.to_string(),
            color: t.c("shell-muted"),
            size: Size {
                priority,
                widths: [58., 58., 52., 36.],
            },
            detail: Detail::Family(Family {
                members: members.into(),
                dot,
            }),
        })
    }

    pub(in crate::shell) fn family_crumb(
        &self,
        index: usize,
        parent: usize,
        room: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let s = &self.sessions[parent];
        let title = s.title.clone();
        let label = format!("{} · {title}", t.tr("Session family", "同组会话"));
        let key = (index, "header-family");
        let targeted = self.header_popup.target == Some(key);
        if targeted {
            self.header_popup.rendered.set(true);
        }
        let open = targeted && self.header_popup.open && self.overlay.is_none();
        let wide = room > 480. * scale;
        let trigger = ui::test_target(row(), "header-parent")
            .id(("header-parent", index))
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .gap(px(6. * scale))
            .px(px(5. * scale))
            .min_w_0()
            .max_w(px(204. * scale))
            .h(px(26. * scale))
            .rounded(px(7.))
            .when(open, |s| s.bg(t.c("bg-selected")))
            .hover(|s| s.bg(t.c("bg-hover")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .text_size(px(t.ui))
            .text_color(t.c("text-secondary"))
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            .when(wide, |d| {
                d.child(icon(s.agent, 14. * scale, agent_mark_color(s.agent, t)))
                    .child(div().min_w_0().truncate().child(title))
                    .child(icon("ArrowDown01Icon", 12. * scale, t.c("shell-muted")))
            })
            .when(!wide, |d| {
                d.child(icon("ArrowLeft01Icon", 14. * scale, t.c("shell-muted")))
            })
            .on_hover(cx.listener(move |this, &over, _, cx| {
                this.hover_header(index, key.1, over, cx);
                if this.header_popup.target == Some(key) {
                    this.header_popup.over_trigger = over;
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if this.parent_session(index) == Some(parent) {
                    this.activate_header_chip(key, None, window, cx);
                }
            }));
        let mut slot = row().relative().min_w_0().child(trigger).child(
            div()
                .mx(px(6. * scale))
                .text_color(t.c("shell-line-strong"))
                .child("/"),
        );
        if open && let Some(chip) = self.family_chip(index) {
            slot = slot.child(self.header_panel(index, &chip, &[&chip], true, window, cx));
        }
        slot
    }

    pub(super) fn family_summary(
        &self,
        index: usize,
        chip: &Chip,
        family: &Family,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let scale = t.ui_scale();
        let muted = t.c("text-tertiary");
        let usage = self.thread_insights.row(index).map(|r| &r.usages);
        let loading = usage.is_some_and(|u| u.loading);
        let failed = usage.is_some_and(|u| u.error.is_some());
        let rollup = usage
            .filter(|u| {
                !failed
                    && !loading
                    && family.members.len() == u.items.len()
                    && family.members.iter().zip(&u.items).all(|(&(id, _), item)| {
                        self.sessions[id].live.live_handle() == Some(item.handle.as_str())
                    })
            })
            .and_then(|u| u.rollup.as_ref());
        let unavailable = if loading {
            t.tr("Loading…", "加载中…")
        } else {
            t.tr("No data", "无数据")
        };
        let tokens = rollup
            .and_then(|r| r.total_tokens)
            .map(|n| format_live_tokens(n, t.zh, self.settings.usage_token_unit));
        let costs = rollup
            .map(|r| {
                r.costs
                    .iter()
                    .map(|c| {
                        cost_text(
                            &UsageCost {
                                amount: c.amount,
                                currency: c.currency.clone(),
                                estimated: c.estimated,
                                partial: r.cost_partial,
                            },
                            t,
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" + ")
            })
            .filter(|s| !s.is_empty());
        let note = if failed {
            Some(t.tr("Couldn't load usage. Retry", "用量加载失败，点击重试"))
        } else if loading {
            None
        } else if tokens.is_none() && costs.is_none() {
            Some(t.tr(
                "No usage has been reported for these sessions.",
                "同组会话暂无已上报的用量数据。",
            ))
        } else if rollup.is_some_and(|r| r.tokens_missing > 0 || r.cost_missing > 0) {
            Some(t.tr(
                "Some sessions haven't reported all usage.",
                "部分会话尚未上报完整用量。",
            ))
        } else {
            None
        };
        let metric = |label: &'static str, value: Option<String>| {
            col()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(t.ui - 2.))
                        .text_color(muted)
                        .child(label),
                )
                .child(
                    div()
                        .truncate()
                        .when(value.is_none(), |d| d.text_color(muted))
                        .child(value.unwrap_or_else(|| unavailable.into())),
                )
        };
        ui::test_target(col(), "family-summary")
            .min_w_0()
            .gap(px(8. * scale))
            .px(px(5. * scale))
            .pt(px(4. * scale))
            .pb(px(10. * scale))
            .mb(px(5. * scale))
            .border_b_1()
            .border_color(t.c("border-subtle"))
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        div()
                            .font_weight(ui::ui_medium(t))
                            .child(t.tr("Session family", "同组会话")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_right()
                            .truncate()
                            .text_color(muted)
                            .text_size(px(t.ui - 2.))
                            .child(chip.label.clone()),
                    ),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(metric(t.tr("Family tokens", "同组 Token"), tokens))
                    .child(metric(t.tr("Family cost", "同组费用"), costs)),
            )
            .when_some(note, |d, text| {
                d.child(
                    row()
                        .id("family-note")
                        .gap(px(6.))
                        .min_w_0()
                        .text_color(if failed { t.c("danger") } else { muted })
                        .text_size(px(t.ui - 2.))
                        .when(failed, |d| {
                            d.cursor_pointer()
                                .focusable()
                                .tab_stop(true)
                                .role(Role::Button)
                                .aria_label(text)
                                .hover(|s| s.underline())
                                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.load_family_usages(index, cx);
                                }))
                        })
                        .child(icon("InformationCircleIcon", 14. * scale, muted))
                        .child(div().min_w_0().truncate().child(text)),
                )
            })
    }

    pub(super) fn family_member(
        &self,
        index: usize,
        id: usize,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let s = &self.sessions[id];
        let t = self.theme;
        let muted = t.c("text-tertiary");
        let scale = t.ui_scale();
        let (state, color) = status(s, t);
        let title = s.title.clone();
        let agent = if s.live.source.origin.as_deref() == Some("subagent") {
            t.tr("Subagent", "子智能体").to_owned()
        } else {
            self.session_agent_model(id).1
        };
        let usage = self.thread_insights.row(index).map(|r| &r.usages);
        let stats = usage
            .filter(|u| !u.loading && u.error.is_none())
            .and_then(|u| {
                u.items
                    .iter()
                    .find(|item| Some(item.handle.as_str()) == s.live.live_handle())
            })
            .and_then(|item| item.usage.as_ref());
        let count = |n| format_live_tokens(n, t.zh, self.settings.usage_token_unit);
        let mut primary = stats
            .and_then(|u| u.tokens.as_ref())
            .map(|tok| count(tok.total));
        let mut secondary = stats.and_then(|u| u.cost.as_ref()).map(|c| {
            cost_text(
                &UsageCost {
                    amount: c.amount,
                    currency: c.currency.clone(),
                    estimated: c.source == "estimated",
                    partial: c.partial,
                },
                t,
            )
        });
        if primary.is_none()
            && secondary.is_none()
            && let Some(ctx) = stats.filter(|u| u.used > 0 && u.size > 0)
        {
            primary = Some(count(ctx.used));
            secondary = Some(format!(
                "{} {:.0}%",
                t.tr("Context", "上下文"),
                100. * ctx.used as f64 / ctx.size as f64
            ));
        }
        let badge = |label: &'static str, ink| {
            div()
                .flex_none()
                .text_size(px(t.ui - 2.))
                .text_color(ink)
                .child(label)
        };
        let line = row();
        #[cfg(feature = "visual-tests")]
        let line = ui::test_target(line, &format!("child-session-{id}"));
        let button = line
            .id(("child-session", id))
            .role(Role::Button)
            .aria_label(format!("{title} · {agent} · {state}"))
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .w_full()
            .min_w_0()
            .gap(px(9. * scale))
            .h(px(48. * scale))
            .pl(px((8. + 14. * depth.min(3) as f32) * scale))
            .pr(px(8. * scale))
            .rounded(px(7.))
            .hover(|s| s.bg(t.c("bg-hover")))
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .child(icon(s.agent, 14. * scale, agent_mark_color(s.agent, t)))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(5. * scale))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(ui::text_medium(&title))
                                    .child(title),
                            )
                            .when(depth == 0, |d| {
                                d.child(badge(t.tr("Parent", "父会话"), muted))
                            })
                            .when(id == index, |d| {
                                d.child(badge(t.tr("Current", "当前"), t.c("shell-accent")))
                            }),
                    )
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(4.))
                            .text_size(px(t.ui - 2.))
                            .text_color(muted)
                            .child(div().min_w_0().truncate().child(agent))
                            .child("·")
                            .child(badge(state, color)),
                    ),
            )
            .when(primary.is_some() || secondary.is_some(), |d| {
                d.child(
                    col()
                        .items_end()
                        .max_w(px(104. * scale))
                        .when_some(primary, |d, n| {
                            d.child(div().truncate().font_weight(ui::ui_medium(t)).child(n))
                        })
                        .when_some(secondary, |d, n| {
                            d.child(
                                div()
                                    .truncate()
                                    .text_size(px(t.ui - 2.))
                                    .text_color(muted)
                                    .child(n),
                            )
                        }),
                )
            })
            .when(s.subagent_running(), |d| {
                d.child(render_turn_dots(("family-dots", id), t))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.close_header_popup(cx);
                if this
                    .session_family(index)
                    .iter()
                    .any(|&(member, _)| member == id)
                {
                    this.focus_split(index, window, cx);
                    if id != index {
                        this.open_session(id, window, cx);
                    }
                }
            }));
        div().child(button)
    }

    pub(in crate::shell) fn subagent_bar(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let s = &self.sessions[index];
        let parent = self.parent_session(index);
        let name = parent.map_or(t.tr("Parent session", "父会话"), |id| {
            self.sessions[id].title.as_str()
        });
        let (_, agent, _) = self.session_agent_model(index);
        let label = if t.zh {
            format!("{agent} · 来自 {name}")
        } else {
            format!("{agent} · Working for {name}")
        };
        let action = |id: &'static str, text: &'static str, glyph, color| {
            ui::test_target(row(), id)
                .id(id)
                .role(Role::Button)
                .aria_label(text)
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .flex_none()
                .gap(px(4.))
                .px(px(8.))
                .h(px(27. * t.ui_scale()))
                .rounded(px(7.))
                .text_color(color)
                .hover(|s| s.bg(t.c("bg-hover")))
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .child(icon(glyph, 14., color))
                .child(text)
        };
        ui::test_target(row(), "subagent-bar")
            .w_full()
            .mb(px(15.))
            .p(px(10.))
            .gap(px(8.))
            .bg(t.c("bg-surface"))
            .rounded(px(12.))
            .border_1()
            .border_color(t.c("border-subtle"))
            .text_size(px(t.ui))
            .text_color(t.c("text-secondary"))
            .child(icon(s.agent, 17., agent_mark_color(s.agent, t)))
            .child(div().min_w_0().flex_1().truncate().child(label))
            .when(
                (s.running || s.waiting) && s.host_info.subagent_can_cancel && s.live.current(),
                |d| {
                    d.child(
                        action(
                            "subagent-stop",
                            t.tr("Stop", "停止"),
                            "StopIcon",
                            t.c("danger"),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if this.sessions[index].host_info.subagent_can_cancel {
                                    this.stop_session(index, window, cx);
                                }
                            },
                        )),
                    )
                },
            )
            .when_some(parent, |d, parent| {
                d.child(
                    action(
                        "subagent-back",
                        t.tr("Back", "返回"),
                        "ArrowLeft02Icon",
                        t.c("text-primary"),
                    )
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.parent_session(index) == Some(parent) {
                            this.focus_split(index, window, cx);
                            this.open_session(parent, window, cx);
                        }
                    })),
                )
            })
    }
}
