//! Wire execution router, read-only broker preflight, and read-only status and
//! permission query helpers for `workflows::execution`.
//!
//! Maps actual `"workflows"` and `"tasks"` wire requests to native engine APIs
//! without duplicating `desktop::jobs` read/settled handlers. Never mutates on
//! preflight or unsupported requests.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Map, Value};

use crate::desktop::agents::catalog::{harness_of, is_agent_id};

use super::super::format::{
    MAX_WORKFLOW_DURATION_MINUTES, MAX_WORKFLOW_ROUNDS, STEP_INPUT_CHOICE_CHARS,
};
use super::super::project::{TASK_TEXT_CHARS, has_forbidden_control, has_forbidden_multiline};
use super::super::settings::handle_settings_action;
use super::super::state::{
    AUTO_MODEL_ID_CHARS, AutoModelCandidate, MAX_AUTO_MODEL_POOL, OPERATION_RESTRICTED, now_ms,
    utf16_len, validate_raw_settings,
};
use super::super::{assert_allowed_keys, parse_workflow_agent_id};
use super::engine::{
    is_breaker_tripped, round_state, step_of, task_status, workflow_from_task_json,
};
use super::policy::{
    ResolvedStepPermission, enforces_cross_review, mode_option_id_for,
    resolve_step_permission_mode as policy_resolve_step_permission_mode,
};
use super::store::{
    check_profile_ready, load_all_tasks, load_running_tasks, open_threads_ro,
    with_profile_write_lock,
};
use super::{
    ExecutionAction, ExecutionOutcome, TASK_NOTE_CHARS, add_note_plan, allow_shared_review_plan,
    answer_plan, cancel_plan, clear_asking_plan, complete_step_plan, extend_circuit_breaker_plan,
    extend_send_back_limit_plan, ignore_plan_limits_plan, overview_step_plan, reopen_round_plan,
    retrigger_step_plan, retry_plan, review_plan, run_local_plan, set_auto_pool_plan, start_plan,
    trigger_input_plan,
};

const MAX_ID_CHARS: usize = 64;
const MAX_OUTCOME_CHARS: usize = 60;
const MAX_STEP_INPUT_ATTACHMENTS: usize = 6;
const STEP_INPUT_ATTACHMENT_NAME_CHARS: usize = 255;
const STEP_INPUT_ATTACHMENT_PATH_CHARS: usize = 1_024;
const STEP_INPUT_ATTACHMENT_DATA_CHARS: usize = 512 * 1024;

const REVIEW_KEYS: &[&str] = &["action", "taskId", "stepId", "roundId", "approve", "note"];
const ANSWER_KEYS: &[&str] = &["action", "taskId", "stepId", "roundId", "outcome", "note"];
const TRIGGER_INPUT_KEYS: &[&str] = &[
    "action",
    "taskId",
    "stepId",
    "roundId",
    "text",
    "choice",
    "outcome",
    "attachments",
];
const COMPLETE_STEP_KEYS: &[&str] = &[
    "action",
    "taskId",
    "stepId",
    "roundId",
    "outcome",
    "note",
    "confirmed",
];
const RETRIGGER_STEP_KEYS: &[&str] = &[
    "action",
    "taskId",
    "stepId",
    "expectedRoundId",
    "text",
    "choice",
    "outcome",
    "attachments",
    "confirmed",
];
const RETRY_KEYS: &[&str] = &["action", "taskId", "stepId", "roundId", "note"];
const REOPEN_ROUND_KEYS: &[&str] = &["action", "taskId", "stepId", "roundId", "note", "confirmed"];
const CLEAR_ASKING_KEYS: &[&str] = &["action", "taskId", "stepId", "roundId", "confirmed"];
const EXTEND_SEND_BACK_KEYS: &[&str] = &["action", "taskId", "stepId"];
const EXTEND_CIRCUIT_BREAKER_KEYS: &[&str] = &[
    "action",
    "taskId",
    "addRounds",
    "addDurationMinutes",
    "unlimited",
    "note",
];
const NOTE_KEYS: &[&str] = &["action", "taskId", "text"];
const CANCEL_KEYS: &[&str] = &["action", "taskId", "confirmed"];
const SET_AUTO_POOL_KEYS: &[&str] = &["action", "taskId", "pool"];
const ALLOW_SHARED_REVIEW_KEYS: &[&str] = &["action", "taskId", "stepId"];
const RUN_LOCAL_KEYS: &[&str] = &["action", "taskId", "stepId"];
const IGNORE_PLAN_LIMITS_KEYS: &[&str] = &["action", "taskId", "stepId", "note"];
const OVERVIEW_STEP_KEYS: &[&str] = &["action", "taskId", "stepId", "mode", "roundId", "text"];
const PROMPT_STEP_SESSION_KEYS: &[&str] = &["action", "taskId", "sessionId", "text"];
const CANCEL_STEP_SESSION_KEYS: &[&str] = &["action", "taskId", "sessionId"];

