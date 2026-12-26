use crate::{
    board::{PlanProgress, PlanStepState},
    session::{Message, Session},
};
use std::rc::Rc;

#[derive(Clone)]
pub(super) struct Plan {
    pub progress: Rc<PlanProgress>,
    pub step: Option<usize>,
    pub current: bool,
}

impl Plan {
    fn parse(index: Option<usize>, body: &str, current: bool) -> Option<Self> {
        let progress = PlanProgress::parse(index, body)?;
        let position = |state| progress.steps.iter().position(|step| step.state == state);
        let step = position(PlanStepState::InProgress).or_else(|| position(PlanStepState::Pending));
        Some(Self {
            progress: Rc::new(progress),
            step,
            current,
        })
    }

    pub(super) fn label(&self) -> Option<&str> {
        self.step.map(|ix| self.progress.steps[ix].text.as_str())
    }

    pub(super) fn count(&self) -> String {
        format!("{}/{}", self.progress.done, self.progress.total)
    }
}

// Keep the prefix separate so a streamed tail can change kind or be removed
// without losing the previous plan. An ordinary token never scans the history.
#[derive(Default)]
pub(super) struct Lookup {
    history: u64,
    tail: u64,
    len: usize,
    prefix: Option<Plan>,
    latest: Option<Plan>,
    earlier: Option<(String, Option<Plan>)>,
}

fn extend(previous: &Option<Plan>, messages: &[Message], offset: usize) -> Option<Plan> {
    let mut current = true;
    for (ix, msg) in messages.iter().enumerate().rev() {
        match msg {
            Message::Tool { title, body, .. }
                if title.eq_ignore_ascii_case("plan") || title == "计划" =>
            {
                if let Some(plan) = Plan::parse(Some(offset + ix), body, current) {
                    return Some(plan);
                }
            }
            Message::User(_) => current = false,
            _ => {}
        }
    }
    previous.clone().map(|mut plan| {
        plan.current &= current;
        plan
    })
}

impl Lookup {
    pub(super) fn get(&mut self, session: &Session) -> Option<Plan> {
        let messages = &session.messages;
        let n = messages.len();
        let reset = self.history != session.history_revision || self.len > n;
        if reset || self.len != n || self.tail != session.tail_revision {
            let end = n.saturating_sub(1);
            if reset {
                self.prefix = extend(&None, &messages[..end], 0);
            } else if self.len < n {
                let start = self.len.saturating_sub(1);
                self.prefix = extend(&self.prefix, &messages[start..end], start);
            }
            self.latest = extend(&self.prefix, &messages[end..], end);
            self.len = n;
            self.tail = session.tail_revision;
            self.history = session.history_revision;
        }
        let meta = session.host_info.task_plan.as_ref();
        let mut plan = if let Some(body) = meta.and_then(|p| p.earlier_body.as_ref()) {
            if self.earlier.as_ref().is_none_or(|(old, _)| old != body) {
                self.earlier = Some((body.clone(), Plan::parse(None, body, true)));
            }
            self.earlier.as_ref()?.1.clone()?
        } else {
            self.earlier = None;
            self.latest.clone()?
        };
        // Only the host can distinguish a new prompt from steering the same turn.
        plan.current =
            meta.map_or(plan.current, |p| p.current) && (session.running || session.waiting);
        (plan.current || plan.progress.done != plan.progress.total).then_some(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(body: &str) -> Message {
        Message::Tool {
            title: "Plan".into(),
            body: body.into(),
            info: None,
            expanded: false,
        }
    }

    #[test]
    fn plan_follows_stream_and_does_not_claim_a_later_turn() {
        let mut session = Session::new(
            String::new(),
            "plan",
            "Codex",
            vec![
                Message::User("a".into()),
                tool("[x] read\n[ ] submit\n[>] test"),
            ],
        );
        let mut cache = Lookup::default();
        session.running = true;
        let first = cache.get(&session).unwrap();
        assert!(first.current);
        assert_eq!(first.count(), "1/3");
        assert_eq!(first.label(), Some("test"));
        session.append([Message::Assistant("working".into())]);
        let original = cache.get(&session).unwrap();
        session.invalidate_messages(2);
        session.messages[2] = Message::Assistant("finished".into());
        assert!(Rc::ptr_eq(
            &original.progress,
            &cache.get(&session).unwrap().progress
        ));
        session.append([Message::User("b".into())]);
        assert!(!cache.get(&session).unwrap().current);
        session.append([tool("[x] complete")]);
        assert_eq!(cache.get(&session).unwrap().count(), "1/1");
        session.running = false;
        assert!(cache.get(&session).is_none());
        session.invalidate_messages(4);
        session.messages[4] = tool("[ ] new");
        assert_eq!(cache.get(&session).unwrap().label(), Some("new"));
        session.invalidate_messages(4);
        session.messages[4] = Message::Assistant("instead".into());
        assert_eq!(cache.get(&session).unwrap().label(), Some("test"));
        session.invalidate_message_history();
        session.messages.clear();
        assert!(cache.get(&session).is_none());
    }
}
