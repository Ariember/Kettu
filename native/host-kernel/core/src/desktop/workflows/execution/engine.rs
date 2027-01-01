//! Core workflow state-machine transitions: step activation, join readiness,
//! lane allocation, pick resolution, agent dispatch planning, circuit breakers,
//! and locked `TaskRecord.workflow` JSON round-tripping.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use crate::desktop::workflows::format::{
    DEFAULT_SEND_BACK_LIMIT, MAX_TASK_STEPS, StepInputConfig, StepTools, Workflow, WorkflowOutcome,
    WorkflowStep, is_local_host_alias,
};
use crate::desktop::workflows::project::slice_utf16;
use crate::desktop::workflows::state::{OPERATION_RESTRICTED, REQUEST_FAILED, StepPick};

use super::policy::{
    TaskPermissionPolicy, build_structured_step_prompt, effective_step_pin, resolve_step_permission,
};
use super::store::{LocalRole, find_local_role, json_non_neg_i64};
use super::{
    AgentDispatch, ExecutionAction, ResolvedRole, StepDeliverable, StepReportInput, TASK_NOTE_CHARS,
};

pub(super) const MAIN_LANE: &str = "main";
const MAX_TASK_NOTES: usize = 50;
const DEFAULT_WORKING_STEPS: usize = 6;

pub(super) enum ReportRejection {
    Validation(String),
    Fatal(&'static str),
}

// ---------------------------------------------------------------------------
// Core transition engine
// ---------------------------------------------------------------------------

pub(super) fn validate_hand_in(
    task: &Map<String, Value>,
    step: &WorkflowStep,
    outcome: Option<&str>,
    deliverables: &mut [StepDeliverable],
) -> Result<WorkflowOutcome, String> {
    let outcome = if let Some(raw_name) = outcome {
        outcome_of(step, raw_name)
            .ok_or_else(|| {
                let valid = step
                    .outcomes
                    .iter()
                    .map(|o| format!("\"{}\"", o.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "Outcome \"{raw_name}\" is not valid for step \"{}\"; expected one of {valid}.",
                    step.name
                )
            })?
            .clone()
    } else if step.outcomes.len() == 1 {
        step.outcomes[0].clone()
    } else {
        return Err(format!(
            "Step \"{}\" requires choosing one of its outcomes.",
            step.name
        ));
    };

    for item in deliverables {
        if let StepDeliverable::File { path, .. } = item {
            *path = task
                .get("projectPath")
                .and_then(Value::as_str)
                .and_then(|root| {
                    super::store::resolve_deliverable(std::path::Path::new(root), path)
                })
                .ok_or_else(|| {
                    "A deliverable must be an existing file in this project.".to_owned()
                })?;
        }
    }
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_step_report(
    task: &mut Map<String, Value>,
    wf: &Workflow,
    step: &WorkflowStep,
    round_id: &str,
    mut input: StepReportInput,
    wf_pins: &BTreeMap<String, StepPick>,
    local_roles: &[LocalRole],
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) -> Result<&'static str, ReportRejection> {
    let outcome = validate_hand_in(
        task,
        step,
        input.outcome.as_deref(),
        &mut input.deliverables,
    )
    .map_err(ReportRejection::Validation)?;
    if step.hand_in == "document" && input.document.is_none() {
        return Err(ReportRejection::Validation(
            "This step must hand in a verified document artifact.".to_owned(),
        ));
    }

    let note = input
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| slice_utf16(s, TASK_NOTE_CHARS));

    if let Some(r) = find_round_mut(task, round_id) {
        r.insert("outcome".into(), Value::String(outcome.name.clone()));
        r.insert("note".into(), note.map_or(Value::Null, Value::String));
        if let Some(doc) = input.document {
            r.insert(
                "document".into(),
                json!({
                    "artifactId": doc.artifact_id,
                    "version": doc.version,
                    "title": doc.title,
                }),
            );
        }
        if !input.deliverables.is_empty() {
            r.insert(
                "deliverables".into(),
                Value::Array(
                    input
                        .deliverables
                        .iter()
                        .map(StepDeliverable::to_json)
                        .collect(),
                ),
            );
        }
        r.insert("asking".into(), Value::Bool(false));
        r.remove("awaitingUser");
        r.remove("question");
    }

    if is_back_arrow(wf, &step.id, &outcome) {
        let key = arrow_key(&step.id, Some(&outcome.name));
        let taken = arrow_count(task, &key);
        let limit = outcome.limit.unwrap_or(wf.send_back_limit) + extra_count(task, &key);
        if taken >= limit {
            let detail = format!(
                "Send-back limit reached ({taken} of {limit}) on outcome \"{}\".",
                outcome.name
            );
            if let Some(r) = find_round_mut(task, round_id) {
                stick_round(r, "send_back_limit", Some(&detail), now_ms);
            }
            task.insert("updatedAt".into(), json!(now_ms));
            update_needing_flag(task);
            return Ok("stuck");
        }
    }

    let next_state = after_report(
        task,
        wf,
        step,
        round_id,
        wf_pins,
        local_roles,
        now_ms,
        actions,
    )
    .map_err(ReportRejection::Fatal)?;
    task.insert("updatedAt".into(), json!(now_ms));
    update_needing_flag(task);
    Ok(next_state)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn after_report(
    task: &mut Map<String, Value>,
    wf: &Workflow,
    step: &WorkflowStep,
    round_id: &str,
    wf_pins: &BTreeMap<String, StepPick>,
    local_roles: &[LocalRole],
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) -> Result<&'static str, &'static str> {
    if step.you_review {
        if let Some(r) = find_round_mut(task, round_id) {
            r.insert("state".into(), Value::String("reviewing".to_owned()));
            r.insert("endedAt".into(), json!(now_ms));
            r.insert("asking".into(), Value::Bool(false));
            r.remove("awaitingUser");
            r.remove("question");
        }
        pump_dispatches(task, wf, wf_pins, local_roles, now_ms, actions)?;
        return Ok("reviewing");
    }
    follow_round(task, wf, round_id, wf_pins, local_roles, now_ms, actions)?;
    Ok("done")
}

fn settle_round(task: &mut Map<String, Value>, round_id: &str, now_ms: i64) {
    let info = find_round(task, round_id).and_then(|r| {
        if round_state(r) == "done" {
            return None;
        }
        let step_id = r.get("stepId").and_then(Value::as_str)?.to_owned();
        let outcome = r
            .get("outcome")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        Some((step_id, outcome))
    });
    let Some((step_id, outcome)) = info else {
        return;
    };
    if let Some(r) = find_round_mut(task, round_id) {
        r.insert("state".into(), Value::String("done".to_owned()));
        if r.get("endedAt").is_none_or(Value::is_null) {
            r.insert("endedAt".into(), json!(now_ms));
        }
        r.insert("stuck".into(), Value::Null);
        r.insert("asking".into(), Value::Bool(false));
        r.remove("awaitingUser");
        r.remove("question");
    }
    let key = arrow_key(&step_id, outcome.as_deref());
    inc_arrow_count(task, &key);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn follow_round(
    task: &mut Map<String, Value>,
    wf: &Workflow,
    round_id: &str,
    wf_pins: &BTreeMap<String, StepPick>,
    local_roles: &[LocalRole],
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) -> Result<(), &'static str> {
    let round_snap = find_round(task, round_id).ok_or(REQUEST_FAILED)?.clone();
    let step_id = round_snap
        .get("stepId")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?
        .to_owned();
    let outcome_name = round_snap
        .get("outcome")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?
        .to_owned();
    let lane = round_snap
        .get("lane")
        .and_then(Value::as_str)
        .unwrap_or(MAIN_LANE)
        .to_owned();
    let note = round_snap.get("note").cloned().unwrap_or(Value::Null);
    let step = step_of(wf, &step_id).ok_or(REQUEST_FAILED)?;
    let outcome = outcome_of(step, &outcome_name)
        .ok_or(REQUEST_FAILED)?
        .clone();

    settle_round(task, round_id, now_ms);

    if let Some(ref end_kind) = outcome.end {
        end_task(task, end_kind, now_ms, actions);
        return Ok(());
    }

    if is_back_arrow(wf, &step_id, &outcome) {
        let target = outcome.to.first().ok_or(REQUEST_FAILED)?.clone();
        let key = arrow_key(&step_id, Some(&outcome.name));
        let count = arrow_count(task, &key);
        let limit = outcome.limit.unwrap_or(wf.send_back_limit) + extra_count(task, &key);
        stop_from(task, wf, &target, Some(round_id), now_ms, actions);
        let sent_back = json!({
            "stepId": step_id,
            "roundId": round_id,
            "outcome": outcome.name,
            "note": note,
            "comments": [],
            "by": if step.by == "you" { "person" } else { "agent" },
            "count": count,
            "limit": limit,
        });
        activate_step(task, &target, &lane, Some(sent_back), None, None, now_ms);
    } else if outcome.to.len() > 1 {
        for target in &outcome.to {
            let lane_idx = task
                .get("lanes")
                .and_then(Value::as_array)
                .map_or(1, Vec::len);
            let child_lane_id = format!("{target}~{lane_idx}");
            if let Some(lanes) = task.get_mut("lanes").and_then(Value::as_array_mut) {
                lanes.push(json!({
                    "id": child_lane_id,
                    "parent": lane,
                    "worktree": Value::Null,
                    "base": Value::Null,
                    "state": "open",
                    "createdAt": now_ms,
                }));
            }
            activate_step(task, target, &child_lane_id, None, None, None, now_ms);
        }
    } else if let Some(target) = outcome.to.first() {
        let mut arrivals = vec![lane];
        if let Some(merge_lanes) = round_snap
            .get("merge")
            .and_then(|m| m.get("lanes"))
            .and_then(Value::as_array)
        {
            for ml in merge_lanes {
                if let Some(s) = ml.as_str()
                    && !arrivals.iter().any(|a| a == s)
                {
                    arrivals.push(s.to_owned());
                }
            }
        }
        if let Some(r) = find_round_mut(task, round_id) {
            r.insert("merge".into(), Value::Null);
        }
        for arrival in arrivals {
            activate_step(task, target, &arrival, None, None, None, now_ms);
        }
    }

    if task_status(task) == "running" {
        advance_and_pump(task, wf, wf_pins, local_roles, now_ms, actions)?;
    }
    Ok(())
}

fn end_task(
    task: &mut Map<String, Value>,
    end_kind: &str,
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) {
    let task_id = task
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Some(rounds) = task.get_mut("rounds").and_then(Value::as_array_mut) {
        for r in rounds.iter_mut() {
            if let Some(robj) = r.as_object_mut()
                && is_live_round_state(round_state(robj))
            {
                stop_round(&task_id, robj, now_ms, actions);
            }
        }
    }
    task.insert("waiting".into(), Value::Array(Vec::new()));
    task.insert("ending".into(), Value::Null);
    settle_tripped_breaker_pause(task, now_ms);
    if let Some(lanes) = task.get_mut("lanes").and_then(Value::as_array_mut) {
        for lane in lanes.iter_mut() {
            if let Some(lobj) = lane.as_object_mut()
                && lobj.get("id").and_then(Value::as_str) != Some(MAIN_LANE)
                && lobj.get("state").and_then(Value::as_str) == Some("open")
            {
                let next = if end_kind == "done" {
                    "merged"
                } else {
                    "abandoned"
                };
                lobj.insert("state".into(), Value::String(next.to_owned()));
            }
        }
    }
    task.insert("status".into(), Value::String(end_kind.to_owned()));
    task.insert("end".into(), Value::String(end_kind.to_owned()));
    task.insert("endedAt".into(), json!(now_ms));
    task.insert("needing".into(), Value::Bool(false));
}

pub(super) fn activate_step(
    task: &mut Map<String, Value>,
    step_id: &str,
    lane: &str,
    sent_back: Option<Value>,
    retry_note: Option<String>,
    user_input: Option<Value>,
    now_ms: i64,
) {
    if let Some(waiting) = task.get_mut("waiting").and_then(Value::as_array_mut) {
        for entry in waiting.iter_mut() {
            if let Some(wobj) = entry.as_object_mut()
                && wobj.get("stepId").and_then(Value::as_str) == Some(step_id)
            {
                if let Some(arr) = wobj.get_mut("arrivals").and_then(Value::as_array_mut)
                    && !arr.iter().any(|v| v.as_str() == Some(lane))
                {
                    arr.push(Value::String(lane.to_owned()));
                }
                if let Some(sb) = sent_back {
                    wobj.insert("sentBack".into(), sb);
                }
                if let Some(rn) = retry_note {
                    wobj.insert("retryNote".into(), Value::String(rn));
                }
                if let Some(ui) = user_input {
                    wobj.insert("userInput".into(), ui);
                }
                return;
            }
        }
        let mut rec = Map::new();
        rec.insert("stepId".into(), Value::String(step_id.to_owned()));
        rec.insert("since".into(), json!(now_ms));
        rec.insert("arrivals".into(), json!([lane]));
        rec.insert("sentBack".into(), sent_back.unwrap_or(Value::Null));
        rec.insert(
            "retryNote".into(),
            retry_note.map_or(Value::Null, Value::String),
        );
        if let Some(ui) = user_input {
            rec.insert("userInput".into(), ui);
        }
        rec.insert("blocked".into(), Value::Null);
        rec.insert("picker".into(), Value::Null);
        waiting.push(Value::Object(rec));
    }
}

pub(super) fn advance_and_pump(
    task: &mut Map<String, Value>,
    wf: &Workflow,
    wf_pins: &BTreeMap<String, StepPick>,
    local_roles: &[LocalRole],
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) -> Result<(), &'static str> {
    advance(task, wf, wf_pins, local_roles, now_ms, actions)?;
    pump_dispatches(task, wf, wf_pins, local_roles, now_ms, actions)
}

fn advance(
    task: &mut Map<String, Value>,
    wf: &Workflow,
    wf_pins: &BTreeMap<String, StepPick>,
    local_roles: &[LocalRole],
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) -> Result<(), &'static str> {
    if task_status(task) != "running" || is_breaker_tripped(task) {
        return Ok(());
    }
    if check_duration_breaker(task, now_ms, actions) {
        return Ok(());
    }

