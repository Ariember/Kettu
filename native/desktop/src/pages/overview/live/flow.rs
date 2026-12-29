//! Layout in rank/lane coordinates. The detail view transposes the same graph.
use super::model::Key;
use super::*;
use crate::pages::kit::stroke_arc_path;
use crate::tasks_live::{StepMode, StepState, TaskStatus, TaskStepSummary, TaskSummary};
use gpui::{LineCap, PathBuilder, SharedString, point};
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Compact,
    Expanded,
    Vertical,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Wait,
    Error,
    Now,
    Cut,
    Done,
    Todo,
}

fn state(step: &TaskStepSummary, task: &TaskSummary) -> State {
    match step.state {
        StepState::Running | StepState::NeedsYou | StepState::Waiting
            if task.status == TaskStatus::Cancelled =>
        {
            State::Cut
        }
        StepState::Done => State::Done,
        StepState::Running => State::Now,
        StepState::NeedsYou => State::Wait,
        StepState::Error => State::Error,
        StepState::Waiting | StepState::NotReached => State::Todo,
    }
}

impl State {
    fn tone(self, t: Theme) -> Hsla {
        t.c(match self {
            Self::Error => "danger",
            Self::Wait => "warning",
            Self::Now => "info",
            Self::Done => "success",
            Self::Todo | Self::Cut => "text-tertiary",
        })
    }

    fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Error => t.tr("Error", "出错"),
            Self::Wait => t.tr("Needs you", "等你"),
            Self::Now => t.tr("Running", "进行中"),
            Self::Done => t.tr("Done", "已完成"),
            Self::Cut => t.tr("Stopped", "已停止"),
            Self::Todo => t.tr("Upcoming", "未开始"),
        }
    }
}

pub(super) fn default_step(task: &TaskSummary) -> Option<&TaskStepSummary> {
    for want in [State::Wait, State::Error, State::Now, State::Cut] {
        if let Some(step) = task.steps.iter().find(|s| state(s, task) == want) {
            return Some(step);
        }
    }
    task.steps
        .iter()
        .rev()
        .find(|s| state(s, task) == State::Done)
        .or_else(|| task.steps.first())
}

pub(super) fn label(step: &TaskStepSummary) -> &str {
    step.activity
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(&step.name)
}

pub(super) fn description(step: &TaskStepSummary, task: &TaskSummary, t: Theme) -> String {
    let mut parts = vec![
        label(step).to_owned(),
        state(step, task).label(t).to_owned(),
    ];
    if step.rounds > 1 {
        parts.push(if t.zh {
            format!("第 {} 轮", step.rounds)
        } else {
            format!("Round {}", step.rounds)
        });
    }
    if let Some(id) = step
        .activity
        .agent_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        parts.push(id.to_owned());
    }
    parts.join(" · ")
}