/// Kind of side-effect directive an execution action can emit upon commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExecutionDirectiveKind {
    DispatchAgent,
    SendMessage,
    CancelSession,
    PersistDocument,
}

/// Read-only preflight summary letting the main broker decide ownership and
/// verify runtime dispatch capabilities strictly prior to committing state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionPreflight {
    pub task_id: Option<String>,
    pub service: &'static str,
    pub action: String,
    pub may_emit_directives: bool,
    pub directive_kinds: Vec<ExecutionDirectiveKind>,
    pub target_agents: Vec<String>,
}

/// Returns `true` when `(service, action)` is a workflow/task execution wire action
/// routed through [`preflight_execute`] / [`try_execute`], and `false` for library,
/// settings, and settled-task actions owned by `workflows::service` or `jobs::service`.
pub fn is_execution_action(service: &str, action: &str) -> bool {
    match service {
        "workflows" => action == "start",
        "tasks" => matches!(
            action,
            "review"
                | "answer"
                | "triggerInput"
                | "completeStep"
                | "retriggerStep"
                | "retry"
                | "reopenRound"
                | "clearAsking"
                | "extendSendBackLimit"
                | "extendCircuitBreaker"
                | "note"
                | "cancel"
                | "setAutoPool"
                | "allowSharedReview"
                | "runLocal"
                | "ignorePlanLimits"
                | "overviewStep"
                | "promptStepSession"
                | "cancelStepSession"
        ),
        _ => false,
    }
}

/// Pure read-only preflight of a wire request against `profile` and `raw` settings
/// using the current wall clock. Never mutates SQLite or disk.
///
/// Returns `Ok(None)` only for non-execution actions.
pub fn preflight_execute(
    profile: &Path,
    raw: &Value,
    service: &str,
    data: &Value,
) -> Result<Option<ExecutionPreflight>, &'static str> {
    preflight_execute_at(profile, raw, service, data, now_ms())
}

/// Deterministic-clock variant of [`preflight_execute`].
pub fn preflight_execute_at(
    profile: &Path,
    raw: &Value,
    service: &str,
    data: &Value,
    now: i64,
) -> Result<Option<ExecutionPreflight>, &'static str> {
    let Some((svc, action, obj)) = classify_wire_request(service, data)? else {
        return Ok(None);
    };
    let task_id = (svc == "tasks")
        .then(|| {
            obj.get("taskId")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_owned())
        })
        .flatten();
    let outcome = dispatch_wire(profile, raw, svc, action, obj, data, now, false)?;
    Ok(Some(summarize_preflight(svc, action, task_id, &outcome)))
}

/// Resolve complete dispatch options before the broker accepts a command.
/// These directives must never be executed. A committed start mints new IDs.
pub fn preview_execute(
    profile: &Path,
    raw: &Value,
    service: &str,
    data: &Value,
    now: i64,
) -> Result<Option<ExecutionOutcome>, &'static str> {
    let Some((svc, action, obj)) = classify_wire_request(service, data)? else {
        return Ok(None);
    };
    dispatch_wire(profile, raw, svc, action, obj, data, now, false).map(Some)
}