    let task_pins = extract_task_pins(task);
    let ignored_wf_pins = extract_ignored_wf_pins(task);
    let snapshot: Vec<Value> = task
        .get("waiting")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    for entry in snapshot {
        let Some(wobj) = entry.as_object() else {
            continue;
        };
        let Some(step_id) = wobj.get("stepId").and_then(Value::as_str) else {
            continue;
        };
        if !join_ready(task, wf, step_id) {
            continue;
        }
        let Some(step) = step_of(wf, step_id) else {
            remove_waiting(task, step_id);
            continue;
        };
        if check_round_breaker(task, now_ms, actions) {
            break;
        }

        let arrivals: Vec<String> = wobj
            .get("arrivals")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_else(|| vec![MAIN_LANE.to_owned()]);
        let lane = lane_of_join(task, &arrivals);
        let merging: Vec<String> = arrivals.into_iter().filter(|a| a != &lane).collect();
        let sent_back = wobj.get("sentBack").filter(|v| !v.is_null()).cloned();
        let retry_note = wobj
            .get("retryNote")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let user_input = wobj.get("userInput").filter(|v| !v.is_null()).cloned();
        let merge_val = (!merging.is_empty())
            .then(|| json!({ "lanes": merging, "conflicts": [], "error": Value::Null }));

        let round_id = new_round_id(task)?;
        let round_n = next_step_round_n(task, step_id);
        let mut round = make_base_round(
            &round_id, step_id, round_n, &lane, sent_back, retry_note, user_input, merge_val,
            now_ms,
        );

        if step.by == "you" {
            round.insert("state".into(), Value::String("person".to_owned()));
            round.insert("by".into(), Value::Null);
            round.insert("pickedBy".into(), json!({ "kind": "person" }));
            if let Some(rounds) = task.get_mut("rounds").and_then(Value::as_array_mut) {
                rounds.push(Value::Object(round));
            }
            remove_waiting(task, step_id);
            continue;
        }

        let (pick, picked_by) = resolve_pick_for_step(
            task,
            wf,
            step,
            &task_pins,
            wf_pins,
            &ignored_wf_pins,
            local_roles,
        );

        let resume_session = find_last_round_matching(task, step_id, |r| {
            round_state(r) == "done"
                && r.get("lane").and_then(Value::as_str) == Some(lane.as_str())
                && r.get("sessionId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                && r.get("by")
                    .and_then(|b| b.get("agentId"))
                    .and_then(Value::as_str)
                    == Some(pick.agent_id.as_str())
                && r.get("by")
                    .and_then(|b| b.get("model"))
                    .and_then(Value::as_str)
                    == pick.model.as_deref()
                && r.get("by")
                    .and_then(|b| b.get("effort"))
                    .and_then(Value::as_str)
                    == pick.effort.as_deref()
        })
        .and_then(|r| r.get("sessionId").and_then(Value::as_str))
        .map(ToOwned::to_owned);

        round.insert("state".into(), Value::String("queued".to_owned()));
        round.insert("by".into(), pick.to_json());
        round.insert("pickedBy".into(), picked_by);
        round.insert(
            "sessionId".into(),
            resume_session.map_or(Value::Null, Value::String),
        );
        if let Some(rounds) = task.get_mut("rounds").and_then(Value::as_array_mut) {
            rounds.push(Value::Object(round));
        }
        remove_waiting(task, step_id);
    }

    update_needing_flag(task);
    Ok(())
}

pub(super) fn pump_dispatches(
    task: &mut Map<String, Value>,
    wf: &Workflow,
    wf_pins: &BTreeMap<String, StepPick>,
    local_roles: &[LocalRole],
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) -> Result<(), &'static str> {
    if task_status(task) != "running" || is_breaker_tripped(task) {
        return Ok(());
    }
    if check_duration_breaker(task, now_ms, actions) {
        return Ok(());
    }
    let parallel_cap = wf
        .parallel
        .unwrap_or(MAX_TASK_STEPS)
        .clamp(1, DEFAULT_WORKING_STEPS as i64) as usize;

