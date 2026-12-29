mod rows;
mod view;

use crate::{board::PlanProgress, session::Session};
pub(super) use rows::{Expansion, Rows};
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Plan {
    pub progress: Arc<PlanProgress>,
    pub current: bool,
    pub waiting: bool,
}

impl Plan {
    pub(super) fn get(session: &Session) -> Option<Self> {
        let plan = session.host_info.task_plan.as_ref()?;
        let progress = plan.progress.as_ref()?;
        let current = plan.current && (session.running || session.waiting);
        (current || progress.done != progress.total).then(|| Self {
            progress: progress.clone(),
            current,
            waiting: current && session.waiting && progress.done < progress.total,
        })
    }

    pub(super) fn label(&self) -> Option<&str> {
        self.progress
            .step
            .map(|ix| self.progress.steps[ix].text.as_str())
    }

    pub(super) fn count(&self) -> String {
        format!("{}/{}", self.progress.done, self.progress.total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Message;

    #[test]
    fn plan_follows_stream_and_does_not_claim_a_later_turn() {
        let mut session = Session::new(
            String::new(),
            "plan",
            "Codex",
            vec![
                Message::User("a".into()),
                Message::Tool {
                    title: "Plan".into(),
                    body: "[>] tool output".into(),
                    info: None,
                    expanded: false,
                },
            ],
        );
        let update = |session: &mut Session, body: &str, current: bool| {
            session.apply_host_info(
                serde_json::from_value(serde_json::json!({
                    "taskPlan": { "current": current, "body": body }
                }))
                .unwrap(),
            );
        };
        session.running = true;
        assert!(Plan::get(&session).is_none());
        let body = "[x] read\n[ ] submit\n[>] test";
        update(&mut session, body, true);
        let first = Plan::get(&session).unwrap();
        assert!(first.current);
        assert_eq!(first.count(), "1/3");
        assert_eq!(first.label(), Some("test"));
        session.append([Message::Assistant("working".into())]);
        update(&mut session, body, true);
        assert!(Arc::ptr_eq(
            &first.progress,
            &Plan::get(&session).unwrap().progress
        ));
        session.append([Message::User("b".into())]);
        update(&mut session, body, false);
        assert!(!Plan::get(&session).unwrap().current);
        update(&mut session, "[x] complete", true);
        assert_eq!(Plan::get(&session).unwrap().count(), "1/1");
        session.running = false;
        assert!(Plan::get(&session).is_none());
        update(&mut session, "[ ] new", true);
        assert_eq!(Plan::get(&session).unwrap().label(), Some("new"));
        update(&mut session, "", true);
        assert!(Plan::get(&session).is_none());
        session.apply_host_info(Default::default());
        assert!(Plan::get(&session).is_none());
    }
}