/// Typed wire entry point for native workflow and task execution actions.
///
/// Maps actual `"workflows"` (`"start"`) and `"tasks"` execution wire actions to
/// engine APIs under a single-writer per-profile lock, preserving wire validation,
/// authorization, SQLite atomicity, `ExecutionAction` directives, and events.
///
/// Returns `Ok(None)` strictly for non-execution actions. Fails closed with
/// domain errors before any mutation when an action or task is invalid or restricted.
pub fn try_execute(
    profile: &Path,
    raw: &Value,
    service: &str,
    data: &Value,
    now: i64,
) -> Result<Option<ExecutionOutcome>, &'static str> {
    let Some((svc, action, obj)) = classify_wire_request(service, data)? else {
        return Ok(None);
    };
    with_profile_write_lock(profile, || {
        let outcome = dispatch_wire(profile, raw, svc, action, obj, data, now, true)?;
        Ok(Some(outcome))
    })
}

// ---------------------------------------------------------------------------
// Read-only permissions & status helpers (matching TaskEngine & permission-modes.ts)
// ---------------------------------------------------------------------------

/// Returns the harness-specific config option ID carrying the permission mode, if ranked.
pub fn mode_option_id(agent_id: &str) -> Option<&'static str> {
    mode_option_id_for(agent_id)
}

/// Resolves the effective step permission mode and access flags without widening
/// task permission policy.
pub fn resolve_step_permission_mode(
    task_permission_mode: Option<&str>,
    pin_permission_mode: Option<&str>,
    step_permission_cap: Option<&str>,
    target_agent_id: &str,
    allow_full_access: bool,
) -> ResolvedStepPermission {
    policy_resolve_step_permission_mode(
        task_permission_mode,
        pin_permission_mode,
        step_permission_cap,
        target_agent_id,
        allow_full_access,
    )
}