    let mut active_count = 0usize;
    let mut queued_indices = Vec::new();
    if let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
        for (idx, r) in rounds.iter().enumerate() {
            let Some(robj) = r.as_object() else {
                continue;
            };
            if robj.get("pausedByCircuitBreaker").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let st = round_state(robj);
            if matches!(st, "starting" | "working" | "picking")
                && robj.get("awaitingUser").and_then(Value::as_bool) != Some(true)
                && robj.get("question").is_none_or(Value::is_null)
            {
                active_count += 1;
            } else if st == "queued" {
                let queued_at = robj.get("queuedAt").and_then(json_non_neg_i64).unwrap_or(0);
                queued_indices.push((queued_at, idx));
            }
        }
    }
    queued_indices.sort_by_key(|(at, idx)| (*at, *idx));

    let task_id = task
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let project_path = task
        .get("projectPath")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let task_policy = task
        .get("permission")
        .and_then(TaskPermissionPolicy::from_json);
    let task_pins = extract_task_pins(task);
    let ignored_wf_pins = extract_ignored_wf_pins(task);

    for (_, idx) in queued_indices {
        if active_count >= parallel_cap {
            break;
        }
        let Some(robj) = task
            .get("rounds")
            .and_then(Value::as_array)
            .and_then(|a| a.get(idx))
            .and_then(Value::as_object)
            .cloned()
        else {
            continue;
        };
        let step_id = robj
            .get("stepId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let Some(step) = step_of(wf, &step_id) else {
            continue;
        };
        let Some(pick_val) = robj.get("by").and_then(StepPick::from_stored_json) else {
            continue;
        };

        let pin_perm_override = effective_step_pin(&step_id, &task_pins, wf_pins, &ignored_wf_pins)
            .and_then(|(p, _)| p.permission_mode.as_ref().and_then(|opt| opt.as_deref()));
        let resolved_perm = resolve_step_permission(
            task_policy.as_ref(),
            pin_perm_override,
            step.permission.as_deref(),
            &pick_val.agent_id,
            true,
        );

        let role_obj = step
            .role
            .as_deref()
            .and_then(|r| find_local_role(r, local_roles));
        let resume_session_id = robj
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let is_followup = resume_session_id.as_deref().is_some_and(|sid| {
            let rid = robj.get("id").and_then(Value::as_str).unwrap_or("");
            task.get("rounds")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter().any(|other| {
                        other.get("id").and_then(Value::as_str) != Some(rid)
                            && other.get("sessionId").and_then(Value::as_str) == Some(sid)
                    })
                })
        });
        let prompt = build_structured_step_prompt(
            task,
            wf,
            step,
            &robj,
            &project_path,
            role_obj,
            is_followup,
        );
        let round_id = robj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let round_n = robj.get("n").and_then(Value::as_u64).unwrap_or(1) as u32;

        if let Some(target_round) = task
            .get_mut("rounds")
            .and_then(Value::as_array_mut)
            .and_then(|a| a.get_mut(idx))
            .and_then(Value::as_object_mut)
        {
            target_round.insert("state".into(), Value::String("starting".to_owned()));
            target_round.insert("structuredReport".into(), Value::Bool(true));
        }

        let mut required_mcp = step.tools.mcp.clone();
        let mut required_skills = step.tools.skills.clone();
        if let Some(r) = role_obj {
            for m in &r.mcp {
                if !required_mcp.contains(m) {
                    required_mcp.push(m.clone());
                }
            }
            for s in &r.skills {
                if !required_skills.contains(s) {
                    required_skills.push(s.clone());
                }
            }
        }

        actions.push(ExecutionAction::DispatchAgent(AgentDispatch {
            task_id: task_id.clone(),
            round_id,
            step_id: step.id.clone(),
            step_name: step.name.clone(),
            round_n,
            agent_id: pick_val.agent_id,
            model: pick_val.model,
            effort: pick_val.effort,
            mode: resolved_perm.mode,
            permission_level: resolved_perm.permission_level,
            full_access: resolved_perm.full_access,
            read_only: resolved_perm.read_only,
            cwd: PathBuf::from(&project_path),
            resume_session_id,
            is_followup,
            prompt,
            role: role_obj.map(|r| ResolvedRole {
                ref_name: r.ref_name.clone(),
                title: r.title.clone(),
                instructions: r.instructions.clone(),
            }),
            required_mcp,
            required_skills,
            structured_report: true,
            interactive: step.mode == "collab" || step.interactive,
        }));
        active_count += 1;
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Graph, lane, circuit breaker & pick helpers
// ---------------------------------------------------------------------------

pub(super) fn step_of<'a>(wf: &'a Workflow, step_id: &str) -> Option<&'a WorkflowStep> {
    wf.steps.iter().find(|s| s.id == step_id)
}

fn step_index(wf: &Workflow, step_id: &str) -> Option<usize> {
    wf.steps.iter().position(|s| s.id == step_id)
}

pub(super) fn outcome_of<'a>(step: &'a WorkflowStep, name: &str) -> Option<&'a WorkflowOutcome> {
    let key = name.trim();
    step.outcomes
        .iter()
        .find(|o| o.name.eq_ignore_ascii_case(key))
}

