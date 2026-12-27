//! Native subagents are hidden from the ordinary, expandable session tree.
use super::{Metrics, agent_mark_color, session_card::Row};
use crate::{
    Session, Workbench,
    ui::{Theme, col, icon, row, test_target},
};
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, FontWeight, MouseButton, Role, SharedString,
    Stateful, Transformation, div, percentage, prelude::*, px, uniform_list,
};
use std::{cell::Cell, cmp::Reverse, collections::HashMap, ops::Range, rc::Rc, time::Duration};

#[derive(Default)]
pub(super) struct Group {
    rows: Vec<usize>,
    running: usize,
}

// Walk only consecutive subagent edges. A regular child session owns its own badge.
pub(super) fn groups(
    sessions: &[Session],
    visible: &[usize],
    show_finished: bool,
) -> HashMap<usize, Group> {
    let mut children: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, session) in sessions.iter().enumerate() {
        if session.live.source.origin.as_deref() == Some("subagent")
            && session.session_available()
            && session.live.session_key().is_some()
            && let Some(parent) = session.live.parent_key()
        {
            children.entry(parent).or_default().push(index);
        }
    }
    let mut result = HashMap::new();
    for &index in visible {
        if children.is_empty() {
            break;
        }
        let root = &sessions[index];
        let Some(mut pending) = root.live.session_key().and_then(|key| children.remove(key)) else {
            continue;
        };
        let mut group = Group::default();
        while let Some(id) = pending.pop() {
            let child = &sessions[id];
            if child.project != root.project || child.live.is_scratch() != root.live.is_scratch() {
                continue;
            }
            if let Some(nested) = child
                .live
                .session_key()
                .and_then(|key| children.remove(key))
            {
                pending.extend(nested);
            }
            let running = child.subagent_running();
            group.running += usize::from(running);
            if running || show_finished {
                group.rows.push(id);
            }
        }
        if !group.rows.is_empty() {
            result.insert(index, group);
        }
    }
    result
}

fn listed(group: &Group, sessions: &[Session]) -> Vec<usize> {
    let mut rows = group.rows.clone();
    rows.sort_unstable_by_key(|&id| {
        let child = &sessions[id];
        let running = child.subagent_running();
        let recent = if running {
            child
                .started_at
                .map(|time| time.unix_timestamp_nanos() / 1_000_000)
        } else {
            child.host_info.updated_at.map(i128::from)
        };
        (!running, !child.waiting, Reverse(recent), id)
    });
    rows
}

fn spinner(id: Row, t: Theme) -> AnyElement {
    let ring = icon("Loading03Icon", 9., t.c("text-secondary"));
    if t.reduce_motion {
        return ring.into_any_element();
    }
    ring.with_animation(
        SharedString::from(format!("subagent-spin:{}:{}", id.scope, id.index)),
        Animation::new(Duration::from_millis(900))
            .repeat_synced()
            .with_steps(24),
        |svg, phase| svg.with_transformation(Transformation::rotate(percentage(phase))),
    )
    .into_any_element()
}