/// Read-only list of non-archived, non-cancelled, non-dropped workflow task IDs
/// matching `TaskEngine::activeTaskIds`.
pub fn active_task_ids(profile: &Path) -> Result<Vec<String>, &'static str> {
    if !check_profile_ready(profile)? {
        return Ok(Vec::new());
    }
    let Some(conn) = open_threads_ro(profile)? else {
        return Ok(Vec::new());
    };
    let tasks = load_all_tasks(&conn)?;
    let mut ids = Vec::new();
    for task in tasks {
        if task.get("archivedAt").is_some_and(|v| !v.is_null()) {
            continue;
        }
        if matches!(task_status(&task), "cancelled" | "dropped") {
            continue;
        }
        if let Some(id) = task.get("id").and_then(Value::as_str) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

/// Read-only check matching `TaskEngine::hasOpenTaskOf(sessionId)`: returns `true`
/// when a running non-archived task originated from `session_id` or runs a local
/// step round in `session_id`.
pub fn has_open_task_of(profile: &Path, session_id: &str) -> Result<bool, &'static str> {
    let sid = parse_required_id(Some(&Value::String(session_id.to_owned())), 128)?;
    if !check_profile_ready(profile)? {
        return Ok(false);
    }
    let Some(conn) = open_threads_ro(profile)? else {
        return Ok(false);
    };
    let running = load_running_tasks(&conn)?;
    for task in running {
        if task.get("archivedAt").is_some_and(|v| !v.is_null()) {
            continue;
        }
        if task
            .get("from")
            .and_then(|f| f.get("sessionId"))
            .and_then(Value::as_str)
            == Some(sid.as_str())
        {
            return Ok(true);
        }
        if task
            .get("rounds")
            .and_then(Value::as_array)
            .is_some_and(|rounds| {
                rounds.iter().any(|r| {
                    r.get("sessionId").and_then(Value::as_str) == Some(sid.as_str())
                        && r.get("hostId")
                            .and_then(Value::as_str)
                            .is_none_or(str::is_empty)
                })
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Read-only check matching `TaskEngine::isActiveStepSession(sessionId)`: returns
/// `true` when `session_id` is an unpaused `starting`/`working`/`picking` local
/// step round of a running, non-tripped task.
pub fn is_active_step_session(profile: &Path, session_id: &str) -> Result<bool, &'static str> {
    let sid = parse_required_id(Some(&Value::String(session_id.to_owned())), 128)?;
    if !check_profile_ready(profile)? {
        return Ok(false);
    }
    let Some(conn) = open_threads_ro(profile)? else {
        return Ok(false);
    };
    let running = load_running_tasks(&conn)?;
    for task in running {
        if is_breaker_tripped(&task) {
            continue;
        }
        if let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
            for r in rounds {
                let Some(robj) = r.as_object() else {
                    continue;
                };
                if robj.get("sessionId").and_then(Value::as_str) != Some(sid.as_str()) {
                    continue;
                }
                if robj
                    .get("hostId")
                    .and_then(Value::as_str)
                    .is_some_and(|h| !h.is_empty())
                {
                    continue;
                }
                if robj.get("pausedByCircuitBreaker").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                if matches!(round_state(robj), "starting" | "working" | "picking") {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Read-only policy check matching `TaskEngine::allowsAutoFallback(sessionId, agentId, model)`:
/// enforces locked step-model mode, task auto-pool membership, Settings `autoPick`
/// allowance, agent availability, and cross-review avoidance.
pub fn allows_auto_fallback(
    profile: &Path,
    raw: &Value,
    session_id: &str,
    agent_id: &str,
    model: &str,
) -> Result<bool, &'static str> {
    let sid = parse_required_id(Some(&Value::String(session_id.to_owned())), 128)?;
    let clean_model =
        parse_required_id(Some(&Value::String(model.to_owned())), AUTO_MODEL_ID_CHARS)?;
    validate_raw_settings(raw, false)?;
    if !check_profile_ready(profile)? {
        return Ok(true);
    }
    let Some(conn) = open_threads_ro(profile)? else {
        return Ok(true);
    };
    let tasks = load_all_tasks(&conn)?;
    let mut found: Option<(Map<String, Value>, String)> = None;
    for task in tasks {
        if let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
            for r in rounds.iter().rev() {
                let Some(robj) = r.as_object() else {
                    continue;
                };
                if robj.get("sessionId").and_then(Value::as_str) == Some(sid.as_str())
                    && robj
                        .get("hostId")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                {
                    if let Some(step_id) = robj.get("stepId").and_then(Value::as_str) {
                        let step_id = step_id.to_owned();
                        found = Some((task, step_id));
                    }
                    break;
                }
            }
        }
        if found.is_some() {
            break;
        }
    }
    let Some((task, step_id)) = found else {
        return Ok(true);
    };
    let wf = workflow_from_task_json(&task)?;
    let Some(step) = step_of(&wf, &step_id) else {
        return Ok(true);
    };

    if task
        .get("stepModel")
        .and_then(|sm| sm.get("mode"))
        .and_then(Value::as_str)
        == Some("locked")
    {
        return Ok(false);
    }

    let auto_mode_task = match task
        .get("stepModel")
        .and_then(|sm| sm.get("mode"))
        .and_then(Value::as_str)
    {
        Some("auto") => true,
        Some(_) => false,
        None => task.get("origin").is_none_or(Value::is_null),
    };
    let cross_review = enforces_cross_review(&task, step);
    let enforce_pool = auto_mode_task || step.role.is_some() || cross_review;

    if enforce_pool && let Some(pool) = task.get("autoPool").and_then(Value::as_array) {
        let in_pool = pool.iter().any(|item| {
            item.get("agentId").and_then(Value::as_str) == Some(agent_id)
                && item.get("model").and_then(Value::as_str) == Some(clean_model.as_str())
        });
        if !in_pool {
            return Ok(false);
        }
    }

    if !is_agent_id(agent_id) || agent_id == "fake-agent" || harness_of(agent_id) == "external" {
        return Ok(false);
    }

    let agents_frame = crate::desktop::agents::agents(profile, raw)?;
    let agent_usable = agents_frame
        .get("agents")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|item| {
                item.get("id").and_then(Value::as_str) == Some(agent_id)
                    && !matches!(
                        item.get("state").and_then(Value::as_str),
                        Some("missing" | "unavailable" | "auth_required")
                    )
            })
        });
    if !agent_usable {
        return Ok(false);
    }

    let mut read_req = Map::new();
    read_req.insert(
        "action".into(),
        Value::String("workflowSettings".to_owned()),
    );
    let wf_settings = handle_settings_action(profile, raw, "workflowSettings", &read_req)?;
    let allowed_for_auto = wf_settings
        .get("agents")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|item| {
                item.get("agentId").and_then(Value::as_str) == Some(agent_id)
                    && item.get("allowed").and_then(Value::as_bool) == Some(true)
            })
        });
    if !allowed_for_auto {
        return Ok(false);
    }

    if cross_review && let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
        for reviewed_id in &step.review_of {
            let last_done = rounds.iter().rev().find(|r| {
                r.get("stepId").and_then(Value::as_str) == Some(reviewed_id.as_str())
                    && r.get("state").and_then(Value::as_str) == Some("done")
            });
            if let Some(done) = last_done
                && let Some(by) = done.get("by").and_then(Value::as_object)
                && by.get("agentId").and_then(Value::as_str) == Some(agent_id)
            {
                // Conservative on unknown default model, matching picks.ts::allowsAutoFallbackTarget.
                let done_model = by.get("model").and_then(Value::as_str);
                if done_model.is_none() || done_model == Some(clean_model.as_str()) {
                    return Ok(false);
                }
            }
        }
    }

    Ok(true)
}

