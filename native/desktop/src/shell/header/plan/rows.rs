use super::Plan;
use crate::{
    Session, Theme, Workbench,
    board::{PlanProgress, PlanStepState},
    host::live::Status,
    reminders_live::{format_relative_ago, now_millis},
    session::PlanStepDetails,
};
use gpui::{Context, Hsla};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    time::Duration,
};

const KIDS_SHOWN: usize = 3;

#[derive(Default)]
pub(in crate::shell::header) struct Expansion {
    pub(super) early: bool,
    kids: HashMap<usize, String>,
    more: HashMap<usize, String>,
    pub(in crate::shell::header) scrolled: Cell<bool>,
    timer: RefCell<Option<gpui::Task<()>>>,
}

impl Expansion {
    pub(super) fn toggle(&mut self, index: usize, text: String, more: bool) {
        let open = if more { &mut self.more } else { &mut self.kids };
        if open.get(&index) == Some(&text) {
            open.remove(&index);
        } else {
            open.insert(index, text);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Tone {
    Waiting,
    Failed,
    Running,
    Background,
    Done,
}

impl Tone {
    fn of(s: &Session) -> Self {
        if s.waiting || s.host_info.status == Some(Status::AwaitingPermission) {
            Self::Waiting
        } else if s.subagent_failed() {
            Self::Failed
        } else if s.subagent_running() {
            Self::Running
        } else if s.live.is_summary_busy() {
            Self::Background
        } else {
            Self::Done
        }
    }

    fn priority(self) -> usize {
        match self {
            Self::Waiting => 0,
            Self::Failed => 1,
            Self::Running | Self::Background => 2,
            Self::Done => 3,
        }
    }

    pub(super) fn elapsed(self, s: &Session, now: i64) -> Option<u64> {
        let created = s
            .started_at
            .map(|at| (at.unix_timestamp_nanos() / 1_000_000) as i64);
        let digest = &s.live.digest;
        match self {
            Self::Waiting | Self::Failed => None,
            Self::Running | Self::Background => {
                let start = digest
                    .started_at
                    .or(s.host_info.turn_started_at)
                    .or(created)?;
                (start > 0).then(|| now.saturating_sub(start).max(0) as u64)
            }
            Self::Done => digest.duration_ms.or_else(|| {
                if s.live.source.origin.as_deref() != Some("subagent") {
                    return None;
                }
                let start = created?;
                let end = s.host_info.updated_at?;
                (start > 0 && end > start).then(|| (end - start) as u64)
            }),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Row {
    Header,
    Early(usize, Option<u64>),
    Step {
        index: usize,
        folds: bool,
        open: bool,
        elapsed: Option<u64>,
    },
    Kid(usize, Tone),
    More {
        index: usize,
        count: usize,
        open: bool,
    },
}

pub(in crate::shell::header) struct Rows {
    pub(super) items: Vec<Row>,
    pub(super) fact: Option<(String, Hsla)>,
    pub(super) now: i64,
    pub(in crate::shell::header) first_unfinished: Option<usize>,
}

fn fold_count(progress: &PlanProgress) -> usize {
    if progress.total <= 8 {
        return 0;
    }
    let leading = progress
        .steps
        .iter()
        .take_while(|s| s.state == PlanStepState::Completed)
        .count();
    if leading > 2 { leading - 1 } else { 0 }
}

// Take the three most urgent children, then restore their original spawn order.
fn prioritize(kids: &mut Vec<(usize, Tone)>) {
    let mut selected = Vec::with_capacity(KIDS_SHOWN);
    for rank in 0..=3 {
        for (i, (_, tone)) in kids.iter().enumerate() {
            if tone.priority() == rank {
                selected.push(i);
                if selected.len() == KIDS_SHOWN {
                    break;
                }
            }
        }
        if selected.len() == KIDS_SHOWN {
            break;
        }
    }
    selected.sort_unstable();
    for (to, from) in selected.into_iter().enumerate() {
        kids[to] = kids[from];
    }
    kids.truncate(KIDS_SHOWN);
}

pub(super) fn duration(ms: u64, zh: bool) -> Option<String> {
    let seconds = ms / 1_000;
    if seconds == 0 {
        return None;
    }
    let minutes = (seconds + 30) / 60;
    let (h, m) = (minutes / 60, minutes % 60);
    Some(match (seconds, h, m, zh) {
        (s @ 1..=59, _, _, true) => format!("{s} 秒"),
        (s @ 1..=59, _, _, false) => format!("{s}s"),
        (_, 0, m, true) => format!("{m} 分钟"),
        (_, 0, m, false) => format!("{m}m"),
        (_, h, 0, true) => format!("{h} 小时"),
        (_, h, 0, false) => format!("{h}h"),
        (_, h, m, true) => format!("{h} 小时 {m} 分"),
        (_, h, m, false) => format!("{h}h {m}m"),
    })
}

fn elapsed(plan: &Plan, meta: &[PlanStepDetails], count: usize, now: i64) -> Option<u64> {
    let mut total = 0u64;
    let mut completed = false;
    for (i, step) in plan.progress.steps.iter().take(count).enumerate() {
        match step.state {
            PlanStepState::Completed => {
                completed = true;
                total = total.checked_add(meta.get(i)?.duration_ms?)?;
            }
            PlanStepState::InProgress if plan.current && !plan.waiting => {
                if let Some(start) = meta.get(i).and_then(|m| m.started_at) {
                    total = total.checked_add(now.saturating_sub(start).max(0) as u64)?;
                }
            }
            _ => {}
        }
    }
    completed.then_some(total)
}

fn fact(
    plan: &Plan,
    waiting: usize,
    failed: usize,
    stopped: Option<i64>,
    elapsed: Option<u64>,
    now: i64,
    t: Theme,
) -> Option<(String, Hsla)> {
    let muted = t.c("text-tertiary");
    if plan.waiting {
        return Some((t.tr("Needs your answer", "等你回答").into(), t.c("warning")));
    }
    if waiting > 0 || failed > 0 {
        let mut parts = Vec::new();
        if waiting > 0 {
            parts.push(if t.zh {
                format!("{waiting} 个等你确认")
            } else if waiting == 1 {
                "1 needs approval".to_owned()
            } else {
                format!("{waiting} need approval")
            });
        }
        if failed > 0 {
            parts.push(if t.zh {
                format!("{failed} 个出错")
            } else {
                format!("{failed} failed")
            });
        }
        return Some((
            parts.join(" · "),
            t.c(if waiting > 0 { "warning" } else { "danger" }),
        ));
    }
    if !plan.current {
        let label = if let Some(at) = stopped.filter(|at| *at > 0) {
            let ago = format_relative_ago(at, now, t.zh);
            if t.zh {
                format!("{ago}停下")
            } else {
                format!("Stopped {ago}")
            }
        } else {
            t.tr("Stopped", "已停下").to_owned()
        };
        return Some((label, muted));
    }
    let time = duration(elapsed?, t.zh)?;
    let label = match (plan.progress.done == plan.progress.total, t.zh) {
        (true, true) => format!("用了 {time}"),
        (true, false) => format!("Took {time}"),
        (false, true) => format!("已用 {time}"),
        (false, false) => format!("{time} so far"),
    };
    Some((label, muted))
}

impl Rows {
    pub(in crate::shell::header) fn len(&self) -> usize {
        self.items.len()
    }

    pub(in crate::shell::header) fn build(
        app: &Workbench,
        index: usize,
        plan: &Plan,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let now = now_millis();
        let progress = &plan.progress;
        let parent = &app.sessions[index];
        let task = parent.host_info.task_plan.as_ref();
        let meta = task
            .filter(|p| p.steps.len() == progress.total)
            .map_or(&[][..], |p| p.steps.as_slice());
        let stopped = task.filter(|p| p.current).and_then(|p| p.stopped_at);
        let expansion = &app.header_popup.plan;
        let folded = fold_count(progress);
        let mut items = Vec::with_capacity(progress.total + 1);
        items.push(Row::Header);
        if folded > 0 {
            items.push(Row::Early(folded, elapsed(plan, meta, folded, now)));
        }
        let mut waiting = HashSet::new();
        let mut failed = HashSet::new();
        let mut first_unfinished = None;
        let mut tick = false;
        let mut kids = Vec::new();
        for (i, step) in progress.steps.iter().enumerate() {
            let done = step.state == PlanStepState::Completed;
            let details = meta.get(i);
            kids.clear();
            if let Some(details) = details {
                for key in &details.children {
                    let Some(id) = app.subagent_index(index, key) else {
                        continue;
                    };
                    let tone = Tone::of(&app.sessions[id]);
                    if tone == Tone::Waiting {
                        waiting.insert(id);
                    }
                    if tone == Tone::Failed && !done {
                        failed.insert(id);
                    }
                    kids.push((id, tone));
                }
            }
            if i < folded && !expansion.early {
                continue;
            }
            if !done {
                first_unfinished.get_or_insert(items.len());
            }
            let folds = done && !kids.is_empty();
            let open = !folds || expansion.kids.get(&i) == Some(&step.text);
            let time = match step.state {
                PlanStepState::Completed => details.and_then(|m| m.duration_ms),
                PlanStepState::InProgress if plan.current && !plan.waiting => {
                    details.and_then(|m| m.started_at).map(|at| {
                        tick = true;
                        now.saturating_sub(at).max(0) as u64
                    })
                }
                _ => None,
            };
            items.push(Row::Step {
                index: i,
                folds,
                open,
                elapsed: time,
            });
            if !open {
                continue;
            }
            let count = kids.len();
            let truncate = count > KIDS_SHOWN + 1;
            let all = expansion.more.get(&i) == Some(&step.text);
            if truncate && !all {
                prioritize(&mut kids);
            }
            for &(id, tone) in &kids {
                tick |= matches!(tone, Tone::Running | Tone::Background);
                items.push(Row::Kid(id, tone));
            }
            if truncate {
                items.push(Row::More {
                    index: i,
                    count: count - KIDS_SHOWN,
                    open: all,
                });
            }
        }
        if tick {
            expansion.timer.borrow_mut().get_or_insert_with(|| {
                cx.spawn(async move |weak, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        if weak.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                })
            });
        } else {
            expansion.timer.take();
        }
        let fact = fact(
            plan,
            waiting.len(),
            failed.len(),
            stopped,
            elapsed(plan, meta, progress.total, now),
            now,
            app.theme,
        );
        Self {
            items,
            fact,
            now,
            first_unfinished,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_long_completed_prefix_folds_and_its_last_tick_stays_visible() {
        for (done, total, folded) in [(6, 8, 0), (2, 9, 0), (3, 9, 2), (10, 10, 9)] {
            let body = format!(
                "{}{}",
                "[x] A\n".repeat(done),
                "[ ] B\n".repeat(total - done)
            );
            assert_eq!(fold_count(&PlanProgress::parse(&body).unwrap()), folded);
        }
    }

    #[test]
    fn urgent_children_keep_their_spawn_order() {
        let mut children = vec![
            (0, Tone::Done),
            (1, Tone::Background),
            (2, Tone::Running),
            (3, Tone::Failed),
            (4, Tone::Waiting),
        ];
        prioritize(&mut children);
        assert_eq!(
            children,
            [(1, Tone::Background), (3, Tone::Failed), (4, Tone::Waiting)]
        );
    }

    #[test]
    fn aggregate_duration_never_guesses_missing_times() {
        let plan = Plan {
            progress: PlanProgress::parse("[x] A\n[>] B").unwrap().into(),
            current: true,
            waiting: false,
        };
        let mut meta = vec![
            PlanStepDetails::default(),
            PlanStepDetails {
                started_at: Some(4_000),
                ..Default::default()
            },
        ];
        assert_eq!(elapsed(&plan, &meta, 2, 8_000), None);
        meta[0].duration_ms = Some(2_000);
        assert_eq!(elapsed(&plan, &meta, 2, 8_000), Some(6_000));
        assert_eq!(elapsed(&plan, &meta, 1, 8_000), Some(2_000));
        assert_eq!(duration(999, true), None);
        assert_eq!(duration(3_610_000, false).as_deref(), Some("1h"));
    }
}
