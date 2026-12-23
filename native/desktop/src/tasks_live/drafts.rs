//! Scoped in-page draft retention and active-input binding for live Tasks.
use std::collections::{BTreeMap, HashSet};

use super::model::{
    ActionKind, DetailTab, RoundState, StuckReason, TaskNeed, TaskStatus, TaskView,
    default_step_id, latest_round_for_step,
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct RoundKey {
    pub(super) task_id: String,
    pub(super) step_id: String,
    pub(super) round_id: String,
}

impl RoundKey {
    pub(super) fn new(task_id: &str, step_id: &str, round_id: &str) -> Self {
        Self {
            task_id: task_id.to_owned(),
            step_id: step_id.to_owned(),
            round_id: round_id.to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct StepRoundKey {
    pub(super) task_id: String,
    pub(super) step_id: String,
    pub(super) round_id: Option<String>,
}

impl StepRoundKey {
    pub(super) fn new(task_id: &str, step_id: &str, round_id: Option<&str>) -> Self {
        Self {
            task_id: task_id.to_owned(),
            step_id: step_id.to_owned(),
            round_id: round_id.map(str::to_owned),
        }
    }
}

pub(super) const MAX_STEP_ATTACHMENTS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StepAttachmentDraft {
    pub(super) kind: String,
    pub(super) name: String,
    pub(super) path: String,
    pub(super) mime_type: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PersonDraft {
    pub(super) text: String,
    pub(super) choice: Option<String>,
}

impl PersonDraft {
    pub(super) fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.choice.is_none()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ActiveInputs {
    pub(super) review: Option<RoundKey>,
    pub(super) person: Option<RoundKey>,
    pub(super) retry: Option<StepRoundKey>,
    pub(super) step_action: Option<StepRoundKey>,
    pub(super) task_note: Option<String>,
}

impl ActiveInputs {
    pub(super) fn matches_review(&self, task_id: &str, step_id: &str, round_id: &str) -> bool {
        self.review
            .as_ref()
            .is_some_and(|k| k.task_id == task_id && k.step_id == step_id && k.round_id == round_id)
    }

    pub(super) fn matches_person(&self, task_id: &str, step_id: &str, round_id: &str) -> bool {
        self.person
            .as_ref()
            .is_some_and(|k| k.task_id == task_id && k.step_id == step_id && k.round_id == round_id)
    }

    pub(super) fn matches_retry(
        &self,
        task_id: &str,
        step_id: &str,
        round_id: Option<&str>,
    ) -> bool {
        self.retry.as_ref().is_some_and(|k| {
            k.task_id == task_id && k.step_id == step_id && k.round_id.as_deref() == round_id
        })
    }

    pub(super) fn matches_step_action(
        &self,
        task_id: &str,
        step_id: &str,
        round_id: Option<&str>,
    ) -> bool {
        self.step_action.as_ref().is_some_and(|k| {
            k.task_id == task_id && k.step_id == step_id && k.round_id.as_deref() == round_id
        })
    }

    pub(super) fn matches_task_note(&self, task_id: &str) -> bool {
        self.task_note.as_deref() == Some(task_id)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct InputSnapshot {
    pub(super) review_note: String,
    pub(super) person_text: String,
    pub(super) person_choice: Option<String>,
    pub(super) retry_note: String,
    pub(super) step_action: String,
    pub(super) task_note: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DraftStore {
    selected_steps: BTreeMap<String, String>,
    review_notes: BTreeMap<RoundKey, String>,
    person_drafts: BTreeMap<RoundKey, PersonDraft>,
    retry_notes: BTreeMap<StepRoundKey, String>,
    step_actions: BTreeMap<StepRoundKey, String>,
    step_attachments: BTreeMap<(String, String), Vec<StepAttachmentDraft>>,
    task_notes: BTreeMap<String, String>,
}

impl DraftStore {
    pub(super) fn remember_step(&mut self, task_id: &str, step_id: &str) {
        if !task_id.is_empty() && !step_id.is_empty() {
            self.selected_steps
                .insert(task_id.to_owned(), step_id.to_owned());
        }
    }

    pub(super) fn saved_step(&self, task_id: &str) -> Option<&str> {
        self.selected_steps.get(task_id).map(String::as_str)
    }

    pub(super) fn flush(&mut self, active: &ActiveInputs, snapshot: &InputSnapshot) {
        if let Some(key) = &active.review {
            if snapshot.review_note.trim().is_empty() {
                self.review_notes.remove(key);
            } else {
                self.review_notes
                    .insert(key.clone(), snapshot.review_note.clone());
            }
        }
        if let Some(key) = &active.person {
            let draft = PersonDraft {
                text: snapshot.person_text.clone(),
                choice: snapshot.person_choice.clone(),
            };
            if draft.is_empty() {
                self.person_drafts.remove(key);
            } else {
                self.person_drafts.insert(key.clone(), draft);
            }
        }
        if let Some(key) = &active.retry {
            if snapshot.retry_note.trim().is_empty() {
                self.retry_notes.remove(key);
            } else {
                self.retry_notes
                    .insert(key.clone(), snapshot.retry_note.clone());
            }
        }
        if let Some(key) = &active.step_action {
            if snapshot.step_action.trim().is_empty() {
                self.step_actions.remove(key);
            } else {
                self.step_actions
                    .insert(key.clone(), snapshot.step_action.clone());
            }
        }
        if let Some(task_id) = &active.task_note {
            if snapshot.task_note.trim().is_empty() {
                self.task_notes.remove(task_id);
            } else {
                self.task_notes
                    .insert(task_id.clone(), snapshot.task_note.clone());
            }
        }
    }

    pub(super) fn restore(&self, next: &ActiveInputs) -> InputSnapshot {
        let person = next
            .person
            .as_ref()
            .and_then(|k| self.person_drafts.get(k))
            .cloned()
            .unwrap_or_default();
        InputSnapshot {
            review_note: next
                .review
                .as_ref()
                .and_then(|k| self.review_notes.get(k))
                .cloned()
                .unwrap_or_default(),
            person_text: person.text,
            person_choice: person.choice,
            retry_note: next
                .retry
                .as_ref()
                .and_then(|k| self.retry_notes.get(k))
                .cloned()
                .unwrap_or_default(),
            step_action: next
                .step_action
                .as_ref()
                .and_then(|k| self.step_actions.get(k))
                .cloned()
                .unwrap_or_default(),
            task_note: next
                .task_note
                .as_ref()
                .and_then(|id| self.task_notes.get(id))
                .cloned()
                .unwrap_or_default(),
        }
    }

    pub(super) fn review_note(&self, task_id: &str, step_id: &str, round_id: &str) -> String {
        self.review_notes
            .get(&RoundKey::new(task_id, step_id, round_id))
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn person_draft(&self, task_id: &str, step_id: &str, round_id: &str) -> PersonDraft {
        self.person_drafts
            .get(&RoundKey::new(task_id, step_id, round_id))
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn retry_note(
        &self,
        task_id: &str,
        step_id: &str,
        round_id: Option<&str>,
    ) -> String {
        self.retry_notes
            .get(&StepRoundKey::new(task_id, step_id, round_id))
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn step_action(
        &self,
        task_id: &str,
        step_id: &str,
        round_id: Option<&str>,
    ) -> String {
        self.step_actions
            .get(&StepRoundKey::new(task_id, step_id, round_id))
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn task_note(&self, task_id: &str) -> String {
        self.task_notes.get(task_id).cloned().unwrap_or_default()
    }

    pub(super) fn attachments(&self, task_id: &str, step_id: &str) -> &[StepAttachmentDraft] {
        self.step_attachments
            .get(&(task_id.to_owned(), step_id.to_owned()))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub(super) fn add_attachments(
        &mut self,
        task_id: &str,
        step_id: &str,
        items: Vec<StepAttachmentDraft>,
    ) {
        if task_id.is_empty() || step_id.is_empty() || items.is_empty() {
            return;
        }
        let entry = self
            .step_attachments
            .entry((task_id.to_owned(), step_id.to_owned()))
            .or_default();
        for item in items {
            if entry.len() >= MAX_STEP_ATTACHMENTS {
                break;
            }
            if !entry.iter().any(|existing| existing.path == item.path) {
                entry.push(item);
            }
        }
    }

    pub(super) fn remove_attachment(&mut self, task_id: &str, step_id: &str, idx: usize) {
        let key = (task_id.to_owned(), step_id.to_owned());
        if let Some(list) = self.step_attachments.get_mut(&key) {
            if idx < list.len() {
                list.remove(idx);
            }
            if list.is_empty() {
                self.step_attachments.remove(&key);
            }
        }
    }

    pub(super) fn has_any_draft(&self) -> bool {
        self.review_notes.values().any(|s| !s.trim().is_empty())
            || self.person_drafts.values().any(|d| !d.is_empty())
            || self.retry_notes.values().any(|s| !s.trim().is_empty())
            || self.step_actions.values().any(|s| !s.trim().is_empty())
            || self.step_attachments.values().any(|v| !v.is_empty())
            || self.task_notes.values().any(|s| !s.trim().is_empty())
    }

    pub(super) fn remove_task(&mut self, task_id: &str) {
        self.selected_steps.remove(task_id);
        self.task_notes.remove(task_id);
        self.review_notes.retain(|k, _| k.task_id != task_id);
        self.person_drafts.retain(|k, _| k.task_id != task_id);
        self.retry_notes.retain(|k, _| k.task_id != task_id);
        self.step_actions.retain(|k, _| k.task_id != task_id);
        self.step_attachments.retain(|(tid, _), _| tid != task_id);
    }

    pub(super) fn prune_to_known_tasks(&mut self, valid_task_ids: &HashSet<&str>) {
        self.selected_steps
            .retain(|id, _| valid_task_ids.contains(id.as_str()));
        self.task_notes
            .retain(|id, _| valid_task_ids.contains(id.as_str()));
        self.review_notes
            .retain(|k, _| valid_task_ids.contains(k.task_id.as_str()));
        self.person_drafts
            .retain(|k, _| valid_task_ids.contains(k.task_id.as_str()));
        self.retry_notes
            .retain(|k, _| valid_task_ids.contains(k.task_id.as_str()));
        self.step_actions
            .retain(|k, _| valid_task_ids.contains(k.task_id.as_str()));
        self.step_attachments
            .retain(|(tid, _), _| valid_task_ids.contains(tid.as_str()));
    }

    pub(super) fn prune_for_view(&mut self, view: &TaskView) {
        let tid = view.summary.id.as_str();
        let is_running = view.summary.status == TaskStatus::Running;
        let not_tripped = !view.circuit_breaker_tripped;

        let drop_saved_step = self
            .selected_steps
            .get(tid)
            .is_some_and(|saved| !view.workflow_steps.iter().any(|s| s.id == *saved));
        if drop_saved_step {
            self.selected_steps.remove(tid);
        }

        if !is_running {
            self.task_notes.remove(tid);
        }

        self.review_notes.retain(|k, _| {
            if k.task_id != tid {
                return true;
            }
            is_running && not_tripped && is_valid_review_target(view, &k.step_id, &k.round_id)
        });

        self.person_drafts.retain(|k, draft| {
            if k.task_id != tid {
                return true;
            }
            if !(is_running && not_tripped && is_valid_person_target(view, &k.step_id, &k.round_id))
            {
                return false;
            }
            if let Some(choice) = draft.choice.as_deref() {
                let valid_choice = view
                    .workflow_steps
                    .iter()
                    .find(|s| s.id == k.step_id)
                    .and_then(|s| s.input.as_ref())
                    .is_some_and(|cfg| cfg.choices.iter().any(|c| c == choice));
                if !valid_choice {
                    draft.choice = None;
                }
            }
            !draft.is_empty()
        });

        self.retry_notes.retain(|k, _| {
            if k.task_id != tid {
                return true;
            }
            is_running
                && not_tripped
                && is_valid_retry_target(view, &k.step_id, k.round_id.as_deref())
        });

        self.step_actions.retain(|k, _| {
            if k.task_id != tid {
                return true;
            }
            not_tripped
                && view.workflow_steps.iter().any(|s| s.id == k.step_id)
                && latest_round_for_step(view, &k.step_id).map(|r| r.id.as_str())
                    == k.round_id.as_deref()
        });
    }

    pub(super) fn clear_after_action(
        &mut self,
        task_id: &str,
        kind: ActionKind,
        step_id: Option<&str>,
        round_id: Option<&str>,
        from_retry_input: bool,
    ) {
        match kind {
            ActionKind::ReviewApprove | ActionKind::ReviewSendBack => {
                if let (Some(sid), Some(rid)) = (step_id, round_id) {
                    self.review_notes.remove(&RoundKey::new(task_id, sid, rid));
                }
            }
            ActionKind::Answer | ActionKind::TriggerInput => {
                if let (Some(sid), Some(rid)) = (step_id, round_id) {
                    self.person_drafts.remove(&RoundKey::new(task_id, sid, rid));
                    self.step_attachments
                        .remove(&(task_id.to_owned(), sid.to_owned()));
                }
            }
            ActionKind::Retry => {
                if let Some(sid) = step_id {
                    self.retry_notes
                        .remove(&StepRoundKey::new(task_id, sid, round_id));
                }
            }
            ActionKind::CompleteStep | ActionKind::RetriggerStep => {
                if let Some(sid) = step_id {
                    self.step_actions
                        .remove(&StepRoundKey::new(task_id, sid, round_id));
                    self.step_attachments
                        .remove(&(task_id.to_owned(), sid.to_owned()));
                }
            }
            ActionKind::ReopenRound => {
                if let Some(sid) = step_id {
                    let key = StepRoundKey::new(task_id, sid, round_id);
                    if from_retry_input {
                        self.retry_notes.remove(&key);
                    } else {
                        self.step_actions.remove(&key);
                    }
                }
            }
            ActionKind::Note => {
                self.task_notes.remove(task_id);
            }
            ActionKind::Cancel | ActionKind::Delete | ActionKind::Archive => {
                self.task_notes.remove(task_id);
                self.review_notes.retain(|k, _| k.task_id != task_id);
                self.person_drafts.retain(|k, _| k.task_id != task_id);
                self.retry_notes.retain(|k, _| k.task_id != task_id);
                self.step_attachments.retain(|(tid, _), _| tid != task_id);
            }
            ActionKind::Pin
            | ActionKind::Update
            | ActionKind::Restore
            | ActionKind::ClearAsking
            | ActionKind::RunLocal
            | ActionKind::ExtendSendBackLimit
            | ActionKind::ExtendCircuitBreaker
            | ActionKind::IgnorePlanLimits
            | ActionKind::SetAutoPool
            | ActionKind::AllowSharedReview
            | ActionKind::SaveWorkflow
            | ActionKind::PublishWorkflow => {}
        }
    }
}

pub(super) fn resolve_active_inputs(
    view: &TaskView,
    selected_step_id: Option<&str>,
    detail_tab: DetailTab,
) -> ActiveInputs {
    let tid = view.summary.id.as_str();
    let active_step = selected_step_id
        .filter(|sid| view.workflow_steps.iter().any(|s| s.id == *sid))
        .or_else(|| default_step_id(view));
    let is_running = view.summary.status == TaskStatus::Running;
    let not_tripped = !view.circuit_breaker_tripped;
    let allow_other_step = detail_tab == DetailTab::Needs;

    let review = if is_running && not_tripped {
        pick_review_need(view, active_step, allow_other_step)
            .map(|(sid, rid)| RoundKey::new(tid, sid, rid))
    } else {
        None
    };

    let person = if is_running && not_tripped {
        pick_person_need(view, active_step, allow_other_step)
            .map(|(sid, rid)| RoundKey::new(tid, sid, rid))
    } else {
        None
    };

    let retry = if is_running && not_tripped {
        pick_retry_need(view, active_step, allow_other_step)
            .map(|(sid, rid)| StepRoundKey::new(tid, sid, rid))
    } else {
        None
    };

    let step_action = if not_tripped {
        active_step.map(|sid| {
            let rid = latest_round_for_step(view, sid).map(|r| r.id.as_str());
            StepRoundKey::new(tid, sid, rid)
        })
    } else {
        None
    };

    let task_note = is_running.then(|| tid.to_owned());

    ActiveInputs {
        review,
        person,
        retry,
        step_action,
        task_note,
    }
}

fn is_valid_review_target(view: &TaskView, step_id: &str, round_id: &str) -> bool {
    view.needs.iter().any(|n| {
        matches!(
            n,
            TaskNeed::Review {
                step_id: sid,
                round_id: rid
            } if sid == step_id && rid == round_id
        )
    }) && latest_round_for_step(view, step_id)
        .is_some_and(|r| r.id == round_id && r.state == RoundState::Reviewing)
}

fn is_valid_person_target(view: &TaskView, step_id: &str, round_id: &str) -> bool {
    view.needs.iter().any(|n| {
        matches!(
            n,
            TaskNeed::Person {
                step_id: sid,
                round_id: rid
            } if sid == step_id && rid == round_id
        )
    }) && latest_round_for_step(view, step_id)
        .is_some_and(|r| r.id == round_id && r.state == RoundState::Person)
}

fn is_valid_retry_target(view: &TaskView, step_id: &str, round_id: Option<&str>) -> bool {
    view.needs.iter().any(|n| match n {
        TaskNeed::Stuck {
            step_id: sid,
            round_id: rid,
            reason,
            ..
        } => {
            sid == step_id
                && *reason != StuckReason::SendBackLimit
                && round_id == Some(rid.as_str())
                && latest_round_for_step(view, sid).is_some_and(|r| r.id == *rid)
        }
        TaskNeed::Blocked { step_id: sid, .. } | TaskNeed::EndMerge { step_id: sid, .. } => {
            sid == step_id && round_id.is_none()
        }
        _ => false,
    })
}

fn pick_review_need<'a>(
    view: &'a TaskView,
    active_step: Option<&str>,
    allow_other_step: bool,
) -> Option<(&'a str, &'a str)> {
    let mut fallback = None;
    for need in &view.needs {
        if let TaskNeed::Review { step_id, round_id } = need
            && latest_round_for_step(view, step_id)
                .is_some_and(|r| r.id == *round_id && r.state == RoundState::Reviewing)
        {
            if active_step == Some(step_id.as_str()) {
                return Some((step_id.as_str(), round_id.as_str()));
            }
            if allow_other_step && fallback.is_none() {
                fallback = Some((step_id.as_str(), round_id.as_str()));
            }
        }
    }
    fallback
}

fn pick_person_need<'a>(
    view: &'a TaskView,
    active_step: Option<&str>,
    allow_other_step: bool,
) -> Option<(&'a str, &'a str)> {
    let mut fallback = None;
    for need in &view.needs {
        if let TaskNeed::Person { step_id, round_id } = need
            && latest_round_for_step(view, step_id)
                .is_some_and(|r| r.id == *round_id && r.state == RoundState::Person)
        {
            if active_step == Some(step_id.as_str()) {
                return Some((step_id.as_str(), round_id.as_str()));
            }
            if allow_other_step && fallback.is_none() {
                fallback = Some((step_id.as_str(), round_id.as_str()));
            }
        }
    }
    fallback
}

fn pick_retry_need<'a>(
    view: &'a TaskView,
    active_step: Option<&str>,
    allow_other_step: bool,
) -> Option<(&'a str, Option<&'a str>)> {
    let mut fallback = None;
    for need in &view.needs {
        let candidate = match need {
            TaskNeed::Stuck {
                step_id,
                round_id,
                reason,
                ..
            } if *reason != StuckReason::SendBackLimit
                && latest_round_for_step(view, step_id).is_some_and(|r| r.id == *round_id) =>
            {
                Some((step_id.as_str(), Some(round_id.as_str())))
            }
            TaskNeed::Blocked { step_id, .. } | TaskNeed::EndMerge { step_id, .. } => {
                Some((step_id.as_str(), None))
            }
            _ => None,
        };
        if let Some((sid, rid)) = candidate {
            if active_step == Some(sid) {
                return Some((sid, rid));
            }
            if allow_other_step && fallback.is_none() {
                fallback = Some((sid, rid));
            }
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn make_view(
        id: &str,
        status: &str,
        rounds: Value,
        needs: Value,
        circuit_breaker_tripped: bool,
    ) -> TaskView {
        serde_json::from_value(json!({
            "id": id,
            "projectName": "Kettu",
            "title": format!("Task {id}"),
            "workflowName": "Delivery",
            "status": status,
            "stepTotal": 2,
            "stepDone": 0,
            "needsYou": true,
            "error": false,
            "pinned": false,
            "archived": false,
            "unread": false,
            "updatedAt": 1000,
            "steps": [
                { "id": "plan", "name": "Plan", "state": "needs_you", "rounds": 1 },
                { "id": "impl", "name": "Implement", "state": "needs_you", "rounds": 1 }
            ],
            "text": "Ship feature",
            "circuitBreakerTripped": circuit_breaker_tripped,
            "workflowSteps": [
                {
                    "id": "plan",
                    "name": "Plan",
                    "mode": "review",
                    "by": "agent",
                    "prompt": "Plan changes",
                    "outcomes": [{ "name": "done", "label": "Done" }]
                },
                {
                    "id": "impl",
                    "name": "Implement",
                    "mode": "input",
                    "by": "you",
                    "prompt": "Provide input",
                    "input": { "required": true, "choices": ["alpha", "beta"] },
                    "outcomes": [{ "name": "go", "label": "Go" }]
                }
            ],
            "rounds": rounds,
            "needs": needs,
            "deliverables": [],
            "notes": [],
            "pins": {}
        }))
        .expect("valid task view fixture")
    }

    #[test]
    fn switching_tasks_and_steps_preserves_and_isolates_drafts() {
        let t1 = make_view(
            "t1",
            "running",
            json!([
                { "id": "r1", "stepId": "plan", "n": 1, "state": "reviewing", "startedAt": 100 },
                { "id": "p1", "stepId": "impl", "n": 1, "state": "person", "startedAt": 110 }
            ]),
            json!([
                { "kind": "review", "stepId": "plan", "roundId": "r1" },
                { "kind": "person", "stepId": "impl", "roundId": "p1" }
            ]),
            false,
        );
        let t2 = make_view(
            "t2",
            "running",
            json!([
                { "id": "r9", "stepId": "plan", "n": 1, "state": "stuck", "startedAt": 200 }
            ]),
            json!([
                { "kind": "stuck", "stepId": "plan", "roundId": "r9", "reason": "start_failed" }
            ]),
            false,
        );

        let mut store = DraftStore::default();
        store.remember_step("t1", "plan");
        let t1_plan = resolve_active_inputs(&t1, Some("plan"), DetailTab::Steps);
        store.flush(
            &t1_plan,
            &InputSnapshot {
                review_note: "Fix edge case in plan".into(),
                step_action: "Re-run with extra context".into(),
                task_note: "Keep changes minimal".into(),
                ..Default::default()
            },
        );

        // Switch step to impl on t1: plan's review note does not leak into impl.
        let t1_impl = resolve_active_inputs(&t1, Some("impl"), DetailTab::Steps);
        let restored_impl = store.restore(&t1_impl);
        assert!(restored_impl.review_note.is_empty());
        assert!(restored_impl.step_action.is_empty());
        assert_eq!(restored_impl.task_note, "Keep changes minimal");

        store.remember_step("t1", "impl");
        store.flush(
            &t1_impl,
            &InputSnapshot {
                person_text: "Use option alpha".into(),
                person_choice: Some("alpha".into()),
                task_note: "Keep changes minimal".into(),
                ..Default::default()
            },
        );

        // Switch to t2: t1 drafts never appear on t2.
        let t2_plan = resolve_active_inputs(&t2, Some("plan"), DetailTab::Steps);
        let restored_t2 = store.restore(&t2_plan);
        assert_eq!(restored_t2, InputSnapshot::default());
        store.flush(
            &t2_plan,
            &InputSnapshot {
                retry_note: "Retry after fixing lockfile".into(),
                ..Default::default()
            },
        );

        // Return to t1: saved step and drafts restore accurately.
        assert_eq!(store.saved_step("t1"), Some("impl"));
        let back_impl = store.restore(&t1_impl);
        assert_eq!(back_impl.person_text, "Use option alpha");
        assert_eq!(back_impl.person_choice.as_deref(), Some("alpha"));
        assert_eq!(back_impl.task_note, "Keep changes minimal");

        let back_plan = store.restore(&t1_plan);
        assert_eq!(back_plan.review_note, "Fix edge case in plan");
        assert_eq!(back_plan.step_action, "Re-run with extra context");

        let back_t2 = store.restore(&t2_plan);
        assert_eq!(back_t2.retry_note, "Retry after fixing lockfile");
        assert!(store.has_any_draft());
    }

    #[test]
    fn advancing_round_or_ending_task_prunes_expired_drafts_without_leaking_to_new_round() {
        let r1_view = make_view(
            "t1",
            "running",
            json!([
                { "id": "r1", "stepId": "plan", "n": 1, "state": "reviewing", "startedAt": 100 },
                { "id": "p1", "stepId": "impl", "n": 1, "state": "person", "startedAt": 110 }
            ]),
            json!([
                { "kind": "review", "stepId": "plan", "roundId": "r1" },
                { "kind": "person", "stepId": "impl", "roundId": "p1" }
            ]),
            false,
        );
        let mut store = DraftStore::default();
        let active_plan = resolve_active_inputs(&r1_view, Some("plan"), DetailTab::Steps);
        store.flush(
            &active_plan,
            &InputSnapshot {
                review_note: "Stale r1 feedback".into(),
                step_action: "Stale r1 intervention".into(),
                task_note: "Still valid task note".into(),
                ..Default::default()
            },
        );
        let active_impl = resolve_active_inputs(&r1_view, Some("impl"), DetailTab::Steps);
        store.flush(
            &active_impl,
            &InputSnapshot {
                person_text: "Still valid impl input".into(),
                person_choice: Some("beta".into()),
                task_note: "Still valid task note".into(),
                ..Default::default()
            },
        );

        // Plan advances to r2 while impl stays on p1.
        let r2_view = make_view(
            "t1",
            "running",
            json!([
                { "id": "r1", "stepId": "plan", "n": 1, "state": "done", "startedAt": 100 },
                { "id": "r2", "stepId": "plan", "n": 2, "state": "reviewing", "startedAt": 200 },
                { "id": "p1", "stepId": "impl", "n": 1, "state": "person", "startedAt": 110 }
            ]),
            json!([
                { "kind": "review", "stepId": "plan", "roundId": "r2" },
                { "kind": "person", "stepId": "impl", "roundId": "p1" }
            ]),
            false,
        );
        store.prune_for_view(&r2_view);

        // r1 drafts are gone and do not carry into r2.
        let next_plan = resolve_active_inputs(&r2_view, Some("plan"), DetailTab::Steps);
        let restored_r2 = store.restore(&next_plan);
        assert!(restored_r2.review_note.is_empty());
        assert!(restored_r2.step_action.is_empty());
        // Unchanged step and task note remain intact.
        assert_eq!(restored_r2.task_note, "Still valid task note");
        let restored_p1 = store.restore(&active_impl);
        assert_eq!(restored_p1.person_text, "Still valid impl input");
        assert_eq!(restored_p1.person_choice.as_deref(), Some("beta"));

        // Task finishes: running drafts clear, step_action stays only for latest round if present.
        let done_view = make_view(
            "t1",
            "done",
            json!([
                { "id": "r2", "stepId": "plan", "n": 2, "state": "done", "startedAt": 200 }
            ]),
            json!([]),
            false,
        );
        store.prune_for_view(&done_view);
        assert!(!store.has_any_draft());
    }

    #[test]
    fn clear_after_action_only_clears_submitted_slot_and_list_shrink_prunes_removed_tasks() {
        let mut store = DraftStore::default();
        let view = make_view(
            "t1",
            "running",
            json!([
                { "id": "r1", "stepId": "plan", "n": 1, "state": "reviewing", "startedAt": 100 }
            ]),
            json!([
                { "kind": "review", "stepId": "plan", "roundId": "r1" }
            ]),
            false,
        );
        let active = resolve_active_inputs(&view, Some("plan"), DetailTab::Steps);
        store.flush(
            &active,
            &InputSnapshot {
                review_note: "Needs refactor".into(),
                step_action: "Hold on".into(),
                task_note: "FYI note".into(),
                ..Default::default()
            },
        );
        let other = ActiveInputs {
            task_note: Some("t2".into()),
            ..Default::default()
        };
        store.flush(
            &other,
            &InputSnapshot {
                task_note: "t2 note".into(),
                ..Default::default()
            },
        );

        // Sending task note clears only t1's task_note, keeping review_note, step_action, and t2.
        store.clear_after_action("t1", ActionKind::Note, None, None, false);
        assert_eq!(store.task_note("t1"), "");
        assert_eq!(store.review_note("t1", "plan", "r1"), "Needs refactor");
        assert_eq!(store.step_action("t1", "plan", Some("r1")), "Hold on");
        assert_eq!(store.task_note("t2"), "t2 note");

        // List shrink dropping t2 removes only t2 drafts.
        let known = HashSet::from(["t1"]);
        store.prune_to_known_tasks(&known);
        assert_eq!(store.task_note("t2"), "");
        assert_eq!(store.review_note("t1", "plan", "r1"), "Needs refactor");

        // Removing t1 clears remaining drafts and reports no unsent drafts.
        store.remove_task("t1");
        assert!(!store.has_any_draft());
    }

    #[test]
    fn needs_tab_binds_distinct_steps_without_cross_target_collision() {
        let view = make_view(
            "t1",
            "running",
            json!([
                { "id": "r1", "stepId": "plan", "n": 1, "state": "reviewing", "startedAt": 100 },
                { "id": "r2", "stepId": "impl", "n": 1, "state": "reviewing", "startedAt": 110 }
            ]),
            json!([
                { "kind": "review", "stepId": "plan", "roundId": "r1" },
                { "kind": "review", "stepId": "impl", "roundId": "r2" }
            ]),
            false,
        );

        let focused_plan = resolve_active_inputs(&view, Some("plan"), DetailTab::Needs);
        assert!(focused_plan.matches_review("t1", "plan", "r1"));
        assert!(!focused_plan.matches_review("t1", "impl", "r2"));

        let focused_impl = resolve_active_inputs(&view, Some("impl"), DetailTab::Needs);
        assert!(focused_impl.matches_review("t1", "impl", "r2"));
        assert!(!focused_impl.matches_review("t1", "plan", "r1"));
    }

    #[test]
    fn whitespace_only_inputs_do_not_create_unsent_drafts() {
        let view = make_view(
            "t1",
            "running",
            json!([
                { "id": "r1", "stepId": "plan", "n": 1, "state": "reviewing", "startedAt": 100 }
            ]),
            json!([
                { "kind": "review", "stepId": "plan", "roundId": "r1" }
            ]),
            false,
        );
        let mut store = DraftStore::default();
        let active = resolve_active_inputs(&view, Some("plan"), DetailTab::Steps);
        store.flush(
            &active,
            &InputSnapshot {
                review_note: "   \n\t ".into(),
                step_action: "  ".into(),
                task_note: "\n".into(),
                ..Default::default()
            },
        );
        assert!(!store.has_any_draft());
    }

    #[test]
    fn step_attachments_dedupe_cap_and_clear_on_submit() {
        let mut store = DraftStore::default();
        let make = |n: usize| StepAttachmentDraft {
            kind: "file".into(),
            name: format!("doc-{n}.txt"),
            path: format!("/tmp/doc-{n}.txt"),
            mime_type: Some("text/plain".into()),
        };
        store.add_attachments("t1", "plan", vec![make(1), make(1), make(2)]);
        assert_eq!(store.attachments("t1", "plan").len(), 2);
        assert!(store.has_any_draft());

        store.add_attachments("t1", "plan", (3..=12).map(make).collect());
        assert_eq!(store.attachments("t1", "plan").len(), MAX_STEP_ATTACHMENTS);

        store.remove_attachment("t1", "plan", 0);
        assert_eq!(
            store.attachments("t1", "plan").len(),
            MAX_STEP_ATTACHMENTS - 1
        );

        store.clear_after_action(
            "t1",
            ActionKind::TriggerInput,
            Some("plan"),
            Some("r1"),
            false,
        );
        assert!(store.attachments("t1", "plan").is_empty());
        assert!(!store.has_any_draft());
    }
}