// ---------------------------------------------------------------------------
// Internal wire classification, validation, and dispatch
// ---------------------------------------------------------------------------

fn classify_wire_request<'a>(
    service: &str,
    data: &'a Value,
) -> Result<Option<(&'static str, &'a str, &'a Map<String, Value>)>, &'static str> {
    let svc = match service {
        "workflows" => "workflows",
        "tasks" => "tasks",
        _ => return Ok(None),
    };
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !is_execution_action(svc, action) {
        return Ok(None);
    }
    Ok(Some((svc, action, obj)))
}

fn summarize_preflight(
    service: &'static str,
    action: &str,
    task_id: Option<String>,
    outcome: &ExecutionOutcome,
) -> ExecutionPreflight {
    let mut kinds = BTreeSet::new();
    let mut agents = Vec::new();
    for act in &outcome.actions {
        match act {
            ExecutionAction::DispatchAgent(d) => {
                kinds.insert(ExecutionDirectiveKind::DispatchAgent);
                if !agents.iter().any(|existing| existing == &d.agent_id) {
                    agents.push(d.agent_id.clone());
                }
            }
            ExecutionAction::SendMessage { .. } => {
                kinds.insert(ExecutionDirectiveKind::SendMessage);
            }
            ExecutionAction::CancelSession { .. } => {
                kinds.insert(ExecutionDirectiveKind::CancelSession);
            }
            ExecutionAction::PersistDocument { .. } => {
                kinds.insert(ExecutionDirectiveKind::PersistDocument);
            }
        }
    }
    ExecutionPreflight {
        task_id,
        service,
        action: action.to_owned(),
        may_emit_directives: !outcome.actions.is_empty(),
        directive_kinds: kinds.into_iter().collect(),
        target_agents: agents,
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_wire(
    profile: &Path,
    raw: &Value,
    service: &'static str,
    action: &str,
    obj: &Map<String, Value>,
    data: &Value,
    now: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if service == "workflows" && action == "start" {
        return start_plan(profile, raw, data, None, now, commit);
    }

    // All remaining actions belong to `service == "tasks"`.
    match action {
        "review" => {
            assert_allowed_keys(obj, REVIEW_KEYS)?;
            let approve = obj
                .get("approve")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            let note = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            if !approve && note.is_none() {
                return Err("empty_text");
            }
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let round_id = parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?;
            review_plan(
                profile,
                raw,
                &task_id,
                Some(&step_id),
                &round_id,
                approve,
                note.as_deref(),
                true,
                now,
                commit,
            )
        }
        "answer" => {
            assert_allowed_keys(obj, ANSWER_KEYS)?;
            let outcome = parse_required_id(obj.get("outcome"), MAX_OUTCOME_CHARS)?;
            let note = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let round_id = parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?;
            answer_plan(
                profile,
                raw,
                &task_id,
                Some(&step_id),
                &round_id,
                &outcome,
                note.as_deref(),
                true,
                now,
                commit,
            )
        }
        "triggerInput" => {
            assert_allowed_keys(obj, TRIGGER_INPUT_KEYS)?;
            let round_id = parse_optional_id(obj.get("roundId"), MAX_ID_CHARS)?;
            let text = parse_optional_multiline(obj.get("text"), TASK_TEXT_CHARS)?;
            let choice = parse_optional_single_line(obj.get("choice"), STEP_INPUT_CHOICE_CHARS)?;
            let outcome = parse_optional_id(obj.get("outcome"), MAX_OUTCOME_CHARS)?;
            let attachments = parse_optional_attachments(obj.get("attachments"))?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            trigger_input_plan(
                profile,
                raw,
                &task_id,
                &step_id,
                round_id.as_deref(),
                text.as_deref(),
                choice.as_deref(),
                outcome.as_deref(),
                attachments.as_deref(),
                true,
                now,
                commit,
            )
        }
        "completeStep" => {
            assert_allowed_keys(obj, COMPLETE_STEP_KEYS)?;
            if obj
                .get("confirmed")
                .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err("invalid_request");
            }
            let round_id = parse_optional_id(obj.get("roundId"), MAX_ID_CHARS)?;
            let outcome = parse_optional_id(obj.get("outcome"), MAX_OUTCOME_CHARS)?;
            let note = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            complete_step_plan(
                profile,
                raw,
                &task_id,
                &step_id,
                round_id.as_deref(),
                outcome.as_deref(),
                note.as_deref(),
                true,
                now,
                commit,
            )
        }
        "retriggerStep" => {
            assert_allowed_keys(obj, RETRIGGER_STEP_KEYS)?;
            if obj
                .get("confirmed")
                .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err("invalid_request");
            }
            let expected_round_id = match obj.get("expectedRoundId") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(v) => Some(Some(parse_required_id(Some(v), MAX_ID_CHARS)?)),
            };
            let text = parse_optional_multiline(obj.get("text"), TASK_TEXT_CHARS)?;
            let choice = parse_optional_single_line(obj.get("choice"), STEP_INPUT_CHOICE_CHARS)?;
            let outcome = parse_optional_id(obj.get("outcome"), MAX_OUTCOME_CHARS)?;
            let attachments = parse_optional_attachments(obj.get("attachments"))?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            retrigger_step_plan(
                profile,
                raw,
                &task_id,
                &step_id,
                expected_round_id.as_ref().map(|opt| opt.as_deref()),
                text.as_deref(),
                choice.as_deref(),
                outcome.as_deref(),
                attachments.as_deref(),
                now,
                commit,
            )
        }
        "retry" => {
            assert_allowed_keys(obj, RETRY_KEYS)?;
            let round_id = parse_optional_id(obj.get("roundId"), MAX_ID_CHARS)?;
            let note = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            retry_plan(
                profile,
                raw,
                &task_id,
                &step_id,
                round_id.as_deref(),
                note.as_deref(),
                true,
                now,
                commit,
            )
        }
        "reopenRound" => {
            assert_allowed_keys(obj, REOPEN_ROUND_KEYS)?;
            if obj
                .get("confirmed")
                .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err("invalid_request");
            }
            let note = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let round_id = parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?;
            reopen_round_plan(
                profile,
                raw,
                &task_id,
                &step_id,
                &round_id,
                note.as_deref(),
                true,
                now,
                commit,
            )
        }
        "clearAsking" => {
            assert_allowed_keys(obj, CLEAR_ASKING_KEYS)?;
            if obj
                .get("confirmed")
                .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err("invalid_request");
            }
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let round_id = parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?;
            clear_asking_plan(
                profile,
                Some(raw),
                &task_id,
                &step_id,
                &round_id,
                true,
                now,
                commit,
            )
        }
        "extendSendBackLimit" => {
            assert_allowed_keys(obj, EXTEND_SEND_BACK_KEYS)?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            extend_send_back_limit_plan(profile, raw, &task_id, &step_id, now, commit)
        }
        "extendCircuitBreaker" => {
            assert_allowed_keys(obj, EXTEND_CIRCUIT_BREAKER_KEYS)?;
            let add_rounds =
                parse_optional_positive_int(obj.get("addRounds"), MAX_WORKFLOW_ROUNDS)?;
            let add_duration = parse_optional_positive_int(
                obj.get("addDurationMinutes"),
                MAX_WORKFLOW_DURATION_MINUTES,
            )?;
            let unlimited = match obj.get("unlimited") {
                None => None,
                Some(v) => Some(v.as_bool().ok_or("invalid_request")?),
            };
            let note = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            if add_rounds.is_none() && add_duration.is_none() && unlimited != Some(true) {
                return Err("invalid_request");
            }
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            extend_circuit_breaker_plan(
                profile,
                raw,
                &task_id,
                add_rounds,
                add_duration,
                unlimited == Some(true),
                note.as_deref(),
                now,
                commit,
            )
        }
        "note" => {
            assert_allowed_keys(obj, NOTE_KEYS)?;
            let raw_text = obj
                .get("text")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if has_forbidden_multiline(raw_text) {
                return Err("invalid_request");
            }
            let trimmed = raw_text.trim();
            if trimmed.is_empty() {
                return Err("empty_text");
            }
            if utf16_len(trimmed) > TASK_NOTE_CHARS {
                return Err("text_too_long");
            }
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            add_note_plan(profile, Some(raw), &task_id, trimmed, true, now, commit)
        }
        "cancel" => {
            assert_allowed_keys(obj, CANCEL_KEYS)?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            cancel_plan(profile, Some(raw), &task_id, true, now, commit)
        }
        "setAutoPool" => {
            assert_allowed_keys(obj, SET_AUTO_POOL_KEYS)?;
            let pool = parse_auto_pool(obj.get("pool"))?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            set_auto_pool_plan(profile, raw, &task_id, pool, now, commit)
        }
        "allowSharedReview" => {
            assert_allowed_keys(obj, ALLOW_SHARED_REVIEW_KEYS)?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            allow_shared_review_plan(profile, raw, &task_id, &step_id, now, commit)
        }

        "runLocal" => {
            assert_allowed_keys(obj, RUN_LOCAL_KEYS)?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            run_local_plan(profile, raw, &task_id, &step_id, now, commit)
        }
        "ignorePlanLimits" => {
            assert_allowed_keys(obj, IGNORE_PLAN_LIMITS_KEYS)?;
            let step_id = parse_optional_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let note = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            ignore_plan_limits_plan(
                profile,
                raw,
                &task_id,
                step_id.as_deref(),
                note.as_deref(),
                now,
                commit,
            )
        }
        "overviewStep" => {
            assert_allowed_keys(obj, OVERVIEW_STEP_KEYS)?;
            let mode = obj
                .get("mode")
                .and_then(Value::as_str)
                .filter(|m| matches!(*m, "queue" | "retrigger"))
                .ok_or("invalid_request")?;
            let text =
                parse_optional_multiline(obj.get("text"), TASK_TEXT_CHARS)?.ok_or("empty_text")?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let step_id = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let round_id = if obj.get("roundId") == Some(&Value::Null) {
                None
            } else {
                Some(parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?)
            };
            overview_step_plan(
                profile,
                raw,
                &task_id,
                &step_id,
                mode,
                round_id.as_deref(),
                &text,
                now,
                commit,
            )
        }
        // Step session prompt/cancel require the broker's live session bindings.
        "promptStepSession" | "cancelStepSession" => {
            parse_step_session(data)?;
            Err(OPERATION_RESTRICTED)
        }
        _ => Err("unsupported_op"),
    }
}

