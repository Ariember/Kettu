use super::{CardContext, Theme, Workbench, icon, row, turn_clock};
use crate::{Session, host::live::Status, thread::turn_usage::format_turn_duration, ui};
use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, Div, FontWeight, MouseButton, Role,
    Transformation, div, percentage, prelude::*, px, relative,
};
use gpui_component::tooltip::Tooltip;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Pending,
    Waiting,
    Failed,
    Running,
    Cancelled,
    Done,
}

impl State {
    fn of(child: Option<&Session>) -> Self {
        let Some(child) = child else {
            return Self::Pending;
        };
        if child.waiting || child.host_info.status == Some(Status::AwaitingPermission) {
            Self::Waiting
        } else if child.subagent_failed() {
            Self::Failed
        } else if child.subagent_running() {
            Self::Running
        } else if child.live.digest.cancelled || child.host_info.interruption.is_some() {
            Self::Cancelled
        } else {
            Self::Done
        }
    }

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Pending => t.tr("Session unavailable", "会话暂不可用"),
            Self::Waiting => t.tr("Needs approval", "需要授权"),
            Self::Failed => t.tr("Failed", "失败"),
            Self::Running => t.tr("Running", "运行中"),
            Self::Cancelled => t.tr("Cancelled", "已取消"),
            Self::Done => t.tr("Done", "已完成"),
        }
    }

    fn marker(self, index: usize, t: Theme) -> AnyElement {
        match self {
            Self::Waiting => div()
                .size(px(8.))
                .rounded_full()
                .bg(t.c("status-dot-waiting"))
                .shadow(vec![
                    gpui::BoxShadow::new(px(0.), px(0.), t.c("attention-halo"))
                        .spread_radius(px(3.)),
                ])
                .into_any_element(),
            Self::Failed => icon("AlertCircleIcon", 14., t.c("subagent-failed")).into_any_element(),
            Self::Running => {
                let spin = icon("Loading03Icon", 13., t.c("thread-muted"));
                if t.reduce_motion {
                    return spin.into_any_element();
                }
                spin.with_animation(
                    ("subagent-spinner", index),
                    Animation::new(Duration::from_millis(900))
                        .repeat_synced()
                        .with_steps(24),
                    |svg, phase| svg.with_transformation(Transformation::rotate(percentage(phase))),
                )
                .into_any_element()
            }
            Self::Done => icon("Tick02Icon", 13., t.c("subagent-done")).into_any_element(),
            Self::Cancelled => {
                icon("Cancel01Icon", 12., t.c("subagent-stopped")).into_any_element()
            }
            Self::Pending => div().into_any_element(),
        }
    }
}

fn stats(child: Option<&Session>, state: State, t: Theme) -> (String, Option<i64>) {
    let Some(child) = child.filter(|_| state != State::Waiting) else {
        return (String::new(), None);
    };
    let digest = &child.live.digest;
    let mut parts = Vec::new();
    if digest.failed {
        parts.push(t.tr("Stats unavailable", "统计暂不可用").to_owned());
    } else if let Some(count) = digest.tools {
        parts.push(if t.zh {
            format!("{count} 个工具")
        } else if count == 1 {
            "1 tool".into()
        } else {
            format!("{count} tools")
        });
    }
    let clock = if state == State::Running {
        // Creation only dates the first run. A prior turn end belongs to an earlier run.
        digest
            .started_at
            .or(child.host_info.turn_started_at)
            .or_else(|| {
                if digest.duration_ms.is_some() {
                    return None;
                }
                Some((child.started_at?.unix_timestamp_nanos() / 1_000_000) as i64)
            })
    } else {
        if let Some(duration) = digest
            .duration_ms
            .and_then(|ms| format_turn_duration(ms as f64, t.zh))
        {
            parts.push(duration);
        }
        None
    };
    (parts.join(" · "), clock)
}

pub(crate) fn subagent_summary(
    child: &Session,
    index: usize,
    t: Theme,
) -> (&'static str, String, Option<Div>, AnyElement) {
    let state = State::of(Some(child));
    let (stats, clock) = stats(Some(child), state, t);
    (
        state.label(t),
        stats,
        clock.map(|start| turn_clock(start, t)),
        state.marker(index, t),
    )
}