impl Workbench {
    pub(super) fn render_subagent_badge(
        &self,
        id: Row,
        group: &Group,
        open: bool,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = self.theme;
        let running = group.running;
        let count = if running > 0 {
            running
        } else {
            group.rows.len()
        };
        let label = if t.zh {
            format!(
                "{count} 个子智能体{}",
                if running > 0 { "运行中" } else { "" }
            )
        } else {
            format!(
                "{count} subagent{}{}",
                if count == 1 { "" } else { "s" },
                if running > 0 { " running" } else { "" }
            )
        };
        let anchor = Rc::new(Cell::new(None));
        let hover = anchor.clone();
        let click = anchor.clone();
        let target = format!("sidebar-subagents-{}", id.index);
        test_target(row(), &target)
            .id(SharedString::from(format!("{}:{}", target, id.scope)))
            .role(Role::Button)
            .aria_label(label)
            .aria_expanded(open)
            .ml(m.snap(6.))
            .flex_none()
            .h(m.text(18.))
            .px(m.snap(4.))
            .rounded_full()
            .bg(t.c(if open { "bg-selected" } else { "bg-subtle" }))
            .border_1()
            .border_color(t.c("border-subtle"))
            .text_size(m.text(11.))
            .line_height(m.text(14.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.c("text-secondary"))
            .cursor_pointer()
            .focusable()
            .tab_stop(false)
            .focus_visible(|s| s.border_color(t.c("focus")))
            .hover(|s| s.bg(t.c("bg-selected")))
            .on_hover(cx.listener(move |this, &over: &bool, window, cx| {
                this.hover_session_card(id, over, hover.get(), window, cx);
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_subagent_badge(id, click.get(), window, cx);
            }))
            .child(
                row()
                    .gap(m.snap(4.))
                    .on_children_prepainted(move |bounds, _, _| {
                        anchor.set(bounds.first().map(|rect| rect.center()));
                    })
                    .child(icon("CellsIcon", 11., t.c("text-tertiary")))
                    .when(running > 0, |r| {
                        r.child(running.to_string()).child(spinner(id, t))
                    }),
            )
    }

    pub(super) fn render_subagents_card(
        &self,
        id: Row,
        group: &Group,
        m: Metrics,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let rows = listed(group, &self.sessions);
        let running = group.running;
        let show_finished = self.sidebar.show_finished_subagents;
        let row_h = m.text(42.);
        let list_h = (row_h * rows.len().min(6) as f32)
            .min(self.sidebar.session_card.available_height - m.text(64.) - px(20.))
            .max(row_h);
        let list = uniform_list(
            ("sidebar-subagent-list", id.index),
            rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range.map(|i| this.subagent_item(rows[i], m, cx)).collect()
            }),
        )
        .w_full()
        .h(list_h);
        let finished = t.tr("Show finished subagents", "显示已完成的子智能体");
        let body = self
            .session_card_body(id, m, cx)
            .p(px(5.))
            .child(
                row()
                    .h(m.text(26.))
                    .px(px(8.))
                    .justify_between()
                    .child(t.tr("Subagents", "子智能体"))
                    .when(running > 0, |r| {
                        r.child(if t.zh {
                            format!("{running} 个运行中")
                        } else {
                            format!("{running} running")
                        })
                    }),
            )
            .child(list)
            .child(
                test_target(row(), "sidebar-subagents-finished")
                    .id("sidebar-subagents-finished")
                    .h(m.text(36.))
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .px(px(8.))
                    .cursor_pointer()
                    .text_color(t.c("text-primary"))
                    .text_size(m.text(13.))
                    .hover(|s| s.bg(t.c("bg-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.sidebar.show_finished_subagents = !show_finished;
                        cx.notify();
                    }))
                    .child(div().min_w_0().flex_1().truncate().child(finished))
                    .child(
                        crate::pages::kit::kettu_switch(
                            "sidebar-show-finished",
                            show_finished,
                            m.scale,
                            t,
                        )
                        .aria_label(finished),
                    ),
            );
        self.place_session_card(body)
    }

    fn subagent_item(&self, index: usize, m: Metrics, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let child = &self.sessions[index];
        let (mark, agent, model) = self.session_agent_model(index);
        let (status, stats, clock, marker) = crate::thread::subagent_summary(child, index, t);
        let meta = [
            if model.is_empty() { agent } else { model },
            status.to_owned(),
            stats,
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
        test_target(row(), &format!("sidebar-subagent-{index}"))
            .id(("sidebar-subagent", index))
            .role(Role::Button)
            .aria_label(format!("{} · {status}", child.title))
            .w_full()
            .h(m.text(42.))
            .px(px(8.))
            .gap(px(9.))
            .rounded(px(8.))
            .cursor_pointer()
            .focusable()
            .tab_stop(true)
            .focus_visible(|s| s.bg(t.c("control-on-tint")))
            .hover(|s| s.bg(t.c("bg-selected")))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.sidebar.close_popups();
                this.clear_active_plugin_sidebar_page();
                this.show_in_parent(index, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.sidebar.close_popups();
                    this.session_menu(index, window, cx);
                }),
            )
            .child(icon(mark, 16., agent_mark_color(mark, t)))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(m.text(13.))
                            .text_color(t.c("text-primary"))
                            .child(child.title.clone()),
                    )
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(4.))
                            .child(div().min_w_0().truncate().child(meta))
                            .when_some(clock, |r, clock| r.child("·").child(clock)),
                    ),
            )
            .child(marker)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::live::Status;
    use crate::session::{FAKE_AGENT, Message};

    fn session(key: &str, parent: Option<&str>, status: Option<Status>) -> Session {
        let mut session = Session::new(
            "/a".into(),
            key,
            FAKE_AGENT,
            vec![Message::User("hi".into())],
        );
        session.live.bind_test_hierarchy(key, parent, false);
        if let Some(status) = status {
            session.live.source.origin = Some("subagent".to_owned());
            session.host_info.status = Some(status);
            session.waiting = status == Status::AwaitingPermission;
            session.running = status == Status::Running;
        }
        session
    }

    #[test]
    fn subagent_badges_follow_only_available_native_children_within_the_parent_scope() {
        use Status::*;
        let mut sessions = vec![
            session("root", None, None),
            session("ordinary", Some("root"), None),
            session("done", Some("root"), Some(Ready)),
            session("nested", Some("done"), Some(Starting)),
            session("separate", Some("ordinary"), Some(Running)),
            session("archived", Some("root"), Some(Running)),
            session("under-archive", Some("archived"), Some(Running)),
            session("other", Some("root"), Some(Running)),
            session("orphan", Some("missing"), Some(Running)),
            session("cycle", Some("cycle"), Some(Running)),
        ];
        sessions[5].archived = true;
        sessions[7].project = "/b".into();
        let (visible, _, _) = super::super::rows::visible_rows(&sessions);
        assert_eq!(visible, [0, 1]);
        let badges = groups(&sessions, &visible, false);
        assert_eq!(badges.len(), 2);
        assert_eq!(badges[&0].rows, [3]);
        assert_eq!(badges[&1].rows, [4]);
        sessions[3].host_info.status = Some(Ready);
        assert!(!groups(&sessions, &visible, false).contains_key(&0));
        let finished = groups(&sessions, &visible, true);
        assert_eq!(finished[&0].running, 0);
        assert_eq!(finished[&0].rows.len(), 2);
    }

    #[test]
    fn subagent_badges_prioritize_requests_then_newest_running_then_finished() {
        use Status::*;
        let mut sessions = vec![
            session("root", None, None),
            session("older", Some("root"), Some(Running)),
            session("done", Some("root"), Some(Ready)),
            session("new", Some("root"), Some(Running)),
            session("waiting", Some("root"), Some(AwaitingPermission)),
            session("failed", Some("root"), Some(Failed)),
        ];
        for (i, s) in sessions.iter_mut().enumerate() {
            s.started_at = time::OffsetDateTime::from_unix_timestamp(i as i64).ok();
            s.host_info.updated_at = Some(i as i64);
        }
        let badges = groups(&sessions, &[0], true);
        assert_eq!(badges[&0].running, 3);
        assert_eq!(listed(&badges[&0], &sessions), [4, 3, 1, 5, 2]);
    }
}