pub struct StepSessionRequest {
    pub task: String,
    pub session: String,
    pub text: Option<String>,
}

/// Only the broker can authorize a request against its live step bindings.
pub fn parse_step_session(data: &Value) -> Result<StepSessionRequest, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let text = match obj.get("action").and_then(Value::as_str) {
        Some("promptStepSession") => {
            assert_allowed_keys(obj, PROMPT_STEP_SESSION_KEYS)?;
            Some(
                parse_optional_multiline(obj.get("text"), TASK_TEXT_CHARS)?
                    .ok_or("invalid_request")?,
            )
        }
        Some("cancelStepSession") => {
            assert_allowed_keys(obj, CANCEL_STEP_SESSION_KEYS)?;
            None
        }
        _ => return Err("unsupported_op"),
    };
    Ok(StepSessionRequest {
        task: parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?,
        session: parse_required_id(obj.get("sessionId"), MAX_ID_CHARS)?,
        text,
    })
}

// ---------------------------------------------------------------------------
// Wire field validators (matching live-tasks.ts::parseRequest)
// ---------------------------------------------------------------------------

fn parse_required_id(val: Option<&Value>, max_len: usize) -> Result<String, &'static str> {
    let raw = val.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > max_len || has_forbidden_control(trimmed) {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn parse_optional_id(val: Option<&Value>, max_len: usize) -> Result<Option<String>, &'static str> {
    match val {
        None => Ok(None),
        Some(v) => Ok(Some(parse_required_id(Some(v), max_len)?)),
    }
}