fn is_back_arrow(wf: &Workflow, from_step: &str, outcome: &WorkflowOutcome) -> bool {
    let Some(at) = step_index(wf, from_step) else {
        return false;
    };
    outcome
        .to
        .iter()
        .any(|t| step_index(wf, t).is_some_and(|idx| idx <= at))
}

fn forward_reach(wf: &Workflow, from_step: &str) -> HashSet<String> {
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(from_step.to_owned());
    while let Some(id) = queue.pop_front() {
        let Some(at) = step_index(wf, &id) else {
            continue;
        };
        if let Some(step) = step_of(wf, &id) {
            for outcome in &step.outcomes {
                for target in &outcome.to {
                    if step_index(wf, target).is_some_and(|idx| idx > at)
                        && seen.insert(target.clone())
                    {
                        queue.push_back(target.clone());
                    }
                }
            }
        }
    }
    seen
}

fn join_ready(task: &Map<String, Value>, wf: &Workflow, step_id: &str) -> bool {
    if let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
        for r in rounds {
            let Some(robj) = r.as_object() else {
                continue;
            };
            if !is_live_round_state(round_state(robj)) {
                continue;
            }
            if let Some(rsid) = robj.get("stepId").and_then(Value::as_str)
                && (rsid == step_id || forward_reach(wf, rsid).contains(step_id))
            {
                return false;
            }
        }
    }
    if let Some(waiting) = task.get("waiting").and_then(Value::as_array) {
        for w in waiting {
            if let Some(wsid) = w.get("stepId").and_then(Value::as_str)
                && wsid != step_id
                && forward_reach(wf, wsid).contains(step_id)
            {
                return false;
            }
        }
    }
    true
}

fn lane_of_join(task: &Map<String, Value>, arrivals: &[String]) -> String {
    if arrivals.len() <= 1 {
        return arrivals
            .first()
            .cloned()
            .unwrap_or_else(|| MAIN_LANE.to_owned());
    }
    let chain = |start: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = Some(start.to_owned());
        while let Some(id) = cur {
            out.push(id.clone());
            cur = task
                .get("lanes")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|l| l.get("id").and_then(Value::as_str) == Some(id.as_str()))
                })
                .and_then(|l| l.get("parent"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
        }
        out
    };
    let chains: Vec<Vec<String>> = arrivals.iter().map(|a| chain(a)).collect();
    chains[0]
        .iter()
        .find(|id| chains[1..].iter().all(|c| c.contains(*id)))
        .cloned()
        .unwrap_or_else(|| MAIN_LANE.to_owned())
}

pub(super) fn stop_from(
    task: &mut Map<String, Value>,
    wf: &Workflow,
    target: &str,
    except_round: Option<&str>,
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) {
    let mut reached = forward_reach(wf, target);
    reached.insert(target.to_owned());
    let task_id = task
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    if let Some(rounds) = task.get_mut("rounds").and_then(Value::as_array_mut) {
        for r in rounds.iter_mut() {
            let Some(robj) = r.as_object_mut() else {
                continue;
            };
            let rid = robj.get("id").and_then(Value::as_str);
            let sid = robj.get("stepId").and_then(Value::as_str).unwrap_or("");
            if except_round.is_some() && rid == except_round {
                continue;
            }
            if is_live_round_state(round_state(robj)) && reached.contains(sid) {
                stop_round(&task_id, robj, now_ms, actions);
            }
        }
    }
    if let Some(waiting) = task.get_mut("waiting").and_then(Value::as_array_mut) {
        waiting.retain(|w| {
            let sid = w.get("stepId").and_then(Value::as_str).unwrap_or("");
            !reached.contains(sid)
        });
    }
    if let Some(ahead) = task.get_mut("ahead").and_then(Value::as_object_mut) {
        for sid in &reached {
            ahead.remove(sid);
        }
    }
}

pub(super) fn stop_round(
    task_id: &str,
    round: &mut Map<String, Value>,
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) {
    let state = round_state(round).to_owned();
    round.insert("state".into(), Value::String("stopped".to_owned()));
    if round.get("endedAt").is_none_or(Value::is_null) {
        round.insert("endedAt".into(), json!(now_ms));
    }
    round.insert("stuck".into(), Value::Null);
    round.insert("asking".into(), Value::Bool(false));
    round.remove("awaitingUser");
    round.remove("question");
    round.remove("pausedByCircuitBreaker");

    if matches!(state.as_str(), "starting" | "working" | "picking")
        && let (Some(rid), Some(sid)) = (
            round.get("id").and_then(Value::as_str),
            round.get("sessionId").and_then(Value::as_str),
        )
    {
        actions.push(ExecutionAction::CancelSession {
            task_id: task_id.to_owned(),
            round_id: rid.to_owned(),
            session_id: sid.to_owned(),
        });
    }
}

pub(super) fn stick_round(
    round: &mut Map<String, Value>,
    reason: &str,
    detail: Option<&str>,
    now_ms: i64,
) {
    let bounded = detail.map(|d| slice_utf16(d, 2_000));
    round.insert("state".into(), Value::String("stuck".to_owned()));
    if round.get("endedAt").is_none_or(Value::is_null) {
        round.insert("endedAt".into(), json!(now_ms));
    }
    round.insert(
        "stuck".into(),
        json!({ "reason": reason, "detail": bounded }),
    );
    round.insert("asking".into(), Value::Bool(false));
    round.remove("awaitingUser");
    round.remove("question");
}

fn resolve_pick_for_step(
    task: &Map<String, Value>,
    wf: &Workflow,
    step: &WorkflowStep,
    task_pins: &BTreeMap<String, StepPick>,
    wf_pins: &BTreeMap<String, StepPick>,
    ignored_wf_pins: &[String],
    local_roles: &[LocalRole],
) -> (StepPick, Value) {
    if let Some((pin, kind)) = effective_step_pin(&step.id, task_pins, wf_pins, ignored_wf_pins) {
        return (pin.clone(), json!({ "kind": kind }));
    }
    if let Some(sm) = task.get("stepModel").and_then(Value::as_object)
        && sm.get("mode").and_then(Value::as_str) == Some("locked")
        && let Some(pick) = sm.get("pick").and_then(StepPick::from_stored_json)
    {
        return (pick, json!({ "kind": "default_pinned" }));
    }
    if let Some(prev) = find_last_round_matching(task, &step.id, |r| {
        r.get("by").is_some_and(|v| !v.is_null())
    }) && let Some(prev_pick) = prev.get("by").and_then(StepPick::from_stored_json)
        && let Some(prev_id) = prev.get("id").and_then(Value::as_str)
    {
        return (prev_pick, json!({ "kind": "previous", "roundId": prev_id }));
    }

    if let Some(role_ref) = step.role.as_deref()
        && let Some(role) = find_local_role(role_ref, local_roles)
        && let Some(ref suggested_agent) = role.agent
        && is_agent_id(suggested_agent)
        && suggested_agent != "fake-agent"
        && harness_of(suggested_agent) != "external"
    {
        let pick = StepPick {
            agent_id: suggested_agent.clone(),
            model: role.model.clone(),
            effort: role.effort.clone(),
            fast: None,
            service_tier: None,
            host: None,
            project: None,
            permission_mode: None,
        };
        let kind = if step_index(wf, &step.id) == Some(0) {
            "first"
        } else {
            "default_session"
        };
        return (pick, json!({ "kind": kind }));
    }

    let fallback_pick = task
        .get("origin")
        .and_then(StepPick::from_stored_json)
        .unwrap_or_else(|| first_pick_from_task(task));

    let shared_review_allowed = task
        .get("allowSharedReviewSteps")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(step.id.as_str())));

    if !step.review_of.is_empty()
        && !shared_review_allowed
        && let Some(pool) = task.get("autoPool").and_then(Value::as_array)
    {
        let reviewed_pairs: Vec<(String, Option<String>)> = step
            .review_of
            .iter()
            .filter_map(|rsid| {
                let r = find_last_round_matching(task, rsid, |r| {
                    r.get("by").is_some_and(|v| !v.is_null())
                })?;
                let by = r.get("by")?.as_object()?;
                let aid = by.get("agentId")?.as_str()?.to_owned();
                let model = by
                    .get("model")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                Some((aid, model))
            })
            .collect();
        let collides = reviewed_pairs
            .iter()
            .any(|(a, m)| *a == fallback_pick.agent_id && *m == fallback_pick.model);
        if collides {
            for cand in pool {
                if let (Some(aid), Some(model)) = (
                    cand.get("agentId").and_then(Value::as_str),
                    cand.get("model").and_then(Value::as_str),
                ) && is_agent_id(aid)
                    && harness_of(aid) != "external"
                    && aid != "fake-agent"
                    && !reviewed_pairs
                        .iter()
                        .any(|(ra, rm)| ra == aid && rm.as_deref() == Some(model))
                {
                    return (
                        StepPick {
                            agent_id: aid.to_owned(),
                            model: Some(model.to_owned()),
                            effort: fallback_pick.effort.clone(),
                            fast: None,
                            service_tier: None,
                            host: None,
                            project: None,
                            permission_mode: None,
                        },
                        json!({ "kind": "default_session" }),
                    );
                }
            }
        }
    }

    let kind = if step_index(wf, &step.id) == Some(0) {
        "first"
    } else {
        "default_session"
    };
    (fallback_pick, json!({ "kind": kind }))
}