pub(in crate::thread) fn render_subagent(
    session_id: &str,
    child: Option<&Session>,
    highlighted: bool,
    card: CardContext<'_>,
    cx: &mut Context<Workbench>,
) -> Div {
    let CardContext {
        session_ix,
        msg_ix,
        width,
        focused,
        t,
        ..
    } = card;
    let state = State::of(child);
    let scale = t.ui_scale();
    let name = child.map_or(t.tr("Sub-agent", "子智能体"), |s| s.title.as_str());
    let (mut stats, clock) = stats(child, state, t);
    let mut label = format!("{name} · {}", state.label(t));
    if !stats.is_empty() {
        label.push_str(" · ");
        label.push_str(&stats);
    }
    if matches!(state, State::Pending | State::Waiting | State::Cancelled) {
        if !stats.is_empty() {
            stats.insert_str(0, " · ");
        }
        stats.insert_str(0, state.label(t));
    }
    let edge = if highlighted {
        t.c("focus-ring-color")
    } else if state == State::Waiting {
        t.c("attention-dot")
    } else {
        t.c("subagent-border")
    };
    let mut button = row()
        .id(("thread-subagent", msg_ix))
        .group("subagent-card")
        .w_full()
        .min_w_0()
        .min_h(px(44. * scale))
        .pl(px(14.))
        .pr(px(12.))
        .gap(px(10.))
        .rounded(px(crate::settings::themes::radius("subagent-radius", 10.)))
        .bg(t.c("subagent-bg"))
        .shadow(ui::elevated_card_shadow(t, edge))
        .text_size(px(t.ui))
        .text_color(t.c("thread-ink"))
        .aria_label(label.clone())
        .child(
            div()
                .size(px(16.))
                .flex_none()
                .when_some(child, |d, s| d.child(icon(s.agent, 16., t.c("thread-ink")))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(name.to_owned()),
        );
    if width >= 290. * scale && (!stats.is_empty() || clock.is_some()) {
        let mut meta = row()
            .min_w_0()
            .max_w(relative(0.55))
            .overflow_hidden()
            .text_size(px(12. * scale))
            .text_color(if state == State::Waiting {
                t.c("attention")
            } else {
                t.c("thread-muted")
            });
        if !stats.is_empty() {
            meta = meta.child(div().min_w_0().truncate().child(stats));
            if clock.is_some() {
                meta = meta.child(div().flex_none().mx(px(4.)).child("·"));
            }
        }
        button = button.child(meta.when_some(clock, |d, start| d.child(turn_clock(start, t))));
    }
    button = button
        .child(
            row()
                .flex_none()
                .w(px(16.))
                .justify_center()
                .child(state.marker(msg_ix, t)),
        )
        .child(
            icon("ArrowRight01Icon", 16., t.c("thread-faint"))
                .group_hover("subagent-card", |s| s.text_color(t.c("thread-ink"))),
        );
    let mut wrap = div().min_w_0().w_full();
    if child.is_some() {
        let id = session_id.to_owned();
        let menu_id = id.clone();
        if focused {
            wrap = ui::test_target(wrap, &format!("thread-subagent-{msg_ix}"));
        }
        button = button
            .role(Role::Button)
            .when(focused, |d| d.focusable().tab_stop(true))
            .focus_visible(|s| s.shadow(ui::elevated_card_shadow(t, t.c("focus-ring-color"))))
            .cursor_pointer()
            .hover(|s| s.bg(t.c("thread-hover")))
            .active(|s| s.bg(t.c("pressed")))
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if let Some(index) = this.subagent_index(session_ix, &menu_id) {
                        this.session_menu(index, window, cx);
                    }
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                if let Some(index) = this.subagent_index(session_ix, &id) {
                    this.focus_split(session_ix, window, cx);
                    this.open_session(index, window, cx);
                }
            }));
    }
    wrap.child(button)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subagent_progress_keeps_finished_time_out_of_subsequent_runs() {
        let t = Theme {
            dark: false,
            zh: true,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        };
        let mut child = Session::new("/a".into(), "reference", "CodexMark", vec![]);
        child.started_at = time::OffsetDateTime::from_unix_timestamp(12).ok();
        child.live.digest.tools = Some(9);
        child.running = true;
        let progress = |s: &Session| stats(Some(s), State::of(Some(s)), t);
        assert_eq!(progress(&child), ("9 个工具".into(), Some(12_000)));
        child.running = false;
        child.live.digest.duration_ms = Some(115_000);
        assert_eq!(progress(&child), ("9 个工具 · 1 分 55 秒".into(), None));
        child.running = true;
        assert_eq!(progress(&child), ("9 个工具".into(), None));
        child.live.digest.started_at = Some(145_000);
        assert_eq!(progress(&child), ("9 个工具".into(), Some(145_000)));
        child.waiting = true;
        assert_eq!(progress(&child), (String::new(), None));
        assert_eq!(State::of(Some(&child)), State::Waiting);
    }

    #[test]
    fn subagent_status_distinguishes_unavailable_stats_and_task_failures() {
        let mut child = Session::new("/a".into(), "bridge", "CodexMark", vec![]);
        assert_eq!(State::of(None), State::Pending);
        child.live.digest.failed = true;
        child.host_info.status = Some(Status::Ready);
        assert_eq!(State::of(Some(&child)), State::Done);
        child.live.digest.cancelled = true;
        assert_eq!(State::of(Some(&child)), State::Cancelled);
        child.host_info.status = Some(Status::Starting);
        assert_eq!(State::of(Some(&child)), State::Running);
        child.host_info.status = Some(Status::Failed);
        assert_eq!(State::of(Some(&child)), State::Failed);
        child.host_info.status = Some(Status::Closed);
        child.live.digest.task_failed = true;
        assert_eq!(State::of(Some(&child)), State::Failed);
        child.running = true;
        assert_eq!(State::of(Some(&child)), State::Running);
    }
}