pub(super) fn ring(task: &TaskSummary, t: Theme) -> Div {
    let fraction = task.step_done.min(task.step_total) as f32 / task.step_total.max(1) as f32;
    let tone = if task.error {
        State::Error
    } else if task.needs_you {
        State::Wait
    } else if task.status == TaskStatus::Done {
        State::Done
    } else if task.status == TaskStatus::Running {
        State::Now
    } else {
        State::Cut
    };
    div().size(px(18.)).flex_shrink_0().child(
        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let center = point(bounds.origin.x + px(9.), bounds.origin.y + px(9.));
                for (length, color) in [(1., t.c("border-default")), (fraction, tone.tone(t))] {
                    if let Some(path) =
                        stroke_arc_path(center, 7., -FRAC_PI_2, length * TAU, 2., LineCap::Round)
                    {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .size_full(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Node {
    Step(usize),
    End(bool),
}

#[derive(Debug)]
struct Cell {
    node: Node,
    rank: usize,
    start: f32,
    lane: f32,
    length: f32,
    breadth: f32,
}

#[derive(Debug)]
struct Connection {
    from: usize,
    to: usize,
    back: bool,
    taken: bool,
    word: String,
}

#[derive(Debug, Default)]
struct Graph {
    nodes: Vec<Cell>,
    edges: Vec<Connection>,
    length: f32,
    breadth: f32,
}

fn estimated_width(text: &str) -> f32 {
    text.chars()
        .take(32)
        .map(|c| if c.is_ascii() { 6.8 } else { 12.8 })
        .sum()
}

impl Graph {
    fn build(task: &TaskSummary, mode: Mode, room: f32) -> Self {
        let vertical = mode == Mode::Vertical;
        let compact = mode == Mode::Compact;
        let mut g = Graph::default();
        let steps = &task.steps;
        if steps.is_empty() {
            return g;
        }
        let index: HashMap<_, _> = steps
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect();
        let mut entering = vec![Vec::new(); steps.len()];
        let mut departing = vec![Vec::new(); steps.len()];
        for edge in task.edges.iter().flatten() {
            let Some(&from) = index.get(edge.from.as_str()) else {
                continue;
            };
            let targets: Vec<_> = edge
                .to
                .iter()
                .filter_map(|id| index.get(id.as_str()).copied())
                .collect();
            let back = edge
                .back
                .unwrap_or_else(|| targets.iter().any(|&to| to <= from));
            if !back {
                for &to in &targets {
                    if to > from {
                        entering[to].push(from);
                    }
                }
            }
            departing[from].push((edge, targets, back));
        }
        let mut ranks = vec![0; steps.len()];
        for i in 1..steps.len() {
            ranks[i] = entering[i]
                .iter()
                .map(|&j| ranks[j] + 1)
                .max()
                .unwrap_or(ranks[i - 1] + 1);
        }
        for (i, s) in steps.iter().enumerate() {
            let size = if vertical {
                34.
            } else {
                let extra = if s.rounds > 1 { 25. } else { 0. };
                (estimated_width(label(s)) + 34. + extra)
                    .clamp(58., if compact { 146. } else { 192. })
            };
            g.nodes.push(Cell {
                node: Node::Step(i),
                rank: ranks[i],
                start: 0.,
                lane: 0.,
                length: size,
                breadth: if compact { 25. } else { 30. },
            });
        }
        for (from, outgoing) in departing.into_iter().enumerate() {
            let fork = outgoing.iter().filter(|(_, _, back)| !*back).count() > 1;
            for (edge, mut targets, back) in outgoing {
                let traversals = edge.taken.unwrap_or(0);
                if compact && back && traversals == 0 {
                    continue;
                }
                if vertical
                    && edge.to.is_empty()
                    && let Some(end) = edge.end.as_deref()
                {
                    targets.push(g.nodes.len());
                    g.nodes.push(Cell {
                        node: Node::End(end == "done"),
                        rank: ranks[from] + 1,
                        start: 0.,
                        lane: 0.,
                        length: 22.,
                        breadth: 22.,
                    });
                }
                let mut word = String::new();
                if !compact && (back || fork) {
                    word = edge
                        .label
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&edge.outcome)
                        .to_string();
                    if back && traversals > 0 {
                        let limit = edge.limit.or(task.send_back_limit).unwrap_or(3);
                        word.push_str(&format!(" {traversals}/{limit}"));
                    }
                }
                for to in targets {
                    let taken = edge.taken.map(|n| n > 0).unwrap_or_else(|| {
                        !back
                            && state(&steps[from], task) == State::Done
                            && steps.get(to).is_some_and(|s| state(s, task) != State::Todo)
                    });
                    g.edges.push(Connection {
                        from,
                        to,
                        back,
                        taken,
                        word: word.clone(),
                    });
                }
            }
        }

        let mut rows = vec![Vec::new(); g.nodes.iter().map(|n| n.rank).max().unwrap_or(0) + 1];
        for (i, n) in g.nodes.iter().enumerate() {
            rows[n.rank].push(i);
        }
        let parallel = rows.iter().map(Vec::len).max().unwrap_or(1);
        let side = g
            .edges
            .iter()
            .any(|e| e.back || g.nodes[e.from].rank + 1 != g.nodes[e.to].rank);
        let margin = if side {
            if compact { 12. } else { 24. }
        } else {
            2.
        };
        let gap = if task.edges.is_none() {
            8.
        } else if compact {
            19.
        } else if vertical {
            38.
        } else {
            60.
        };
        let mut lengths: Vec<f32> = rows
            .iter()
            .map(|row| row.iter().map(|&i| g.nodes[i].length).fold(0., f32::max))
            .collect();
        let mut total =
            lengths.iter().sum::<f32>() + gap * rows.len().saturating_sub(1) as f32 + margin * 2.;
        if compact && total > room {
            // Collapse completed nodes first, then the most distant future nodes.
            let order = (0..steps.len())
                .filter(|&i| state(&steps[i], task) == State::Done)
                .chain(
                    (0..steps.len())
                        .rev()
                        .filter(|&i| state(&steps[i], task) == State::Todo),
                );
            for i in order {
                if total <= room {
                    break;
                }
                let r = ranks[i];
                g.nodes[i].length = 24.;
                let new = rows[r]
                    .iter()
                    .map(|&i| g.nodes[i].length)
                    .fold(0., f32::max);
                total -= lengths[r] - new;
                lengths[r] = new;
            }
        }
        let spacing = if compact { 6. } else { 10. };
        let cell = if vertical {
            ((room - margin * 2. + spacing) / parallel as f32 - spacing).clamp(94., 196.)
        } else if compact {
            25.
        } else {
            30.
        };
        let core = parallel as f32 * (cell + spacing) - spacing;
        g.breadth = core + margin * 2.;
        let mut offset = margin;
        for (rank, row) in rows.iter().enumerate() {
            let origin = margin + (core + spacing - row.len() as f32 * (cell + spacing)) * 0.5;
            for (ix, &i) in row.iter().enumerate() {
                let n = &mut g.nodes[i];
                n.start = offset + (lengths[rank] - n.length) * 0.5;
                n.lane = origin + (cell + spacing) * ix as f32 + cell / 2.;
                if vertical && matches!(n.node, Node::Step(_)) {
                    n.breadth = cell;
                }
            }
            offset += gap + lengths[rank];
        }
        g.length = total;
        g
    }

    fn route(&self, edge: &Connection) -> Vec<(f32, f32)> {
        let a = &self.nodes[edge.from];
        let b = &self.nodes[edge.to];
        let x = a.start + a.length;
        let y = b.start;
        if !edge.back && a.rank + 1 == b.rank {
            let mid = (x + y) * 0.5;
            vec![(x, a.lane), (mid, a.lane), (mid, b.lane), (y, b.lane)]
        } else {
            let lane = if edge.back { self.breadth - 5. } else { 5. };
            vec![
                (x, a.lane),
                (x + 8., a.lane),
                (x + 8., lane),
                (y - 8., lane),
                (y - 8., b.lane),
                (y, b.lane),
            ]
        }
    }
}

impl Workbench {
    pub(super) fn overview_flow(
        &self,
        task: &TaskSummary,
        mode: Mode,
        width: f32,
        selected: Option<&str>,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let graph = Graph::build(task, mode, width);
        let vertical = mode == Mode::Vertical;
        let xy = move |a: f32, b: f32| if vertical { (b, a) } else { (a, b) };
        let (w, h) = xy(graph.length, graph.breadth);
        let mut paths = Vec::new();
        let mut labels = Vec::new();
        for edge in &graph.edges {
            let path = graph.route(edge);
            let tone = if edge.taken {
                if edge.back {
                    t.c("warning")
                } else {
                    t.c("success")
                }
            } else {
                t.c("border-default")
            };
            if !edge.word.is_empty() {
                let (start, lane) = if path.len() == 6 {
                    ((path[2].0 + path[3].0) * 0.5, path[2].1)
                } else {
                    (path[2].0, path[2].1)
                };
                let (x, y) = xy(start, lane);
                let length = (estimated_width(&edge.word) + 8.)
                    .min(if vertical || edge.back { 84. } else { 56. })
                    .min(w);
                labels.push(
                    div()
                        .absolute()
                        .left(px((x - length / 2.).clamp(0., (w - length).max(0.))))
                        .top(px((y - 7.).clamp(0., (h - 14.).max(0.))))
                        .w(px(length))
                        .h(px(14.))
                        .truncate()
                        .text_center()
                        .text_size(px(10.5))
                        .line_height(px(14.))
                        .rounded(px(4.))
                        .bg(t.c("bg-surface"))
                        .text_color(if edge.taken {
                            tone
                        } else {
                            t.c("text-secondary")
                        })
                        .child(edge.word.clone()),
                );
            }
            paths.push((path, tone));
        }
        let mut chart = div()
            .relative()
            .flex_shrink_0()
            .w(px(w))
            .h(px(h))
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let pos = |(x, y): (f32, f32)| {
                            let (x, y) = xy(x, y);
                            point(bounds.origin.x + px(x), bounds.origin.y + px(y))
                        };
                        for (points, color) in &paths {
                            let mut builder = PathBuilder::stroke(px(1.4));
                            builder.move_to(pos(points[0]));
                            for &p in &points[1..] {
                                builder.line_to(pos(p));
                            }
                            if let Some(&(x, y)) = points.last() {
                                builder.move_to(pos((x - 4., y - 3.)));
                                builder.line_to(pos((x, y)));
                                builder.line_to(pos((x - 4., y + 3.)));
                            }
                            if let Ok(path) = builder.build() {
                                window.paint_path(path, *color);
                            }
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .children(labels);
        for n in graph.nodes {
            let (x, y) = xy(n.start, n.lane - n.breadth / 2.);
            let (width, height) = xy(n.length, n.breadth);
            let mut body = row()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(width))
                .h(px(height))
                .gap(px(5.))
                .justify_center()
                .overflow_hidden()
                .rounded(px(8.))
                .border_1();
            let i = match n.node {
                Node::Step(i) => i,
                Node::End(done) => {
                    let color = if done {
                        t.c("success")
                    } else {
                        t.c("text-tertiary")
                    };
                    chart = chart.child(
                        body.rounded_full()
                            .border_color(color)
                            .bg(t.c("bg-surface"))
                            .child(icon(
                                if done { "Tick02Icon" } else { "Cancel01Icon" },
                                12.,
                                color,
                            )),
                    );
                    continue;
                }
            };
            let s = &task.steps[i];
            let st = state(s, task);
            let tone = st.tone(t);
            let active = selected == Some(s.id.as_str());
            let tiny = width <= 25.;
            body = body
                .border_color(if active {
                    t.c("text-primary")
                } else if st == State::Todo {
                    t.c("border-default")
                } else {
                    tone.opacity(0.56)
                })
                .bg(mix(
                    t.c("bg-surface"),
                    tone,
                    if active { 0.18 } else { 0.06 },
                ))
                .px(px(if tiny { 2. } else { 6. }))
                .text_size(px(if mode == Mode::Compact { 11.5 } else { 12.5 }))
                .text_color(if st == State::Todo {
                    t.c("text-tertiary")
                } else {
                    t.c("text-primary")
                });
            body = match st {
                State::Done => body.child(icon("Tick02Icon", 12., tone)),
                State::Cut => body.child(icon("Cancel01Icon", 12., tone)),
                State::Error => body.child(icon("AlertCircleIcon", 12., tone)),
                State::Now => body.child(crate::pages::kit::running_dot(tone, 6., t)),
                State::Wait => body.child(status_dot(tone, 7.)),
                State::Todo if tiny => body.child(div().child((i + 1).to_string())),
                State::Todo => body,
            };
            if !tiny {
                body = body.child(div().min_w_0().truncate().child(label(s).to_owned()));
                if s.rounds > 1 {
                    body = body.child(
                        div()
                            .text_size(px(10.))
                            .text_color(tone)
                            .child(format!("R{}", s.rounds)),
                    );
                }
                if vertical && s.mode == Some(StepMode::Review) {
                    body = body.child(icon("ViewIcon", 12., t.c("icon-default")));
                }
            }
            let task_id = task.id.clone();
            let step_id = s.id.clone();
            let mut title = description(s, task, t);
            if let Some(at) = s.activity.round_started_at.or(s.activity.started_at) {
                let elapsed = (s.activity.ended_at.unwrap_or(now) - at).max(0) / 1000;
                if elapsed > 0 {
                    title.push_str(&format!(" · {}:{:02}", elapsed / 60, elapsed % 60));
                }
            }
            chart = chart.child(
                body.id(SharedString::from(format!(
                    "ov-node-{mode:?}-{task_id}-{step_id}"
                )))
                .cursor_pointer()
                .hover(move |e| e.border_color(tone))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(title.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.choose_work(
                        Key::Task(task_id.clone()),
                        Some(step_id.clone()),
                        window,
                        cx,
                    );
                })),
            );
        }
        row()
            .id(SharedString::from(format!("ov-flow-{mode:?}-{}", task.id)))
            .min_w_0()
            .w_full()
            .flex_shrink_0()
            .when(vertical && w < width, |r| r.justify_center())
            .overflow_x_scroll()
            .child(chart)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> TaskSummary {
        serde_json::from_value(json!({
            "id":"release","title":"Release","workflowName":"Ship","status":"running",
            "stepDone":1,"stepTotal":4,"needsYou":true,"error":false,"pinned":false,
            "archived":false,"unread":false,"updatedAt":101,
            "steps":[
                {"id":"a","name":"Plan","state":"done","rounds":1},
                {"id":"b","name":"Build","state":"running","rounds":2},
                {"id":"c","name":"Verify","displayName":"Check","state":"needs_you","rounds":1},
                {"id":"d","name":"Ship","state":"waiting","rounds":0}
            ],
            "edges":[
                {"from":"a","outcome":"go","to":["b","c"]},
                {"from":"b","outcome":"go","to":["d"]},
                {"from":"c","outcome":"go","to":["d"]},
                {"from":"c","outcome":"redo","to":["a"],"taken":2,"limit":4},
                {"from":"b","outcome":"again","to":["a"],"taken":0},
                {"from":"d","outcome":"finish","to":[],"end":"done"}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn forks_share_a_rank_and_skip_unused_returns_in_compact_mode() {
        let task = sample();
        let compact = Graph::build(&task, Mode::Compact, 270.);
        assert_eq!(compact.nodes[1].rank, compact.nodes[2].rank);
        assert_ne!(compact.nodes[1].lane, compact.nodes[2].lane);
        assert_eq!(compact.nodes[3].rank, 2);
        assert_eq!(compact.edges.iter().filter(|edge| edge.back).count(), 1);
        let detail = Graph::build(&task, Mode::Vertical, 330.);
        assert!(
            detail
                .edges
                .iter()
                .any(|edge| edge.word == "redo 2/4" && edge.taken)
        );
        assert!(detail.nodes.iter().any(|n| n.node == Node::End(true)));
        for edge in &detail.edges {
            assert!(
                detail
                    .route(edge)
                    .iter()
                    .all(|&(x, y)| x >= 0. && x <= detail.length && y >= 0. && y <= detail.breadth)
            );
        }
    }

    #[test]
    fn default_step_obeys_waiting_and_cancelled_status_and_old_hosts_stay_linear() {
        let mut task = sample();
        assert_eq!(label(default_step(&task).unwrap()), "Check");
        task.status = TaskStatus::Cancelled;
        assert_eq!(state(&task.steps[2], &task), State::Cut);
        assert_eq!(default_step(&task).unwrap().id, "b");
        task.edges = None;
        let graph = Graph::build(&task, Mode::Expanded, 280.);
        assert!(graph.edges.is_empty());
        assert_eq!(graph.nodes.len(), 4);
        assert_eq!(graph.nodes[3].rank, 3);
    }
}