pub(super) fn first_pick_from_task(task: &Map<String, Value>) -> StepPick {
    let first = task.get("first").and_then(Value::as_object);
    let agent_id = first
        .and_then(|f| f.get("agentId"))
        .and_then(Value::as_str)
        .unwrap_or("codex")
        .to_owned();
    let opts = first
        .and_then(|f| f.get("options"))
        .and_then(Value::as_object);
    let model = opts
        .and_then(|o| o.get("model"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let effort = opts
        .and_then(|o| o.get("effort").or_else(|| o.get("reasoning_effort")))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    StepPick {
        agent_id,
        model,
        effort,
        fast: None,
        service_tier: None,
        host: None,
        project: None,
        permission_mode: None,
    }
}

// ---------------------------------------------------------------------------
// Circuit breaker accounting (matching src/agent-host/workflow/breaker.ts)
// ---------------------------------------------------------------------------

pub(super) fn is_breaker_tripped(task: &Map<String, Value>) -> bool {
    task.get("circuitBreaker")
        .and_then(|cb| cb.get("tripped"))
        .is_some_and(|t| !t.is_null())
}

pub(super) fn count_breaker_rounds(task: &Map<String, Value>) -> (usize, usize, usize) {
    let mut effective = 0usize;
    let mut stopped = 0usize;
    if let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
        for r in rounds {
            if r.get("state").and_then(Value::as_str) == Some("stopped") {
                if r.get("startedAt").is_some_and(|v| !v.is_null())
                    || r.get("outcome").is_some_and(|v| !v.is_null())
                {
                    stopped += 1;
                }
            } else {
                effective += 1;
            }
        }
    }
    (effective + stopped, effective, stopped)
}

pub(super) fn active_elapsed_ms(task: &Map<String, Value>, now_ms: i64) -> i64 {
    let created = task
        .get("createdAt")
        .and_then(json_non_neg_i64)
        .unwrap_or(now_ms);
    let cb = task.get("circuitBreaker").and_then(Value::as_object);
    let paused = cb
        .and_then(|c| c.get("pausedMs"))
        .and_then(json_non_neg_i64)
        .unwrap_or(0);
    let end = cb
        .and_then(|c| c.get("tripped"))
        .and_then(|t| t.get("at"))
        .and_then(json_non_neg_i64)
        .or_else(|| task.get("endedAt").and_then(json_non_neg_i64))
        .unwrap_or(now_ms);
    (end - created - paused).max(0)
}

pub(super) fn check_duration_breaker(
    task: &mut Map<String, Value>,
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) -> bool {
    let Some(limit_min) = task.get("circuitBreaker").and_then(|cb| {
        if cb.get("tripped").is_some_and(|t| !t.is_null()) {
            return None;
        }
        cb.get("maxDurationMinutes").and_then(Value::as_i64)
    }) else {
        return false;
    };
    let elapsed = active_elapsed_ms(task, now_ms);
    if elapsed < limit_min.saturating_mul(60_000) {
        return false;
    }
    trip_breaker(task, "max_duration", now_ms, elapsed, limit_min, actions);
    true
}

fn check_round_breaker(
    task: &mut Map<String, Value>,
    now_ms: i64,
    actions: &mut Vec<ExecutionAction>,
) -> bool {
    let Some(limit_rounds) = task.get("circuitBreaker").and_then(|cb| {
        if cb.get("tripped").is_some_and(|t| !t.is_null()) {
            return None;
        }
        cb.get("maxRounds").and_then(Value::as_i64)
    }) else {
        return false;
    };
    let (counted, _, _) = count_breaker_rounds(task);
    if (counted as i64) < limit_rounds {
        return false;
    }
    let elapsed = active_elapsed_ms(task, now_ms);
    trip_breaker(task, "max_rounds", now_ms, elapsed, limit_rounds, actions);
    true
}

fn trip_breaker(
    task: &mut Map<String, Value>,
    kind: &str,
    now_ms: i64,
    elapsed_ms: i64,
    limit: i64,
    actions: &mut Vec<ExecutionAction>,
) {
    let (counted, effective, stopped) = count_breaker_rounds(task);
    if let Some(cb) = task
        .get_mut("circuitBreaker")
        .and_then(Value::as_object_mut)
    {
        cb.insert(
            "tripped".into(),
            json!({
                "kind": kind,
                "at": now_ms,
                "rounds": counted,
                "effectiveRounds": effective,
                "stoppedRounds": stopped,
                "elapsedMs": elapsed_ms,
                "limit": limit,
            }),
        );
    }
    let task_id = task
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Some(rounds) = task.get_mut("rounds").and_then(Value::as_array_mut) {
        for r in rounds.iter_mut() {
            let Some(robj) = r.as_object_mut() else {
                continue;
            };
            if matches!(round_state(robj), "starting" | "working" | "picking") {
                robj.insert("pausedByCircuitBreaker".into(), Value::Bool(true));
                robj.insert("reminded".into(), Value::Bool(false));
                robj.insert("asking".into(), Value::Bool(false));
                robj.remove("awaitingUser");
                if let (Some(rid), Some(sid)) = (
                    robj.get("id").and_then(Value::as_str),
                    robj.get("sessionId").and_then(Value::as_str),
                ) {
                    actions.push(ExecutionAction::CancelSession {
                        task_id: task_id.clone(),
                        round_id: rid.to_owned(),
                        session_id: sid.to_owned(),
                    });
                }
            }
        }
    }
    update_needing_flag(task);
}

pub(super) fn settle_tripped_breaker_pause(task: &mut Map<String, Value>, now_ms: i64) {
    if let Some(cb) = task
        .get_mut("circuitBreaker")
        .and_then(Value::as_object_mut)
        && let Some(tripped_at) = cb
            .get("tripped")
            .and_then(|t| t.get("at"))
            .and_then(json_non_neg_i64)
    {
        let prev = cb.get("pausedMs").and_then(json_non_neg_i64).unwrap_or(0);
        cb.insert(
            "pausedMs".into(),
            json!(prev + (now_ms - tripped_at).max(0)),
        );
        cb.insert("tripped".into(), Value::Null);
    }
}

pub(super) fn reopen_ended_task(task: &mut Map<String, Value>, now_ms: i64) {
    let ended_at = task
        .get("endedAt")
        .and_then(json_non_neg_i64)
        .or_else(|| task.get("updatedAt").and_then(json_non_neg_i64))
        .unwrap_or(now_ms);
    if let Some(cb) = task
        .get_mut("circuitBreaker")
        .and_then(Value::as_object_mut)
    {
        let prev = cb.get("pausedMs").and_then(json_non_neg_i64).unwrap_or(0);
        cb.insert("pausedMs".into(), json!(prev + (now_ms - ended_at).max(0)));
    }
    task.insert("status".into(), Value::String("running".to_owned()));
    task.insert("end".into(), Value::Null);
    task.insert("endedAt".into(), Value::Null);
    task.insert("ending".into(), Value::Null);
    if let Some(rounds) = task.get_mut("rounds").and_then(Value::as_array_mut) {
        for r in rounds.iter_mut() {
            if let Some(robj) = r.as_object_mut() {
                robj.remove("pausedByCircuitBreaker");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Locked workflow JSON conversion & record helpers
// ---------------------------------------------------------------------------

pub(super) fn workflow_to_task_json(wf: &Workflow) -> Value {
    let mut obj = Map::new();
    obj.insert("format".into(), json!(wf.format));
    obj.insert("name".into(), Value::String(wf.name.clone()));
    if let Some(ref sn) = wf.short_name {
        obj.insert("shortName".into(), Value::String(sn.clone()));
    }
    obj.insert("description".into(), Value::String(wf.description.clone()));
    if let Some(ref when) = wf.when {
        obj.insert("when".into(), Value::String(when.clone()));
    }
    obj.insert("locales".into(), json!({}));
    obj.insert("sendBackLimit".into(), json!(wf.send_back_limit));
    if let Some(p) = wf.parallel {
        obj.insert("parallel".into(), json!(p));
    }
    if let Some(mr) = wf.max_rounds {
        obj.insert("maxRounds".into(), json!(mr));
    }
    if let Some(md) = wf.max_duration_minutes {
        obj.insert("maxDurationMinutes".into(), json!(md));
    }
    let steps: Vec<Value> = wf
        .steps
        .iter()
        .map(|s| {
            let mut sobj = Map::new();
            sobj.insert("id".into(), Value::String(s.id.clone()));
            sobj.insert("name".into(), Value::String(s.name.clone()));
            if let Some(ref pfx) = s.prefix {
                sobj.insert("prefix".into(), Value::String(pfx.clone()));
            }
            sobj.insert("mode".into(), Value::String(s.mode.clone()));
            sobj.insert("output".into(), Value::String(s.output.clone()));
            sobj.insert("prompt".into(), Value::String(s.prompt.clone()));
            if let Some(ref inp) = s.input {
                let mut iobj = Map::new();
                if let Some(ref ph) = inp.placeholder {
                    iobj.insert("placeholder".into(), Value::String(ph.clone()));
                }
                if let Some(aa) = inp.allow_attachments {
                    iobj.insert("allowAttachments".into(), Value::Bool(aa));
                }
                if let Some(req) = inp.required {
                    iobj.insert("required".into(), Value::Bool(req));
                }
                if let Some(ref choices) = inp.choices {
                    iobj.insert("choices".into(), json!(choices));
                }
                sobj.insert("input".into(), Value::Object(iobj));
            }
            sobj.insert("by".into(), Value::String(s.by.clone()));
            sobj.insert("handIn".into(), Value::String(s.hand_in.clone()));
            sobj.insert("youReview".into(), Value::Bool(s.you_review));
            if s.interactive {
                sobj.insert("interactive".into(), Value::Bool(true));
            }
            sobj.insert(
                "hint".into(),
                s.hint
                    .as_ref()
                    .map_or(Value::Null, |h| Value::String(h.clone())),
            );
            sobj.insert("reviewOf".into(), json!(s.review_of));
            sobj.insert(
                "tools".into(),
                json!({ "mcp": s.tools.mcp, "skills": s.tools.skills }),
            );
            if let Some(ref role) = s.role {
                sobj.insert("role".into(), Value::String(role.clone()));
            }
            if let Some(ref host) = s.host {
                sobj.insert("host".into(), Value::String(host.clone()));
            }
            if let Some(ref project) = s.project {
                sobj.insert("project".into(), Value::String(project.clone()));
            }
            if let Some(ref perm) = s.permission {
                sobj.insert("permission".into(), Value::String(perm.clone()));
            }
            if !s.allowed_paths.is_empty() {
                sobj.insert("allowedPaths".into(), json!(s.allowed_paths));
            }
            let outcomes: Vec<Value> = s
                .outcomes
                .iter()
                .map(|o| {
                    json!({
                        "name": o.name,
                        "to": o.to,
                        "end": o.end,
                        "limit": o.limit,
                    })
                })
                .collect();
            sobj.insert("outcomes".into(), Value::Array(outcomes));
            Value::Object(sobj)
        })
        .collect();
    obj.insert("steps".into(), Value::Array(steps));
    Value::Object(obj)
}

fn str_list(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn workflow_from_task_json(task: &Map<String, Value>) -> Result<Workflow, &'static str> {
    let wf = task
        .get("workflow")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    let raw_steps = wf
        .get("steps")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    let mut steps = Vec::with_capacity(raw_steps.len());
    for raw_step in raw_steps {
        let s = raw_step.as_object().ok_or(REQUEST_FAILED)?;
        let by = s
            .get("by")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?
            .to_owned();
        let hand_in = s
            .get("handIn")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?
            .to_owned();
        let you_review = s
            .get("youReview")
            .and_then(Value::as_bool)
            .ok_or(REQUEST_FAILED)?;
        let interactive = s
            .get("interactive")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mode = s
            .get("mode")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                if by == "you" {
                    "input".to_owned()
                } else if you_review {
                    "review".to_owned()
                } else if interactive {
                    "collab".to_owned()
                } else {
                    "auto".to_owned()
                }
            });
        let output = s
            .get("output")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                if hand_in == "document" {
                    "document".to_owned()
                } else {
                    "note".to_owned()
                }
            });
        let input = s
            .get("input")
            .and_then(Value::as_object)
            .map(|iobj| StepInputConfig {
                placeholder: iobj
                    .get("placeholder")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                allow_attachments: iobj.get("allowAttachments").and_then(Value::as_bool),
                required: iobj.get("required").and_then(Value::as_bool),
                choices: iobj.get("choices").map(|v| str_list(Some(v))),
            });
        let mut outcomes = Vec::new();
        for ro in s
            .get("outcomes")
            .and_then(Value::as_array)
            .ok_or(REQUEST_FAILED)?
        {
            let o = ro.as_object().ok_or(REQUEST_FAILED)?;
            outcomes.push(WorkflowOutcome {
                name: o
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or(REQUEST_FAILED)?
                    .to_owned(),
                to: str_list(o.get("to")),
                end: o.get("end").and_then(Value::as_str).map(ToOwned::to_owned),
                limit: o.get("limit").and_then(Value::as_i64),
            });
        }
        let tools_obj = s.get("tools").and_then(Value::as_object);
        steps.push(WorkflowStep {
            id: s
                .get("id")
                .and_then(Value::as_str)
                .ok_or(REQUEST_FAILED)?
                .to_owned(),
            name: s
                .get("name")
                .and_then(Value::as_str)
                .ok_or(REQUEST_FAILED)?
                .to_owned(),
            prefix: s
                .get("prefix")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            mode,
            output,
            prompt: s
                .get("prompt")
                .and_then(Value::as_str)
                .ok_or(REQUEST_FAILED)?
                .to_owned(),
            input,
            by,
            hand_in,
            outcomes,
            you_review,
            interactive,
            hint: s.get("hint").and_then(Value::as_str).map(ToOwned::to_owned),
            review_of: str_list(s.get("reviewOf")),
            tools: StepTools {
                mcp: str_list(tools_obj.and_then(|t| t.get("mcp"))),
                skills: str_list(tools_obj.and_then(|t| t.get("skills"))),
            },
            role: s.get("role").and_then(Value::as_str).map(ToOwned::to_owned),
            host: s.get("host").and_then(Value::as_str).map(ToOwned::to_owned),
            project: s
                .get("project")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            permission: s
                .get("permission")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            allowed_paths: str_list(s.get("allowedPaths")),
        });
    }
    if steps.is_empty() {
        return Err(REQUEST_FAILED);
    }
    Ok(Workflow {
        format: wf.get("format").and_then(Value::as_i64).unwrap_or(2),
        name: wf
            .get("name")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?
            .to_owned(),
        short_name: wf
            .get("shortName")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        description: wf
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        when: wf
            .get("when")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        send_back_limit: wf
            .get("sendBackLimit")
            .and_then(Value::as_i64)
            .unwrap_or(DEFAULT_SEND_BACK_LIMIT),
        parallel: wf.get("parallel").and_then(Value::as_i64),
        max_rounds: wf.get("maxRounds").and_then(Value::as_i64),
        max_duration_minutes: wf.get("maxDurationMinutes").and_then(Value::as_i64),
        steps,
    })
}

pub(super) fn ensure_task_supported_locally(task: &Map<String, Value>) -> Result<(), &'static str> {
    ensure_task_supported_locally_with(task, false, false)
}