fn parse_optional_multiline(
    val: Option<&Value>,
    max_len: usize,
) -> Result<Option<String>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    let raw = v.as_str().ok_or("invalid_request")?;
    if has_forbidden_multiline(raw) {
        return Err("invalid_request");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if utf16_len(trimmed) > max_len {
        return Err("text_too_long");
    }
    Ok(Some(trimmed.to_owned()))
}

fn parse_optional_single_line(
    val: Option<&Value>,
    max_len: usize,
) -> Result<Option<String>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    let raw = v.as_str().ok_or("invalid_request")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if has_forbidden_control(trimmed) {
        return Err("invalid_request");
    }
    if utf16_len(trimmed) > max_len {
        return Err("text_too_long");
    }
    Ok(Some(trimmed.to_owned()))
}

fn parse_optional_positive_int(val: Option<&Value>, max: i64) -> Result<Option<i64>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    let n = v.as_i64().ok_or("invalid_request")?;
    if n < 1 || n > max {
        return Err("invalid_request");
    }
    Ok(Some(n))
}

fn parse_auto_pool(val: Option<&Value>) -> Result<Option<Vec<AutoModelCandidate>>, &'static str> {
    let v = val.ok_or("invalid_request")?;
    if v.is_null() {
        return Ok(None);
    }
    let arr = v.as_array().ok_or("invalid_request")?;
    if arr.len() > MAX_AUTO_MODEL_POOL {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().ok_or("invalid_request")?;
        assert_allowed_keys(obj, &["agentId", "model"])?;
        let agent_id =
            parse_workflow_agent_id(obj.get("agentId")).map_err(|_| "invalid_request")?;
        let model = parse_required_id(obj.get("model"), AUTO_MODEL_ID_CHARS)?;
        out.push(AutoModelCandidate { agent_id, model });
    }
    Ok(Some(out))
}

