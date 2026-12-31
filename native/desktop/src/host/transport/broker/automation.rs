//! Side effects of committed workflow and routine transitions. Only the broker
//! thread mutates these bindings, including when a driver's first event races
//! session creation or its final event races cancellation.
mod routines;
mod tools;
mod workflows;
pub(super) use tools::step_tools;
#[cfg(test)]
mod tests;

use super::*;
use kettu_host_core::desktop::workflows::execution as flow;
use services::notify;
use std::collections::HashSet;
use turns::Job;

#[derive(Default)]
pub(super) struct Automation {
    pub(super) tasks: HashSet<String>,
    pub(super) handoff: bool,
    runs: HashMap<String, Run>,
    steps: HashMap<String, Step>,
    references: HashMap<String, Binding>,
}

// A sent-back step reuses the same session and immutable origin. Only the
// current round changes, so old reports must not advance the next review.
#[derive(Clone)]
struct Binding {
    source: Value,
    mcp: Vec<String>,
    skills: Vec<String>,
    round: String,
}

struct Run {
    id: String,
    deadline: Option<i64>,
    timed_out: bool,
}

struct Step {
    task: String,
    round: String,
    waiting: bool,
    reported: bool,
    by_user: bool,
}

impl Automation {
    pub(super) fn has_runs(&self) -> bool {
        !self.runs.is_empty()
    }
}

// A durable transition, or a turn that may already have started, cannot be
// replayed by the next profile owner.
fn committed(error: &'static str) -> &'static str {
    match error {
        "needs_host" => "request_failed",
        other => other,
    }
}

impl Local {
    pub(super) fn automation_permission(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
        session: &str,
        waiting: bool,
    ) -> ResultOf<()> {
        if let Some(run) = self.automation.runs.get(session) {
            let events = schedules::record_run_waiting(path, &run.id, waiting, now_ms())?;
            notify(responses, "routines", events)?;
        } else if let Some(step) = self.automation.steps.get_mut(session) {
            step.waiting = waiting;
            flow::record_permission(path, &step.task, &step.round, session, waiting, now_ms())?;
            let task = step.task.clone();
            self.publish_task(path, None, responses, &task)?;
        }
        Ok(())
    }

    pub(super) fn automation_finished(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
        session: &str,
        result: ResultOf<&str>,
    ) -> ResultOf<()> {
        if let Some(run) = self.automation.runs.remove(session) {
            let completion = routines::completion(result, run.timed_out);
            let tick = schedules::finish_run(path, &run.id, completion, now_ms())?;
            notify(responses, "routines", tick.notifications)?;
            self.routine_commands(path, resume, workspace, responses, tick.host_commands)?;
        } else if let Some(step) = self.automation.steps.remove(session) {
            if step.reported {
                return Ok(());
            }
            let turn = flow::TurnOutcome {
                by_user: step.by_user,
                cancelled: result == Err("cancelled"),
                error: result.err().map(str::to_owned),
                output: result.ok().map(str::to_owned),
                ..Default::default()
            };
            let outcome =
                flow::record_turn_ended(path, &self.raw, &step.task, &step.round, turn, now_ms())?;
            self.apply_workflow(path, resume, workspace, responses, outcome)?;
        } else {
            return Ok(());
        }
        self.reschedule(path);
        Ok(())
    }
}