pub(super) fn ensure_task_supported_locally_with(
    task: &Map<String, Value>,
    allow_remote_host: bool,
    allow_limited: bool,
) -> Result<(), &'static str> {
    if task
        .get("pendingRemoteStops")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return Err(OPERATION_RESTRICTED);
    }
    if task.get("ending").is_some_and(|v| !v.is_null()) {
        return Err(OPERATION_RESTRICTED);
    }
    if task
        .get("rounds")
        .and_then(Value::as_array)
        .is_some_and(|rounds| {
            rounds.iter().any(|r| {
                let state = r.get("state").and_then(Value::as_str).unwrap_or("");
                (!allow_remote_host
                    && is_live_round_state(state)
                    && r.get("hostId")
                        .and_then(Value::as_str)
                        .is_some_and(|h| !h.is_empty()))
                    || state == "picking"
                    || (!allow_limited && r.get("limited").is_some_and(|v| !v.is_null()))
            })
        })
    {
        return Err(OPERATION_RESTRICTED);
    }
    if task
        .get("waiting")
        .and_then(Value::as_array)
        .is_some_and(|waiting| {
            waiting
                .iter()
                .any(|w| w.get("picker").is_some_and(|p| !p.is_null()))
        })
    {
        return Err(OPERATION_RESTRICTED);
    }
    if has_active_worktree(task) {
        return Err(OPERATION_RESTRICTED);
    }
    let task_pins_obj = task.get("pins").and_then(Value::as_object);
    if let Some(pins) = task_pins_obj {
        for pin in pins.values() {
            if !allow_remote_host && !is_local_host_alias(pin.get("host").and_then(Value::as_str)) {
                return Err(OPERATION_RESTRICTED);
            }
            if pin
                .get("project")
                .and_then(Value::as_str)
                .is_some_and(|p| !p.trim().is_empty())
            {
                return Err(OPERATION_RESTRICTED);
            }
        }
    }
    if let Some(steps) = task
        .get("workflow")
        .and_then(|w| w.get("steps"))
        .and_then(Value::as_array)
    {
        for s in steps {
            if s.get("allowedPaths")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                return Err(OPERATION_RESTRICTED);
            }
            let step_id = s.get("id").and_then(Value::as_str).unwrap_or("");
            let pinned_local = task_pins_obj
                .and_then(|pins| pins.get(step_id))
                .is_some_and(|pin| is_local_host_alias(pin.get("host").and_then(Value::as_str)));
            if !allow_remote_host
                && !pinned_local
                && !is_local_host_alias(s.get("host").and_then(Value::as_str))
            {
                return Err(OPERATION_RESTRICTED);
            }
            if s.get("project")
                .and_then(Value::as_str)
                .is_some_and(|p| !p.trim().is_empty())
            {
                return Err(OPERATION_RESTRICTED);
            }
        }
    }
    Ok(())
}