/// Validates optional `attachments` matching `live-tasks.ts::parseOptionalAttachments`.
/// Inline `dataUrl` image uploads require external upload materialization and are rejected
/// with `operation_restricted`; persisted/path attachment references are normalized and kept.
fn parse_optional_attachments(val: Option<&Value>) -> Result<Option<Vec<Value>>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    let arr = v.as_array().ok_or("invalid_request")?;
    if arr.len() > MAX_STEP_INPUT_ATTACHMENTS {
        return Err("invalid_request");
    }
    if arr.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().ok_or("invalid_request")?;
        let kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .filter(|k| matches!(*k, "image" | "file"))
            .ok_or("invalid_request")?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or("invalid_request")?;
        if name.is_empty() || utf16_len(name) > STEP_INPUT_ATTACHMENT_NAME_CHARS {
            return Err("invalid_request");
        }
        let mut clean = Map::new();
        clean.insert("kind".into(), Value::String(kind.to_owned()));
        clean.insert("name".into(), Value::String(name.to_owned()));
        if let Some(p) = obj.get("path") {
            let s = p.as_str().ok_or("invalid_request")?;
            if s.is_empty() || utf16_len(s) > STEP_INPUT_ATTACHMENT_PATH_CHARS {
                return Err("invalid_request");
            }
            clean.insert("path".into(), Value::String(s.to_owned()));
        }
        if let Some(m) = obj.get("mimeType") {
            let s = m.as_str().ok_or("invalid_request")?;
            if s.is_empty() || utf16_len(s) > 128 {
                return Err("invalid_request");
            }
            clean.insert("mimeType".into(), Value::String(s.to_owned()));
        }
        if let Some(d) = obj.get("dataUrl") {
            let s = d.as_str().ok_or("invalid_request")?;
            if !s.starts_with("data:image/") || utf16_len(s) > STEP_INPUT_ATTACHMENT_DATA_CHARS {
                return Err("invalid_request");
            }
            return Err(OPERATION_RESTRICTED);
        }
        if let Some(aid) = obj.get("attachmentId") {
            let s = aid.as_str().ok_or("invalid_request")?;
            if s.is_empty() || utf16_len(s) > 128 {
                return Err("invalid_request");
            }
            clean.insert("attachmentId".into(), Value::String(s.to_owned()));
        }
        out.push(Value::Object(clean));
    }
    Ok(Some(out))
}