pub(super) fn ensure_wf_pins_supported_locally(
    task: &Map<String, Value>,
    wf_pins: &BTreeMap<String, StepPick>,
) -> Result<(), &'static str> {
    ensure_wf_pins_supported_locally_with(task, wf_pins, false)
}

pub(super) fn ensure_wf_pins_supported_locally_with(
    task: &Map<String, Value>,
    wf_pins: &BTreeMap<String, StepPick>,
    allow_remote_host: bool,
) -> Result<(), &'static str> {
    if wf_pins.is_empty() {
        return Ok(());
    }
    let task_pins = extract_task_pins(task);
    let ignored = extract_ignored_wf_pins(task);
    for (step_id, pin) in wf_pins {
        if task_pins.contains_key(step_id) || ignored.iter().any(|id| id == step_id) {
            continue;
        }
        let host = pin.host.as_ref().and_then(|h| h.as_deref());
        if !allow_remote_host && !is_local_host_alias(host) {
            return Err(OPERATION_RESTRICTED);
        }
        if pin
            .project
            .as_ref()
            .and_then(|p| p.as_deref())
            .is_some_and(|p| !p.trim().is_empty())
        {
            return Err(OPERATION_RESTRICTED);
        }
    }
    Ok(())
}

fn has_active_worktree(task: &Map<String, Value>) -> bool {
    task.get("lanes")
        .and_then(Value::as_array)
        .is_some_and(|lanes| {
            lanes.iter().any(|l| {
                l.get("worktree").is_some_and(|w| !w.is_null())
                    && l.get("state").and_then(Value::as_str) != Some("removed")
            })
        })
}

pub(super) fn is_live_round_state(state: &str) -> bool {
    matches!(
        state,
        "queued" | "starting" | "working" | "picking" | "reviewing" | "person" | "stuck"
    )
}

pub(super) fn round_waits_for_user_or_limit(round: &Map<String, Value>) -> bool {
    round.get("limited").is_some_and(|v| !v.is_null())
        || round.get("question").is_some_and(|v| !v.is_null())
        || round.get("awaitingUser").and_then(Value::as_bool) == Some(true)
        || round
            .get("hostId")
            .and_then(Value::as_str)
            .is_some_and(|h| !h.is_empty())
}

pub(super) fn round_state(round: &Map<String, Value>) -> &str {
    round.get("state").and_then(Value::as_str).unwrap_or("")
}

pub(super) fn task_status(task: &Map<String, Value>) -> &str {
    task.get("status").and_then(Value::as_str).unwrap_or("")
}

pub(super) fn task_workflow_id(task: &Map<String, Value>) -> &str {
    task.get("workflowId").and_then(Value::as_str).unwrap_or("")
}

pub(super) fn find_round<'a>(
    task: &'a Map<String, Value>,
    round_id: &str,
) -> Option<&'a Map<String, Value>> {
    task.get("rounds")
        .and_then(Value::as_array)?
        .iter()
        .find_map(|r| {
            let obj = r.as_object()?;
            (obj.get("id").and_then(Value::as_str) == Some(round_id)).then_some(obj)
        })
}

pub(super) fn find_round_mut<'a>(
    task: &'a mut Map<String, Value>,
    round_id: &str,
) -> Option<&'a mut Map<String, Value>> {
    task.get_mut("rounds")
        .and_then(Value::as_array_mut)?
        .iter_mut()
        .find_map(|r| {
            let obj = r.as_object_mut()?;
            (obj.get("id").and_then(Value::as_str) == Some(round_id)).then_some(obj)
        })
}

pub(super) fn latest_step_round<'a>(
    task: &'a Map<String, Value>,
    step_id: &str,
) -> Option<&'a Map<String, Value>> {
    task.get("rounds")
        .and_then(Value::as_array)?
        .iter()
        .rev()
        .find_map(|r| {
            let obj = r.as_object()?;
            (obj.get("stepId").and_then(Value::as_str) == Some(step_id)).then_some(obj)
        })
}

pub(super) fn find_last_round_matching<'a, F>(
    task: &'a Map<String, Value>,
    step_id: &str,
    pred: F,
) -> Option<&'a Map<String, Value>>
where
    F: Fn(&Map<String, Value>) -> bool,
{
    task.get("rounds")
        .and_then(Value::as_array)?
        .iter()
        .rev()
        .find_map(|r| {
            let obj = r.as_object()?;
            (obj.get("stepId").and_then(Value::as_str) == Some(step_id) && pred(obj)).then_some(obj)
        })
}

pub(super) fn next_step_round_n(task: &Map<String, Value>, step_id: &str) -> usize {
    task.get("rounds")
        .and_then(Value::as_array)
        .map_or(0, |arr| {
            arr.iter()
                .filter(|r| r.get("stepId").and_then(Value::as_str) == Some(step_id))
                .count()
        })
        + 1
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_base_round(
    id: &str,
    step_id: &str,
    n: usize,
    lane: &str,
    sent_back: Option<Value>,
    retry_note: Option<String>,
    user_input: Option<Value>,
    merge: Option<Value>,
    now_ms: i64,
) -> Map<String, Value> {
    let mut r = Map::new();
    r.insert("id".into(), Value::String(id.to_owned()));
    r.insert("stepId".into(), Value::String(step_id.to_owned()));
    r.insert("n".into(), json!(n));
    r.insert("reason".into(), Value::Null);
    r.insert("sessionId".into(), Value::Null);
    r.insert("lane".into(), Value::String(lane.to_owned()));
    r.insert("queuedAt".into(), json!(now_ms));
    r.insert("startedAt".into(), Value::Null);
    r.insert("endedAt".into(), Value::Null);
    r.insert("outcome".into(), Value::Null);
    r.insert("note".into(), Value::Null);
    r.insert("document".into(), Value::Null);
    r.insert("sentBack".into(), sent_back.unwrap_or(Value::Null));
    r.insert(
        "retryNote".into(),
        retry_note.map_or(Value::Null, Value::String),
    );
    if let Some(ui) = user_input {
        r.insert("userInput".into(), ui);
    }
    r.insert("stuck".into(), Value::Null);
    r.insert("asking".into(), Value::Bool(false));
    r.insert("merge".into(), merge.unwrap_or(Value::Null));
    r.insert("reminded".into(), Value::Bool(false));
    r.insert("turned".into(), Value::Bool(false));
    r.insert("picks".into(), Value::Null);
    r.insert("reviewShared".into(), Value::Bool(false));
    r
}

fn remove_waiting(task: &mut Map<String, Value>, step_id: &str) {
    if let Some(waiting) = task.get_mut("waiting").and_then(Value::as_array_mut) {
        waiting.retain(|w| w.get("stepId").and_then(Value::as_str) != Some(step_id));
    }
}

pub(super) fn arrow_key(step_id: &str, outcome: Option<&str>) -> String {
    match outcome {
        None => format!("{step_id}#review"),
        Some(o) => format!("{step_id}/{o}"),
    }
}

fn arrow_count(task: &Map<String, Value>, key: &str) -> i64 {
    task.get("arrows")
        .and_then(|a| a.get(key))
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

pub(super) fn inc_arrow_count(task: &mut Map<String, Value>, key: &str) -> i64 {
    let next = arrow_count(task, key) + 1;
    if let Some(arrows) = task.get_mut("arrows").and_then(Value::as_object_mut) {
        arrows.insert(key.to_owned(), json!(next));
    }
    next
}

fn extra_count(task: &Map<String, Value>, key: &str) -> i64 {
    task.get("extra")
        .and_then(|a| a.get(key))
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

pub(super) fn inc_extra_count(task: &mut Map<String, Value>, key: &str) -> i64 {
    let next = extra_count(task, key) + 1;
    if let Some(extra) = task.get_mut("extra").and_then(Value::as_object_mut) {
        extra.insert(key.to_owned(), json!(next));
    }
    next
}

pub(super) fn append_task_note(task: &mut Map<String, Value>, text: &str, now_ms: i64) {
    let notes = task
        .entry("notes".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(arr) = notes.as_array_mut() {
        arr.push(json!({ "at": now_ms, "text": text }));
        if arr.len() > MAX_TASK_NOTES {
            let excess = arr.len() - MAX_TASK_NOTES;
            arr.drain(0..excess);
        }
    }
}

pub(super) fn drop_unread_mark(task: &mut Map<String, Value>) {
    task.insert("unread".into(), Value::Bool(false));
    task.remove("manualUnread");
}

pub(super) fn update_needing_flag(task: &mut Map<String, Value>) {
    let needing = if task_status(task) != "running" {
        false
    } else if is_breaker_tripped(task) {
        true
    } else {
        let round_needs = task
            .get("rounds")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter().any(|r| {
                    let st = r.get("state").and_then(Value::as_str).unwrap_or("");
                    matches!(st, "reviewing" | "person" | "stuck")
                        || (matches!(st, "starting" | "working" | "picking")
                            && (r.get("asking").and_then(Value::as_bool) == Some(true)
                                || r.get("awaitingUser").and_then(Value::as_bool) == Some(true)
                                || r.get("question").is_some_and(|q| !q.is_null())
                                || r.get("limited").is_some_and(|l| !l.is_null())))
                })
            });
        let waiting_needs = task
            .get("waiting")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter().any(|w| {
                    w.get("blocked")
                        .and_then(|b| b.get("kind"))
                        .and_then(Value::as_str)
                        .is_some_and(|k| k != "picking")
                })
            });
        round_needs || waiting_needs
    };
    let prev = task
        .get("needing")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if needing && !prev {
        task.insert("unread".into(), Value::Bool(true));
    }
    task.insert("needing".into(), Value::Bool(needing));
}

pub(super) fn task_changed_event(task: &Map<String, Value>) -> Value {
    json!({
        "event": "taskChanged",
        "taskId": task.get("id").cloned().unwrap_or(Value::Null),
        "status": task.get("status").cloned().unwrap_or(Value::Null),
        "updatedAt": task.get("updatedAt").cloned().unwrap_or(Value::Null),
    })
}

fn extract_task_pins(task: &Map<String, Value>) -> BTreeMap<String, StepPick> {
    let mut out = BTreeMap::new();
    if let Some(pins) = task.get("pins").and_then(Value::as_object) {
        for (sid, val) in pins {
            if let Some(pick) = StepPick::from_stored_json(val) {
                out.insert(sid.clone(), pick);
            }
        }
    }
    out
}

fn extract_ignored_wf_pins(task: &Map<String, Value>) -> Vec<String> {
    str_list(task.get("ignoredWorkflowPins"))
}

pub(super) fn new_task_id() -> Result<String, &'static str> {
    let mut rand = [0u8; 6];
    getrandom::fill(&mut rand).map_err(|_| REQUEST_FAILED)?;
    Ok(format!(
        "t-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        rand[0], rand[1], rand[2], rand[3], rand[4], rand[5]
    ))
}

pub(super) fn new_round_id(task: &Map<String, Value>) -> Result<String, &'static str> {
    let n = task
        .get("rounds")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
        + 1;
    let mut rand = [0u8; 3];
    getrandom::fill(&mut rand).map_err(|_| REQUEST_FAILED)?;
    Ok(format!(
        "r{n}-{:02x}{:02x}{:02x}",
        rand[0], rand[1], rand[2]
    ))
}
