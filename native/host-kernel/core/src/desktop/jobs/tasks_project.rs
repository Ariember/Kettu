//! Workflow task record validation, `views.ts` view/summary derivation, and
//! `live-tasks.ts` credential-free wire projection.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::desktop::agents::catalog::is_agent_id;

use super::locale::{outcome_name, step_name, step_prefix_of, workflow_short_name, workflow_text};
use super::storage::{
    MAX_SMALL_JSON_BYTES, SessionRecord, folder_basename, has_control_chars,
    has_forbidden_multiline_chars, is_fake_agent, is_safe_segment, is_symlink_or_reparse,
    is_workflow_permission_mode, json_safe_non_neg_i64, json_safe_pos_i64, read_safe_bytes,
    read_safe_json, resolve_authorized_project, resolve_safe_path, sanitize_http_url_no_creds,
    truncate_utf16_ellipsis,
};

pub(crate) const MAX_ID_CHARS: usize = 64;
pub(crate) const MAX_OUTCOME_CHARS: usize = 60;
pub(crate) const MAX_EFFORT_CHARS: usize = 64;
pub(crate) const MAX_BRANCH_CHARS: usize = 240;
pub(crate) const MAX_DISPLAY_CHARS: usize = 240;
pub(crate) const MAX_DETAIL_CHARS: usize = 600;
pub(crate) const MAX_PROMPT_PREVIEW_CHARS: usize = 4_000;
pub(crate) const MAX_ROUNDS: usize = 200;
pub(crate) const MAX_NEEDS: usize = 40;
pub(crate) const MAX_DELIVERABLES: usize = 40;
pub(crate) const MAX_CONFLICTS: usize = 20;
pub(crate) const MAX_MISSING_TOOLS: usize = 20;
pub(crate) const MAX_POOL_ISSUES: usize = 20;

pub(crate) const WORKFLOW_FILE_BYTES: u64 = 256 * 1024;
pub(crate) const MAX_WORKFLOW_STEPS: usize = 30;
pub(crate) const WORKFLOW_ID_CHARS: usize = 64;
pub(crate) const WORKFLOW_NAME_CHARS: usize = 80;
pub(crate) const WORKFLOW_SHORT_NAME_CHARS: usize = 32;
pub(crate) const TASK_TITLE_CHARS: usize = 120;
pub(crate) const TASK_NOTE_CHARS: usize = 8_000;
pub(crate) const TASK_TEXT_CHARS: usize = 100_000;
pub(crate) const MAX_TASK_NOTES: usize = 50;
pub(crate) const STEP_HOST_CHARS: usize = 120;
pub(crate) const STEP_INPUT_PLACEHOLDER_CHARS: usize = 240;
pub(crate) const STEP_INPUT_CHOICE_CHARS: usize = 80;
pub(crate) const MAX_STEP_INPUT_CHOICES: usize = 12;
pub(crate) const MAX_STEP_INPUT_ATTACHMENTS: usize = 10;
pub(crate) const AUTO_MODEL_ID_CHARS: usize = 200;
pub(crate) const MAX_AUTO_MODEL_POOL: usize = 64;
pub(crate) const QUESTION_CHARS: usize = 2_000;
pub(crate) const DELIVERABLE_TITLE_CHARS: usize = 120;
pub(crate) const DELIVERABLE_DETAIL_CHARS: usize = 160;
pub(crate) const DELIVERABLE_URL_CHARS: usize = 2_048;
pub(crate) const MAX_WORKFLOW_ROUNDS: i64 = 500;
pub(crate) const MAX_WORKFLOW_DURATION_MINUTES: i64 = 10_080;

const MAX_LIBRARY_WORKFLOWS: usize = 200;

pub(crate) fn is_valid_task_id(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("t-") else {
        return false;
    };
    hex.len() == 12 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn is_valid_workflow_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) fn is_draft_workflow_id(value: &str) -> bool {
    let Some(slug) = value.strip_prefix("draft:") else {
        return false;
    };
    slug.len() == 12 && slug.bytes().all(|b| matches!(b, b'a'..=b'z' | b'2'..=b'7'))
}

pub(crate) fn is_valid_workflow_id(value: &str) -> bool {
    if value.is_empty() || value.len() > WORKFLOW_ID_CHARS {
        return false;
    }
    let bytes = value.as_bytes();
    (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

pub(crate) fn is_valid_tool_name(value: &str) -> bool {
    if value.is_empty() || value.len() > 128 {
        return false;
    }
    let bytes = value.as_bytes();
    bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b':' | b'/' | b'-'))
}

pub(crate) fn is_task_status(value: &str) -> bool {
    matches!(value, "running" | "done" | "dropped" | "cancelled")
}

pub(crate) fn is_round_state(value: &str) -> bool {
    matches!(
        value,
        "queued"
            | "starting"
            | "working"
            | "picking"
            | "reviewing"
            | "person"
            | "stuck"
            | "done"
            | "stopped"
    )
}

pub(crate) fn is_live_round_state(value: &str) -> bool {
    matches!(
        value,
        "queued" | "starting" | "working" | "picking" | "reviewing" | "person" | "stuck"
    )
}

fn is_working_round_state(value: &str) -> bool {
    matches!(value, "starting" | "working" | "picking")
}

fn is_stuck_reason(value: &str) -> bool {
    matches!(
        value,
        "send_back_limit"
            | "no_report"
            | "no_pick"
            | "picks_refused"
            | "session_gone"
            | "start_failed"
            | "merge_failed"
    )
}

fn is_breaker_kind(value: &str) -> bool {
    matches!(value, "max_rounds" | "max_duration")
}

/// Validates that a stored JSON object from `workflow_tasks.json` has the required
/// `TaskRecord` fields (matching `src/agent-host/workflow/model.ts::taskRecordOf`).
pub(crate) fn validate_task_record(raw: &Value) -> bool {
    let Some(obj) = raw.as_object() else {
        return false;
    };
    let Some(id) = obj.get("id").and_then(Value::as_str) else {
        return false;
    };
    if !is_valid_task_id(id) {
        return false;
    }
    if obj.get("projectPath").and_then(Value::as_str).is_none()
        || obj.get("title").and_then(Value::as_str).is_none()
        || obj.get("text").and_then(Value::as_str).is_none()
        || obj.get("workflowId").and_then(Value::as_str).is_none()
        || obj.get("workflowName").and_then(Value::as_str).is_none()
        || obj.get("workflowHash").and_then(Value::as_str).is_none()
    {
        return false;
    }
    let Some(status) = obj.get("status").and_then(Value::as_str) else {
        return false;
    };
    if !is_task_status(status) {
        return false;
    }
    let Some(workflow) = obj.get("workflow").and_then(Value::as_object) else {
        return false;
    };
    if workflow.get("name").and_then(Value::as_str).is_none()
        || workflow
            .get("sendBackLimit")
            .and_then(json_safe_non_neg_i64)
            .is_none()
    {
        return false;
    }
    let Some(steps) = workflow.get("steps").and_then(Value::as_array) else {
        return false;
    };
    if steps.is_empty() {
        return false;
    }
    for step in steps {
        let Some(sobj) = step.as_object() else {
            return false;
        };
        if sobj.get("id").and_then(Value::as_str).is_none()
            || sobj.get("name").and_then(Value::as_str).is_none()
            || sobj.get("prompt").and_then(Value::as_str).is_none()
            || !matches!(
                sobj.get("by").and_then(Value::as_str),
                Some("agent" | "you")
            )
            || sobj.get("handIn").and_then(Value::as_str).is_none()
            || sobj.get("youReview").and_then(Value::as_bool).is_none()
            || sobj.get("outcomes").and_then(Value::as_array).is_none()
        {
            return false;
        }
    }
    let Some(lanes) = obj.get("lanes").and_then(Value::as_array) else {
        return false;
    };
    if lanes.is_empty() {
        return false;
    }
    if obj.get("rounds").and_then(Value::as_array).is_none()
        || obj.get("waiting").and_then(Value::as_array).is_none()
        || obj.get("pins").and_then(Value::as_object).is_none()
        || obj.get("arrows").and_then(Value::as_object).is_none()
        || obj.get("notes").and_then(Value::as_array).is_none()
        || obj.get("unread").and_then(Value::as_bool).is_none()
        || obj
            .get("createdAt")
            .and_then(json_safe_non_neg_i64)
            .is_none()
        || obj
            .get("updatedAt")
            .and_then(json_safe_non_neg_i64)
            .is_none()
    {
        return false;
    }
    true
}

pub(crate) fn has_pending_remote_stops(task: &Map<String, Value>) -> bool {
    task.get("pendingRemoteStops")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
}

pub(crate) fn local_step_session_ids(task: &Map<String, Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
        for round in rounds {
            if round
                .get("hostId")
                .and_then(Value::as_str)
                .is_some_and(|h| !h.is_empty())
            {
                continue;
            }
            if let Some(sid) = round
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                && seen.insert(sid.to_owned())
            {
                out.push(sid.to_owned());
            }
        }
    }
    out
}

pub(crate) fn has_unremoved_branch_worktree(task: &Map<String, Value>) -> bool {
    task.get("lanes")
        .and_then(Value::as_array)
        .is_some_and(|lanes| {
            lanes.iter().any(|lane| {
                let Some(lobj) = lane.as_object() else {
                    return false;
                };
                lobj.get("id").and_then(Value::as_str) != Some("main")
                    && lobj.get("state").and_then(Value::as_str) != Some("removed")
                    && lobj.get("worktree").is_some_and(|w| !w.is_null())
            })
        })
}

// ---------------------------------------------------------------------------
// Sanitization helpers matching live-tasks.ts
// ---------------------------------------------------------------------------

fn sanitize_line(value: Option<&Value>, max_len: usize) -> Option<String> {
    let raw = value?.as_str()?;
    // Collapse runs of CR/LF/TAB into a single space, matching `.replace(/[\r\n\t]+/g, ' ').trim()`.
    let mut normalized = String::with_capacity(raw.len());
    let mut prev_from_ws = false;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            if !prev_from_ws {
                normalized.push(' ');
                prev_from_ws = true;
            }
        } else {
            normalized.push(ch);
            prev_from_ws = false;
        }
    }
    let trimmed = normalized.trim();
    if trimmed.is_empty() || has_control_chars(trimmed) {
        return None;
    }
    Some(truncate_utf16_ellipsis(trimmed, max_len))
}

fn sanitize_str_line(raw: &str, max_len: usize) -> Option<String> {
    sanitize_line(Some(&Value::String(raw.to_owned())), max_len)
}

fn sanitize_multiline(value: Option<&Value>, max_len: usize) -> Option<String> {
    let raw = value?.as_str()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_forbidden_multiline_chars(trimmed) {
        return None;
    }
    Some(truncate_utf16_ellipsis(trimmed, max_len))
}

fn sanitize_agent_id(value: Option<&Value>) -> Option<String> {
    let id = sanitize_line(value, MAX_ID_CHARS)?;
    if is_fake_agent(Some(&id), None) {
        return None;
    }
    Some(id)
}

fn step_mode_of(step: &Map<String, Value>) -> &'static str {
    if let Some(mode) = step.get("mode").and_then(Value::as_str) {
        match mode {
            "auto" => return "auto",
            "input" => return "input",
            "collab" => return "collab",
            "review" => return "review",
            _ => {}
        }
    }
    if step.get("by").and_then(Value::as_str) == Some("you") {
        return "input";
    }
    if step.get("youReview").and_then(Value::as_bool) == Some(true) {
        return "review";
    }
    if step.get("interactive").and_then(Value::as_bool) == Some(true) {
        return "collab";
    }
    "auto"
}

fn step_index_of(steps: &[Value], step_id: &str) -> Option<usize> {
    steps
        .iter()
        .position(|s| s.get("id").and_then(Value::as_str) == Some(step_id))
}

fn is_back_arrow(steps: &[Value], from: &str, outcome: &Map<String, Value>) -> bool {
    let Some(at) = step_index_of(steps, from) else {
        return false;
    };
    outcome
        .get("to")
        .and_then(Value::as_array)
        .is_some_and(|targets| {
            targets.iter().any(|t| {
                t.as_str()
                    .and_then(|tid| step_index_of(steps, tid))
                    .is_some_and(|idx| idx <= at)
            })
        })
}

fn lane_branch(task: &Map<String, Value>, lane_id: &str) -> Option<String> {
    task.get("lanes")
        .and_then(Value::as_array)?
        .iter()
        .find(|l| l.get("id").and_then(Value::as_str) == Some(lane_id))
        .and_then(|l| l.get("worktree"))
        .and_then(|w| w.get("branch"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn agent_merges(task: &Map<String, Value>) -> bool {
    let Some(ending) = task.get("ending").and_then(Value::as_object) else {
        return false;
    };
    if ending.get("byAgent").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    let Some(round_id) = ending.get("roundId").and_then(Value::as_str) else {
        return false;
    };
    task.get("rounds")
        .and_then(Value::as_array)
        .and_then(|rounds| {
            rounds
                .iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(round_id))
        })
        .and_then(|r| r.get("state"))
        .and_then(Value::as_str)
        .is_some_and(is_working_round_state)
}

fn step_state(task: &Map<String, Value>, step_id: &str) -> &'static str {
    let waiting = task
        .get("waiting")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|w| w.get("stepId").and_then(Value::as_str) == Some(step_id))
        });
    let latest_round = task
        .get("rounds")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .rev()
                .find(|r| r.get("stepId").and_then(Value::as_str) == Some(step_id))
        });
    let breaker_tripped = task.get("status").and_then(Value::as_str) == Some("running")
        && task
            .get("circuitBreaker")
            .and_then(|cb| cb.get("tripped"))
            .is_some_and(|t| !t.is_null());

    if let Some(w) = waiting {
        let round_is_live = latest_round
            .and_then(|r| r.get("state"))
            .and_then(Value::as_str)
            .is_some_and(is_live_round_state);
        if !round_is_live {
            if breaker_tripped {
                return "needs_you";
            }
            let blocked_kind = w
                .get("blocked")
                .and_then(|b| b.get("kind"))
                .and_then(Value::as_str);
            if blocked_kind.is_some() && blocked_kind != Some("picking") {
                return "needs_you";
            }
            return "waiting";
        }
    }
    let Some(round) = latest_round.and_then(Value::as_object) else {
        return "not_reached";
    };
    if let Some(ending) = task.get("ending").and_then(Value::as_object)
        && ending.get("roundId").and_then(Value::as_str) == round.get("id").and_then(Value::as_str)
        && !agent_merges(task)
    {
        let has_conflicts = ending
            .get("conflicts")
            .and_then(Value::as_array)
            .is_some_and(|c| !c.is_empty());
        let has_err = ending.get("error").is_some_and(|e| !e.is_null());
        return if has_conflicts || has_err {
            "error"
        } else {
            "done"
        };
    }
    match round.get("state").and_then(Value::as_str).unwrap_or("") {
        "queued" => {
            if breaker_tripped {
                "needs_you"
            } else {
                "waiting"
            }
        }
        "starting" | "working" | "picking" => {
            let needs_user = round.get("pausedByCircuitBreaker").and_then(Value::as_bool)
                == Some(true)
                || round.get("asking").and_then(Value::as_bool) == Some(true)
                || round.get("limited").is_some_and(|l| !l.is_null())
                || round.get("awaitingUser").and_then(Value::as_bool) == Some(true)
                || round.get("question").is_some_and(|q| !q.is_null());
            if needs_user { "needs_you" } else { "running" }
        }
        "reviewing" | "person" => "needs_you",
        "stuck" => "error",
        "done" => "done",
        _ => "not_reached",
    }
}

fn needs_of(task: &Map<String, Value>) -> Vec<Value> {
    if task.get("status").and_then(Value::as_str) != Some("running") {
        return Vec::new();
    }
    let mut needs = Vec::new();
    if let Some(cb) = task.get("circuitBreaker").and_then(Value::as_object)
        && let Some(tripped) = cb.get("tripped").and_then(Value::as_object)
    {
        let focus_step = task
            .get("rounds")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .rev()
                    .find(|r| {
                        r.get("pausedByCircuitBreaker").and_then(Value::as_bool) == Some(true)
                    })
                    .and_then(|r| r.get("stepId").and_then(Value::as_str))
            })
            .or_else(|| {
                task.get("waiting")
                    .and_then(Value::as_array)
                    .and_then(|w| w.first())
                    .and_then(|w| w.get("stepId").and_then(Value::as_str))
            })
            .or_else(|| {
                task.get("rounds")
                    .and_then(Value::as_array)
                    .and_then(|r| r.last())
                    .and_then(|r| r.get("stepId").and_then(Value::as_str))
            })
            .or_else(|| {
                task.get("workflow")
                    .and_then(|w| w.get("steps"))
                    .and_then(Value::as_array)
                    .and_then(|s| s.first())
                    .and_then(|s| s.get("id").and_then(Value::as_str))
            })
            .unwrap_or("");
        if let Some(step_id) = sanitize_str_line(focus_step, MAX_ID_CHARS)
            && let Some(reason) = tripped
                .get("kind")
                .and_then(Value::as_str)
                .filter(|k| is_breaker_kind(k))
        {
            needs.push(json!({
                "kind": "circuit_breaker",
                "stepId": step_id,
                "reason": reason,
                "rounds": tripped.get("rounds").and_then(json_safe_non_neg_i64).unwrap_or(0),
                "elapsedMs": tripped.get("elapsedMs").and_then(json_safe_non_neg_i64).unwrap_or(0),
                "limit": tripped.get("limit").and_then(json_safe_pos_i64).unwrap_or(1),
                "maxRounds": cb.get("maxRounds").and_then(json_safe_pos_i64),
                "maxDurationMinutes": cb.get("maxDurationMinutes").and_then(json_safe_pos_i64),
            }));
        }
    }

    let ending = task.get("ending").and_then(Value::as_object);
    let end_merge = ending.is_some_and(|e| {
        (e.get("conflicts")
            .and_then(Value::as_array)
            .is_some_and(|c| !c.is_empty())
            || e.get("error").is_some_and(|err| !err.is_null()))
            && !agent_merges(task)
    });
    let ending_round_id = ending.and_then(|e| e.get("roundId").and_then(Value::as_str));

    if let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
        for round in rounds {
            let Some(robj) = round.as_object() else {
                continue;
            };
            let rid = robj.get("id").and_then(Value::as_str).unwrap_or("");
            if end_merge && Some(rid) == ending_round_id {
                continue;
            }
            let Some(step_id) = sanitize_line(robj.get("stepId"), MAX_ID_CHARS) else {
                continue;
            };
            let state = robj.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "person" || state == "reviewing" {
                if let Some(round_id) = sanitize_line(robj.get("id"), MAX_ID_CHARS) {
                    needs.push(json!({
                        "kind": if state == "person" { "person" } else { "review" },
                        "stepId": step_id,
                        "roundId": round_id,
                    }));
                }
            } else if state == "stuck"
                && let Some(stuck) = robj.get("stuck").and_then(Value::as_object)
                && let Some(round_id) = sanitize_line(robj.get("id"), MAX_ID_CHARS)
                && let Some(reason) = stuck
                    .get("reason")
                    .and_then(Value::as_str)
                    .filter(|r| is_stuck_reason(r))
            {
                let mut n = Map::new();
                n.insert("kind".into(), json!("stuck"));
                n.insert("stepId".into(), json!(step_id));
                n.insert("roundId".into(), json!(round_id));
                n.insert("reason".into(), json!(reason));
                if let Some(detail) = sanitize_line(stuck.get("detail"), MAX_DETAIL_CHARS) {
                    n.insert("detail".into(), json!(detail));
                }
                needs.push(Value::Object(n));
            } else if is_working_round_state(state)
                && let Some(limited) = robj.get("limited").and_then(Value::as_object)
            {
                if let Some(projected) = project_blocked_need(&step_id, limited) {
                    needs.push(projected);
                }
            } else if is_working_round_state(state)
                && (robj.get("asking").and_then(Value::as_bool) == Some(true)
                    || robj.get("question").is_some_and(|q| !q.is_null()))
                && let Some(round_id) = sanitize_line(robj.get("id"), MAX_ID_CHARS)
                && let Some(session_id) = sanitize_line(robj.get("sessionId"), MAX_ID_CHARS)
            {
                let mut n = Map::new();
                n.insert("kind".into(), json!("asking"));
                n.insert("stepId".into(), json!(step_id));
                n.insert("roundId".into(), json!(round_id));
                n.insert("sessionId".into(), json!(session_id));
                if let Some(host) = sanitize_line(robj.get("hostName"), STEP_HOST_CHARS) {
                    n.insert("hostName".into(), json!(host));
                }
                if let Some(q) = sanitize_multiline(robj.get("question"), QUESTION_CHARS) {
                    n.insert("question".into(), json!(q));
                }
                needs.push(Value::Object(n));
            }
        }
    }

    if let Some(waiting) = task.get("waiting").and_then(Value::as_array) {
        for entry in waiting {
            let Some(wobj) = entry.as_object() else {
                continue;
            };
            let Some(blocked) = wobj.get("blocked").and_then(Value::as_object) else {
                continue;
            };
            if blocked.get("kind").and_then(Value::as_str) == Some("picking") {
                continue;
            }
            if let Some(step_id) = sanitize_line(wobj.get("stepId"), MAX_ID_CHARS)
                && let Some(projected) = project_blocked_need(&step_id, blocked)
            {
                needs.push(projected);
            }
        }
    }

    if end_merge && let Some(eobj) = ending {
        let step_id = task
            .get("rounds")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|r| r.get("id").and_then(Value::as_str) == ending_round_id)
            })
            .and_then(|r| sanitize_line(r.get("stepId"), MAX_ID_CHARS));
        if let Some(sid) = step_id {
            let conflicts: Vec<Value> = eobj
                .get("conflicts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| sanitize_line(Some(c), MAX_DISPLAY_CHARS))
                        .take(MAX_CONFLICTS)
                        .map(|s| json!(s))
                        .collect()
                })
                .unwrap_or_default();
            let mut n = Map::new();
            n.insert("kind".into(), json!("end_merge"));
            n.insert("stepId".into(), json!(sid));
            n.insert("conflicts".into(), Value::Array(conflicts));
            if let Some(err) = sanitize_line(eobj.get("error"), MAX_DETAIL_CHARS) {
                n.insert("error".into(), json!(err));
            }
            needs.push(Value::Object(n));
        }
    }

    needs.truncate(MAX_NEEDS);
    needs
}

fn project_blocked_need(step_id: &str, reason: &Map<String, Value>) -> Option<Value> {
    let reason_kind = reason.get("kind").and_then(Value::as_str)?;
    let mut n = Map::new();
    n.insert("kind".into(), json!("blocked"));
    n.insert("stepId".into(), json!(step_id));
    n.insert("reasonKind".into(), json!(reason_kind));
    if let Some(agent_id) = sanitize_agent_id(reason.get("agentId")) {
        n.insert("agentId".into(), json!(agent_id));
    }
    if let Some(resets_at) = reason.get("resetsAt").and_then(json_safe_non_neg_i64) {
        n.insert("resetsAt".into(), json!(resets_at));
    }
    if let Some(why) = sanitize_line(reason.get("why"), 40) {
        n.insert("why".into(), json!(why));
    }
    if let Some(missing) = reason.get("missing").and_then(Value::as_array) {
        let projected: Vec<Value> = missing
            .iter()
            .filter_map(|m| sanitize_line(Some(m), MAX_DISPLAY_CHARS))
            .take(MAX_MISSING_TOOLS)
            .map(|s| json!(s))
            .collect();
        if !projected.is_empty() {
            n.insert("missing".into(), Value::Array(projected));
        }
    }
    if let Some(host) = sanitize_line(reason.get("host"), STEP_HOST_CHARS) {
        n.insert("host".into(), json!(host));
    }
    if let Some(conflict) = sanitize_line(reason.get("conflict"), 40) {
        n.insert("conflict".into(), json!(conflict));
    }
    if let Some(issues) = reason.get("issues").and_then(Value::as_array) {
        let mut projected = Vec::new();
        for item in issues.iter().take(MAX_POOL_ISSUES) {
            let Some(iobj) = item.as_object() else {
                continue;
            };
            let Some(i_agent) = sanitize_agent_id(iobj.get("agentId")) else {
                continue;
            };
            let Some(i_why) = sanitize_line(iobj.get("why"), 40) else {
                continue;
            };
            let mut pi = Map::new();
            pi.insert("agentId".into(), json!(i_agent));
            if let Some(model) = sanitize_line(iobj.get("model"), AUTO_MODEL_ID_CHARS) {
                pi.insert("model".into(), json!(model));
            }
            pi.insert("why".into(), json!(i_why));
            if let Some(resets) = iobj.get("resetsAt").and_then(json_safe_non_neg_i64) {
                pi.insert("resetsAt".into(), json!(resets));
            }
            projected.push(Value::Object(pi));
        }
        if !projected.is_empty() {
            n.insert("issues".into(), Value::Array(projected));
        }
    }
    Some(Value::Object(n))
}

/// Projects a persisted `TaskRecord` directly to `WireTaskSummary` matching
/// `views.ts::summaryOf` + `live-tasks.ts::projectTaskSummary`.
pub(crate) fn project_task_summary(
    task: &Map<String, Value>,
    authorized_projects: &[String],
    locale: &str,
) -> Option<Value> {
    let id = sanitize_line(task.get("id"), MAX_ID_CHARS)?;
    let title = sanitize_line(task.get("title"), TASK_TITLE_CHARS)?;
    let workflow_id = sanitize_line(task.get("workflowId"), WORKFLOW_ID_CHARS)?;
    let workflow_name = sanitize_line(task.get("workflowName"), WORKFLOW_NAME_CHARS)?;
    let status = task
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| is_task_status(s))?;
    let created_at = task.get("createdAt").and_then(json_safe_non_neg_i64)?;
    let updated_at = task.get("updatedAt").and_then(json_safe_non_neg_i64)?;
    let workflow = task.get("workflow").and_then(Value::as_object)?;
    let wf_steps = workflow.get("steps").and_then(Value::as_array)?;
    let rounds = task.get("rounds").and_then(Value::as_array)?;

    // Agents list & fake-agent-only filter (matching views.ts + live-tasks.ts).
    let mut raw_agents: Vec<&str> = Vec::new();
    for round in rounds {
        if let Some(aid) = round
            .get("by")
            .and_then(|b| b.get("agentId"))
            .and_then(Value::as_str)
            && !raw_agents.contains(&aid)
        {
            raw_agents.push(aid);
        }
    }
    if !raw_agents.is_empty() && raw_agents.iter().all(|a| is_fake_agent(Some(*a), None)) {
        return None;
    }
    let mut agents = Vec::new();
    for aid in raw_agents {
        if let Some(clean) = sanitize_agent_id(Some(&Value::String(aid.to_owned())))
            && !agents.contains(&clean)
        {
            agents.push(clean);
        }
    }

    // Steps projection.
    let mut steps = Vec::new();
    let mut step_ids = HashSet::new();
    for step in wf_steps.iter().take(MAX_WORKFLOW_STEPS) {
        let Some(sobj) = step.as_object() else {
            continue;
        };
        let Some(sid) = sanitize_line(sobj.get("id"), MAX_ID_CHARS) else {
            continue;
        };
        let Some(raw_name) = sanitize_line(sobj.get("name"), MAX_DISPLAY_CHARS) else {
            continue;
        };
        let step_rounds: Vec<&Map<String, Value>> = rounds
            .iter()
            .filter_map(Value::as_object)
            .filter(|r| r.get("stepId").and_then(Value::as_str) == Some(sid.as_str()))
            .collect();
        let last = step_rounds.last().copied();

        // Deduplicated round sessions in chronological order.
        let mut round_session_order: Vec<String> = Vec::new();
        let mut round_session_meta: HashMap<String, &Map<String, Value>> = HashMap::new();
        for r in &step_rounds {
            if let Some(sess_id) = r
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if !round_session_meta.contains_key(sess_id) {
                    round_session_order.push(sess_id.to_owned());
                }
                round_session_meta.insert(sess_id.to_owned(), *r);
            }
        }
        let latest_with_session = round_session_order
            .last()
            .and_then(|sid_key| round_session_meta.get(sid_key).copied());

        let effective_host_id = last
            .and_then(|r| r.get("hostId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                latest_with_session
                    .and_then(|r| r.get("hostId"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            });
        let raw_agent = last
            .and_then(|r| r.get("by"))
            .and_then(|b| b.get("agentId"))
            .and_then(Value::as_str)
            .or_else(|| {
                latest_with_session
                    .and_then(|r| r.get("by"))
                    .and_then(|b| b.get("agentId"))
                    .and_then(Value::as_str)
            });
        let effective_session_id = last
            .and_then(|r| r.get("sessionId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                latest_with_session
                    .and_then(|r| r.get("sessionId"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            });

        let mut local_round_session_ids = Vec::new();
        let mut seen_rs = HashSet::new();
        let tail_start = round_session_order.len().saturating_sub(MAX_ROUNDS);
        for sess_id in &round_session_order[tail_start..] {
            if let Some(rmeta) = round_session_meta.get(sess_id) {
                let r_host = rmeta
                    .get("hostId")
                    .and_then(Value::as_str)
                    .is_some_and(|h| !h.is_empty());
                let r_agent = rmeta
                    .get("by")
                    .and_then(|b| b.get("agentId"))
                    .and_then(Value::as_str);
                if r_host || is_fake_agent(r_agent, None) {
                    continue;
                }
                if let Some(clean) = sanitize_str_line(sess_id, MAX_ID_CHARS)
                    && seen_rs.insert(clean.clone())
                {
                    local_round_session_ids.push(clean);
                }
            }
        }

        let localized_name = step_name(workflow, &sid, locale);
        let display_name = if localized_name != raw_name {
            sanitize_str_line(&localized_name, MAX_DISPLAY_CHARS)
        } else {
            None
        };
        let prefix = sanitize_str_line(&step_prefix_of(workflow, &sid, locale), MAX_DISPLAY_CHARS);
        let mode = step_mode_of(sobj);
        let state = step_state(task, &sid);
        let question = if status == "running" {
            last.and_then(|r| sanitize_multiline(r.get("question"), QUESTION_CHARS))
        } else {
            None
        };
        let agent_id = raw_agent.and_then(|a| sanitize_agent_id(Some(&Value::String(a.into()))));
        let session_id = if effective_host_id.is_some() || is_fake_agent(raw_agent, None) {
            None
        } else {
            effective_session_id.and_then(|s| sanitize_str_line(s, MAX_ID_CHARS))
        };
        let started_at = step_rounds
            .first()
            .and_then(|r| r.get("startedAt"))
            .and_then(json_safe_non_neg_i64);
        let round_started_at = if step_rounds.len() > 1 {
            last.and_then(|r| r.get("startedAt"))
                .and_then(json_safe_non_neg_i64)
        } else {
            None
        };
        let ended_at = last
            .and_then(|r| r.get("endedAt"))
            .and_then(json_safe_non_neg_i64);

        let mut sw = Map::new();
        sw.insert("id".into(), json!(sid));
        sw.insert("name".into(), json!(raw_name));
        if let Some(dn) = display_name {
            sw.insert("displayName".into(), json!(dn));
        }
        if let Some(rs) = round_started_at {
            sw.insert("roundStartedAt".into(), json!(rs));
        }
        if !local_round_session_ids.is_empty() {
            sw.insert(
                "roundSessionIds".into(),
                Value::Array(
                    local_round_session_ids
                        .into_iter()
                        .map(|s| json!(s))
                        .collect(),
                ),
            );
        }
        if let Some(p) = prefix {
            sw.insert("prefix".into(), json!(p));
        }
        sw.insert("mode".into(), json!(mode));
        sw.insert("state".into(), json!(state));
        if let Some(q) = question {
            sw.insert("question".into(), json!(q));
        }
        sw.insert("rounds".into(), json!(step_rounds.len()));
        if let Some(aid) = agent_id {
            sw.insert("agentId".into(), json!(aid));
        }
        if let Some(sess) = session_id {
            sw.insert("sessionId".into(), json!(sess));
        }
        if let Some(st) = started_at {
            sw.insert("startedAt".into(), json!(st));
        }
        if let Some(en) = ended_at {
            sw.insert("endedAt".into(), json!(en));
        }
        step_ids.insert(sid);
        steps.push(Value::Object(sw));
    }

    let step_done = steps
        .iter()
        .filter(|s| s.get("state").and_then(Value::as_str) == Some("done"))
        .count();

    // Summary edges.
    let arrows = task.get("arrows").and_then(Value::as_object);
    let send_back_limit = workflow
        .get("sendBackLimit")
        .and_then(json_safe_non_neg_i64);
    let mut edges = Vec::new();
    for step in wf_steps.iter().take(MAX_WORKFLOW_STEPS) {
        let Some(sobj) = step.as_object() else {
            continue;
        };
        let Some(from) = sanitize_line(sobj.get("id"), MAX_ID_CHARS) else {
            continue;
        };
        if !step_ids.contains(&from) {
            continue;
        }
        let Some(outcomes) = sobj.get("outcomes").and_then(Value::as_array) else {
            continue;
        };
        for outcome in outcomes {
            if edges.len() >= MAX_WORKFLOW_STEPS * MAX_WORKFLOW_STEPS {
                break;
            }
            let Some(oobj) = outcome.as_object() else {
                continue;
            };
            let Some(oname) = sanitize_line(oobj.get("name"), MAX_OUTCOME_CHARS) else {
                continue;
            };
            let mut to = Vec::new();
            if let Some(targets) = oobj.get("to").and_then(Value::as_array) {
                for target in targets.iter().take(MAX_WORKFLOW_STEPS) {
                    if let Some(tid) = target.as_str()
                        && step_ids.contains(tid)
                        && !to.iter().any(|existing| existing == tid)
                    {
                        to.push(tid.to_owned());
                    }
                }
            }
            let end = oobj
                .get("end")
                .and_then(Value::as_str)
                .filter(|e| matches!(*e, "done" | "dropped"));
            if to.is_empty() && end.is_none() {
                continue;
            }
            let back = is_back_arrow(wf_steps, &from, oobj);
            let arrow_key = format!("{from}/{oname}");
            let taken = arrows
                .and_then(|a| a.get(&arrow_key))
                .and_then(json_safe_non_neg_i64)
                .unwrap_or(0);
            let localized_label = outcome_name(workflow, &from, &oname, locale);
            let label = if localized_label != oname {
                sanitize_str_line(&localized_label, MAX_DISPLAY_CHARS)
            } else {
                None
            };
            let limit = if back {
                oobj.get("limit")
                    .and_then(json_safe_non_neg_i64)
                    .or(send_back_limit)
            } else {
                None
            };

            let mut ew = Map::new();
            ew.insert("from".into(), json!(from));
            ew.insert("outcome".into(), json!(oname));
            ew.insert(
                "to".into(),
                Value::Array(to.into_iter().map(|t| json!(t)).collect()),
            );
            if let Some(lbl) = label {
                ew.insert("label".into(), json!(lbl));
            }
            if let Some(e) = end {
                ew.insert("end".into(), json!(e));
            }
            ew.insert("back".into(), json!(back));
            ew.insert("taken".into(), json!(taken));
            if let Some(lim) = limit {
                ew.insert("limit".into(), json!(lim));
            }
            edges.push(Value::Object(ew));
        }
    }

    let needs = needs_of(task);
    let mut need_kinds = Vec::new();
    for need in &needs {
        let kind = if need.get("question").is_some() {
            "question"
        } else {
            need.get("kind").and_then(Value::as_str).unwrap_or("")
        };
        if let Some(clean) = sanitize_str_line(kind, 40)
            && !need_kinds.contains(&clean)
        {
            need_kinds.push(clean);
        }
    }
    let error = needs.iter().any(|n| {
        matches!(
            n.get("kind").and_then(Value::as_str),
            Some("stuck" | "end_merge")
        )
    });
    let breaker_tripped = task
        .get("circuitBreaker")
        .and_then(|cb| cb.get("tripped"))
        .is_some_and(|t| !t.is_null());
    let running = !breaker_tripped
        && rounds.iter().any(|r| {
            let state = r.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "queued" {
                return true;
            }
            is_working_round_state(state)
                && r.get("limited").is_none_or(Value::is_null)
                && r.get("awaitingUser").and_then(Value::as_bool) != Some(true)
                && r.get("question").is_none_or(Value::is_null)
                && r.get("pausedByCircuitBreaker").and_then(Value::as_bool) != Some(true)
        });

    let at = rounds
        .iter()
        .filter_map(|r| {
            r.get("stepId")
                .and_then(Value::as_str)
                .and_then(|sid| step_index_of(wf_steps, sid))
        })
        .max()
        .map(|idx| idx + 1);

    let raw_project_path = task
        .get("projectPath")
        .and_then(Value::as_str)
        .unwrap_or("");
    let project_path = resolve_authorized_project(authorized_projects, raw_project_path);
    let project_name = if raw_project_path.trim().is_empty() || has_control_chars(raw_project_path)
    {
        String::new()
    } else {
        sanitize_str_line(&folder_basename(raw_project_path.trim()), MAX_DISPLAY_CHARS)
            .unwrap_or_default()
    };

    let branch = lane_branch(task, "main").and_then(|b| sanitize_str_line(&b, MAX_BRANCH_CHARS));
    let workflow_short = sanitize_str_line(
        &workflow_short_name(workflow, locale),
        WORKFLOW_SHORT_NAME_CHARS,
    );
    let end = task
        .get("end")
        .and_then(Value::as_str)
        .filter(|e| matches!(*e, "done" | "dropped"));
    let pinned = task.get("pinnedAt").is_some_and(|v| !v.is_null());
    let archived_at = task.get("archivedAt").and_then(json_safe_non_neg_i64);
    let archived = task.get("archivedAt").is_some_and(|v| !v.is_null());
    let unread = task.get("unread").and_then(Value::as_bool) == Some(true);
    let manual_unread = task.get("manualUnread").and_then(Value::as_bool) == Some(true);
    let from_session_id = task
        .get("from")
        .and_then(Value::as_object)
        .and_then(|f| sanitize_line(f.get("sessionId"), MAX_ID_CHARS));
    let ended_at = task.get("endedAt").and_then(json_safe_non_neg_i64);

    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    if let Some(pp) = project_path {
        out.insert("projectPath".into(), json!(pp));
    }
    out.insert("projectName".into(), json!(project_name));
    out.insert("title".into(), json!(title));
    out.insert("workflowId".into(), json!(workflow_id));
    out.insert("workflowName".into(), json!(workflow_name));
    if let Some(ws) = workflow_short {
        out.insert("workflowShortName".into(), json!(ws));
    }
    out.insert("status".into(), json!(status));
    if let Some(e) = end {
        out.insert("end".into(), json!(e));
    }
    if let Some(a) = at {
        out.insert("at".into(), json!(a));
    }
    out.insert("stepTotal".into(), json!(steps.len()));
    out.insert("stepDone".into(), json!(step_done));
    out.insert("needsYou".into(), json!(!needs.is_empty()));
    out.insert(
        "needKinds".into(),
        Value::Array(need_kinds.into_iter().map(|k| json!(k)).collect()),
    );
    out.insert("error".into(), json!(error));
    out.insert("running".into(), json!(running));
    if let Some(b) = branch {
        out.insert("branch".into(), json!(b));
    }
    out.insert(
        "agents".into(),
        Value::Array(agents.into_iter().map(|a| json!(a)).collect()),
    );
    out.insert("pinned".into(), json!(pinned));
    out.insert("archived".into(), json!(archived));
    if let Some(aa) = archived_at {
        out.insert("archivedAt".into(), json!(aa));
    }
    out.insert("unread".into(), json!(unread));
    if manual_unread {
        out.insert("manualUnread".into(), json!(true));
    }
    if let Some(fs) = from_session_id {
        out.insert("fromSessionId".into(), json!(fs));
    }
    out.insert("createdAt".into(), json!(created_at));
    out.insert("updatedAt".into(), json!(updated_at));
    if let Some(ea) = ended_at {
        out.insert("endedAt".into(), json!(ea));
    }
    out.insert("steps".into(), Value::Array(steps));
    out.insert("edges".into(), Value::Array(edges));
    if let Some(lim) = send_back_limit {
        out.insert("sendBackLimit".into(), json!(lim));
    }
    Some(Value::Object(out))
}

fn project_step_pick(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let agent_id = sanitize_agent_id(obj.get("agentId"))?;
    let model = sanitize_line(obj.get("model"), AUTO_MODEL_ID_CHARS);
    let effort = sanitize_line(obj.get("effort"), MAX_EFFORT_CHARS);
    let host = sanitize_line(obj.get("host"), STEP_HOST_CHARS);
    let project = sanitize_line(obj.get("project"), 240);
    let perm = obj
        .get("permissionMode")
        .and_then(Value::as_str)
        .filter(|s| is_workflow_permission_mode(s));

    let mut out = Map::new();
    out.insert("agentId".into(), json!(agent_id));
    out.insert(
        "model".into(),
        model.map(Value::String).unwrap_or(Value::Null),
    );
    out.insert(
        "effort".into(),
        effort.map(Value::String).unwrap_or(Value::Null),
    );
    if let Some(fast) = obj.get("fast").and_then(Value::as_bool) {
        out.insert("fast".into(), json!(fast));
    }
    if let Some(h) = host {
        out.insert("host".into(), json!(h));
    }
    if let Some(p) = project {
        out.insert("project".into(), json!(p));
    }
    if let Some(pm) = perm {
        out.insert("permissionMode".into(), json!(pm));
    }
    Some(Value::Object(out))
}

fn project_workflow_step(
    step: &Map<String, Value>,
    workflow: &Map<String, Value>,
    locale: &str,
) -> Option<Value> {
    let id = sanitize_line(step.get("id"), MAX_ID_CHARS)?;
    let localized = sanitize_str_line(&step_name(workflow, &id, locale), MAX_DISPLAY_CHARS);
    let name = localized.or_else(|| sanitize_line(step.get("name"), MAX_DISPLAY_CHARS))?;
    let prefix = sanitize_str_line(&step_prefix_of(workflow, &id, locale), MAX_DISPLAY_CHARS);
    let by = match step.get("by").and_then(Value::as_str) {
        Some("you") => "you",
        _ => "agent",
    };
    let hand_in = match step.get("handIn").and_then(Value::as_str) {
        Some("document") => "document",
        Some("outcome") => "outcome",
        _ => "note",
    };
    let mode = step_mode_of(step);
    let prompt =
        sanitize_multiline(step.get("prompt"), MAX_PROMPT_PREVIEW_CHARS).unwrap_or_default();

    let mut outcomes = Vec::new();
    if let Some(raw_outcomes) = step.get("outcomes").and_then(Value::as_array) {
        for outcome in raw_outcomes.iter().take(12) {
            let Some(oobj) = outcome.as_object() else {
                continue;
            };
            let Some(oname) = sanitize_line(oobj.get("name"), MAX_OUTCOME_CHARS) else {
                continue;
            };
            let olabel = sanitize_str_line(
                &outcome_name(workflow, &id, &oname, locale),
                MAX_DISPLAY_CHARS,
            )
            .unwrap_or_else(|| oname.clone());
            let to: Vec<Value> = oobj
                .get("to")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|t| sanitize_line(Some(t), MAX_ID_CHARS))
                        .map(|s| json!(s))
                        .collect()
                })
                .unwrap_or_default();
            let end = oobj
                .get("end")
                .and_then(Value::as_str)
                .filter(|e| matches!(*e, "done" | "dropped"));
            let mut ow = Map::new();
            ow.insert("name".into(), json!(oname));
            ow.insert("label".into(), json!(olabel));
            ow.insert("to".into(), Value::Array(to));
            if let Some(e) = end {
                ow.insert("end".into(), json!(e));
            }
            outcomes.push(Value::Object(ow));
        }
    }

    let input = step.get("input").and_then(Value::as_object).map(|iobj| {
        let mut iw = Map::new();
        if let Some(ph) = sanitize_line(iobj.get("placeholder"), STEP_INPUT_PLACEHOLDER_CHARS) {
            iw.insert("placeholder".into(), json!(ph));
        }
        let required = iobj.get("required").and_then(Value::as_bool) != Some(false);
        iw.insert("required".into(), json!(required));
        if let Some(choices) = iobj.get("choices").and_then(Value::as_array) {
            let clean: Vec<Value> = choices
                .iter()
                .filter_map(|c| sanitize_line(Some(c), STEP_INPUT_CHOICE_CHARS))
                .take(MAX_STEP_INPUT_CHOICES)
                .map(|s| json!(s))
                .collect();
            if !clean.is_empty() {
                iw.insert("choices".into(), Value::Array(clean));
            }
        }
        Value::Object(iw)
    });

    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("name".into(), json!(name));
    if let Some(p) = prefix {
        out.insert("prefix".into(), json!(p));
    }
    out.insert("mode".into(), json!(mode));
    out.insert("by".into(), json!(by));
    out.insert("handIn".into(), json!(hand_in));
    out.insert(
        "youReview".into(),
        json!(step.get("youReview").and_then(Value::as_bool) == Some(true)),
    );
    out.insert("prompt".into(), json!(prompt));
    out.insert("outcomes".into(), Value::Array(outcomes));
    if let Some(inp) = input {
        out.insert("input".into(), inp);
    }
    if let Some(host) = sanitize_line(step.get("host"), STEP_HOST_CHARS) {
        out.insert("host".into(), json!(host));
    }
    Some(Value::Object(out))
}

fn project_round(task: &Map<String, Value>, round: &Map<String, Value>) -> Option<Value> {
    let id = sanitize_line(round.get("id"), MAX_ID_CHARS)?;
    let step_id = sanitize_line(round.get("stepId"), MAX_ID_CHARS)?;
    let state = round
        .get("state")
        .and_then(Value::as_str)
        .filter(|s| is_round_state(s))?;
    let queued_at = round.get("queuedAt").and_then(json_safe_non_neg_i64)?;
    let n = round.get("n").and_then(json_safe_pos_i64).unwrap_or(1);
    let pick = round.get("by").and_then(project_step_pick);
    let session_id = sanitize_line(round.get("sessionId"), MAX_ID_CHARS);
    let host_name = sanitize_line(round.get("hostName"), STEP_HOST_CHARS);
    let branch = round
        .get("lane")
        .and_then(Value::as_str)
        .and_then(|l| lane_branch(task, l))
        .and_then(|b| sanitize_str_line(&b, MAX_BRANCH_CHARS));
    let started_at = round.get("startedAt").and_then(json_safe_non_neg_i64);
    let ended_at = round.get("endedAt").and_then(json_safe_non_neg_i64);
    let outcome = sanitize_line(round.get("outcome"), MAX_OUTCOME_CHARS);
    let note = sanitize_multiline(round.get("note"), MAX_PROMPT_PREVIEW_CHARS);
    let question = sanitize_multiline(round.get("question"), QUESTION_CHARS);

    let document = round
        .get("document")
        .and_then(Value::as_object)
        .and_then(|d| {
            let artifact_id = sanitize_line(d.get("artifactId"), MAX_ID_CHARS)?;
            let title = sanitize_line(d.get("title"), DELIVERABLE_TITLE_CHARS)?;
            let version = d.get("version").and_then(json_safe_pos_i64)?;
            Some(json!({ "artifactId": artifact_id, "version": version, "title": title }))
        });

    let sent_back = round
        .get("sentBack")
        .and_then(Value::as_object)
        .and_then(|sb| {
            let sb_step = sanitize_line(sb.get("stepId"), MAX_ID_CHARS)?;
            let sb_round = sanitize_line(sb.get("roundId"), MAX_ID_CHARS)?;
            let sb_by = sb
                .get("by")
                .and_then(Value::as_str)
                .filter(|b| matches!(*b, "agent" | "person"))?;
            let comment_count = sb
                .get("comments")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            let count = sb.get("count").and_then(json_safe_non_neg_i64).unwrap_or(1);
            let limit = sb.get("limit").and_then(json_safe_non_neg_i64).unwrap_or(3);
            let mut out = Map::new();
            out.insert("stepId".into(), json!(sb_step));
            out.insert("roundId".into(), json!(sb_round));
            if let Some(sn) = sanitize_multiline(sb.get("note"), MAX_DETAIL_CHARS) {
                out.insert("note".into(), json!(sn));
            }
            out.insert("commentCount".into(), json!(comment_count));
            out.insert("by".into(), json!(sb_by));
            out.insert("count".into(), json!(count));
            out.insert("limit".into(), json!(limit));
            Some(Value::Object(out))
        });

    let stuck = round
        .get("stuck")
        .and_then(Value::as_object)
        .and_then(|st| {
            let reason = st
                .get("reason")
                .and_then(Value::as_str)
                .filter(|r| is_stuck_reason(r))?;
            let mut out = Map::new();
            out.insert("reason".into(), json!(reason));
            if let Some(detail) = sanitize_line(st.get("detail"), MAX_DETAIL_CHARS) {
                out.insert("detail".into(), json!(detail));
            }
            Some(Value::Object(out))
        });

    let user_input = round
        .get("userInput")
        .and_then(Value::as_object)
        .and_then(|ui| {
            let at = ui.get("at").and_then(json_safe_non_neg_i64)?;
            let mut out = Map::new();
            if let Some(text) = sanitize_multiline(ui.get("text"), MAX_DETAIL_CHARS) {
                out.insert("text".into(), json!(text));
            }
            if let Some(choice) = sanitize_line(ui.get("choice"), STEP_INPUT_CHOICE_CHARS) {
                out.insert("choice".into(), json!(choice));
            }
            out.insert("at".into(), json!(at));
            Some(Value::Object(out))
        });

    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("stepId".into(), json!(step_id));
    out.insert("n".into(), json!(n));
    out.insert("state".into(), json!(state));
    if let Some(pobj) = pick.as_ref().and_then(Value::as_object) {
        if let Some(aid) = pobj.get("agentId").and_then(Value::as_str) {
            out.insert("agentId".into(), json!(aid));
        }
        if let Some(model) = pobj.get("model").and_then(Value::as_str) {
            out.insert("model".into(), json!(model));
        }
        if let Some(effort) = pobj.get("effort").and_then(Value::as_str) {
            out.insert("effort".into(), json!(effort));
        }
    }
    if let Some(sid) = session_id {
        out.insert("sessionId".into(), json!(sid));
    }
    if let Some(hn) = host_name {
        out.insert("hostName".into(), json!(hn));
    }
    if let Some(b) = branch {
        out.insert("branch".into(), json!(b));
    }
    out.insert("queuedAt".into(), json!(queued_at));
    if let Some(sa) = started_at {
        out.insert("startedAt".into(), json!(sa));
    }
    if let Some(ea) = ended_at {
        out.insert("endedAt".into(), json!(ea));
    }
    if let Some(oc) = outcome {
        out.insert("outcome".into(), json!(oc));
    }
    if let Some(nt) = note {
        out.insert("note".into(), json!(nt));
    }
    if let Some(doc) = document {
        out.insert("document".into(), doc);
    }
    if let Some(sb) = sent_back {
        out.insert("sentBack".into(), sb);
    }
    if let Some(st) = stuck {
        out.insert("stuck".into(), st);
    }
    let asking = round.get("asking").and_then(Value::as_bool) == Some(true) || question.is_some();
    let awaiting_user =
        round.get("awaitingUser").and_then(Value::as_bool) == Some(true) || question.is_some();
    out.insert("asking".into(), json!(asking));
    out.insert("awaitingUser".into(), json!(awaiting_user));
    if let Some(q) = question {
        out.insert("question".into(), json!(q));
    }
    out.insert(
        "pausedByCircuitBreaker".into(),
        json!(round.get("pausedByCircuitBreaker").and_then(Value::as_bool) == Some(true)),
    );
    if let Some(ui) = user_input {
        out.insert("userInput".into(), ui);
    }
    Some(Value::Object(out))
}

fn deliverables_of(task: &Map<String, Value>, pull_requests: &[String]) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for url in pull_requests {
        if let Some(clean) = sanitize_http_url_no_creds(url, DELIVERABLE_URL_CHARS)
            && seen.insert(format!("pr:{clean}"))
        {
            out.push(json!({ "kind": "pull_request", "url": clean }));
        }
    }

    let wf_steps = task
        .get("workflow")
        .and_then(|w| w.get("steps"))
        .and_then(Value::as_array);
    let rounds = task.get("rounds").and_then(Value::as_array);
    let mut reported: Vec<&Map<String, Value>> = Vec::new();
    if let (Some(steps), Some(rounds_arr)) = (wf_steps, rounds) {
        for step in steps {
            let Some(sid) = step.get("id").and_then(Value::as_str) else {
                continue;
            };
            if let Some(round) = rounds_arr
                .iter()
                .rev()
                .filter_map(Value::as_object)
                .find(|r| {
                    r.get("stepId").and_then(Value::as_str) == Some(sid)
                        && r.get("outcome").is_some_and(|o| !o.is_null())
                })
            {
                reported.push(round);
            }
        }
    }

    for round in &reported {
        if let Some(delivs) = round.get("deliverables").and_then(Value::as_array) {
            for item in delivs {
                let Some(dobj) = item.as_object() else {
                    continue;
                };
                match dobj.get("kind").and_then(Value::as_str) {
                    Some("file") => {
                        let Some(path) = dobj.get("path").and_then(Value::as_str) else {
                            continue;
                        };
                        let Some(title) = sanitize_line(dobj.get("title"), DELIVERABLE_TITLE_CHARS)
                        else {
                            continue;
                        };
                        if seen.insert(format!("file:{path}")) {
                            let mut w = Map::new();
                            w.insert("kind".into(), json!("file"));
                            w.insert("title".into(), json!(title));
                            if let Some(detail) =
                                sanitize_line(dobj.get("detail"), DELIVERABLE_DETAIL_CHARS)
                            {
                                w.insert("detail".into(), json!(detail));
                            }
                            out.push(Value::Object(w));
                        }
                    }
                    Some("link") => {
                        let Some(raw_url) = dobj.get("url").and_then(Value::as_str) else {
                            continue;
                        };
                        let Some(url) = sanitize_http_url_no_creds(raw_url, DELIVERABLE_URL_CHARS)
                        else {
                            continue;
                        };
                        let Some(title) = sanitize_line(dobj.get("title"), DELIVERABLE_TITLE_CHARS)
                        else {
                            continue;
                        };
                        if seen.insert(format!("link:{raw_url}")) {
                            let mut w = Map::new();
                            w.insert("kind".into(), json!("link"));
                            w.insert("title".into(), json!(title));
                            w.insert("url".into(), json!(url));
                            if let Some(detail) =
                                sanitize_line(dobj.get("detail"), DELIVERABLE_DETAIL_CHARS)
                            {
                                w.insert("detail".into(), json!(detail));
                            }
                            out.push(Value::Object(w));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // Documents: latest version per artifactId, moved to the position of its latest reporting step.
    let mut doc_order: Vec<String> = Vec::new();
    let mut docs: HashMap<String, (i64, String)> = HashMap::new();
    for round in &reported {
        let Some(doc) = round.get("document").and_then(Value::as_object) else {
            continue;
        };
        let Some(aid) = sanitize_line(doc.get("artifactId"), MAX_ID_CHARS) else {
            continue;
        };
        let Some(title) = sanitize_line(doc.get("title"), DELIVERABLE_TITLE_CHARS) else {
            continue;
        };
        let Some(version) = doc.get("version").and_then(json_safe_pos_i64) else {
            continue;
        };
        if let Some((known_ver, _)) = docs.get(&aid)
            && *known_ver >= version
        {
            continue;
        }
        doc_order.retain(|existing| existing != &aid);
        doc_order.push(aid.clone());
        docs.insert(aid, (version, title));
    }
    for aid in doc_order {
        if let Some((version, title)) = docs.get(&aid)
            && seen.insert(format!("doc:{aid}"))
        {
            out.push(json!({
                "kind": "document",
                "artifactId": aid,
                "version": version,
                "title": title,
            }));
        }
    }

    out.truncate(MAX_DELIVERABLES);
    out
}

fn project_auto_pool(raw: Option<&Value>) -> Option<Value> {
    let v = raw?;
    if v.is_null() {
        return Some(Value::Null);
    }
    let arr = v.as_array()?;
    let mut out = Vec::new();
    for item in arr.iter().take(MAX_AUTO_MODEL_POOL) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(agent_id) = sanitize_agent_id(obj.get("agentId")) else {
            continue;
        };
        let Some(model) = sanitize_line(obj.get("model"), AUTO_MODEL_ID_CHARS) else {
            continue;
        };
        if is_agent_id(&agent_id) {
            out.push(json!({ "agentId": agent_id, "model": model }));
        }
    }
    Some(Value::Array(out))
}

/// Projects a persisted `TaskRecord` directly to `WireTaskView` matching
/// `views.ts::viewOf` + `live-tasks.ts::projectTaskView`.
pub(crate) fn project_task_view(
    task: &Map<String, Value>,
    authorized_projects: &[String],
    pull_requests: &[String],
    locale: &str,
    saved_workflow: Option<Value>,
) -> Option<Value> {
    let mut out = match project_task_summary(task, authorized_projects, locale)? {
        Value::Object(map) => map,
        _ => return None,
    };
    let workflow = task.get("workflow").and_then(Value::as_object)?;
    let wf_steps_raw = workflow.get("steps").and_then(Value::as_array)?;

    let wf_text = workflow_text(workflow, locale);
    if let Some(loc_name) = sanitize_str_line(&wf_text.name, WORKFLOW_NAME_CHARS) {
        out.insert("workflowName".into(), json!(loc_name));
    }
    if let Some(loc_short) = sanitize_str_line(wf_text.short_name.trim(), WORKFLOW_SHORT_NAME_CHARS)
    {
        out.insert("workflowShortName".into(), json!(loc_short));
    }

    let mut workflow_steps = Vec::new();
    let mut step_name_by_id = HashMap::new();
    for step in wf_steps_raw.iter().take(MAX_WORKFLOW_STEPS) {
        if let Some(sobj) = step.as_object()
            && let Some(projected) = project_workflow_step(sobj, workflow, locale)
        {
            if let (Some(id), Some(name)) = (
                projected.get("id").and_then(Value::as_str),
                projected.get("name").and_then(Value::as_str),
            ) {
                step_name_by_id.insert(id.to_owned(), name.to_owned());
            }
            workflow_steps.push(projected);
        }
    }

    // Align summary step names with localized workflowSteps names.
    if let Some(Value::Array(summary_steps)) = out.get_mut("steps") {
        for step in summary_steps {
            if let Some(sobj) = step.as_object_mut()
                && let Some(id) = sobj.get("id").and_then(Value::as_str)
                && let Some(localized) = step_name_by_id.get(id)
            {
                sobj.insert("name".into(), json!(localized));
            }
        }
    }

    let mut pins = Map::new();
    if let Some(raw_pins) = task.get("pins").and_then(Value::as_object) {
        for (step_id, pick) in raw_pins {
            if let Some(clean_step) = sanitize_str_line(step_id, MAX_ID_CHARS)
                && let Some(clean_pick) = project_step_pick(pick)
            {
                pins.insert(clean_step, clean_pick);
            }
        }
    }

    let mut notes = Vec::new();
    if let Some(raw_notes) = task.get("notes").and_then(Value::as_array) {
        let start = raw_notes.len().saturating_sub(MAX_TASK_NOTES);
        for entry in &raw_notes[start..] {
            let Some(nobj) = entry.as_object() else {
                continue;
            };
            if let (Some(at), Some(text)) = (
                nobj.get("at").and_then(json_safe_non_neg_i64),
                sanitize_multiline(nobj.get("text"), MAX_DETAIL_CHARS),
            ) {
                notes.push(json!({ "at": at, "text": text }));
            }
        }
    }

    let mut rounds = Vec::new();
    if let Some(raw_rounds) = task.get("rounds").and_then(Value::as_array) {
        let start = raw_rounds.len().saturating_sub(MAX_ROUNDS);
        for round in &raw_rounds[start..] {
            if let Some(robj) = round.as_object()
                && let Some(projected) = project_round(task, robj)
            {
                rounds.push(projected);
            }
        }
    }

    let mut waiting = Vec::new();
    if let Some(raw_waiting) = task.get("waiting").and_then(Value::as_array) {
        for entry in raw_waiting.iter().take(MAX_WORKFLOW_STEPS) {
            let Some(wobj) = entry.as_object() else {
                continue;
            };
            let Some(step_id) = sanitize_line(wobj.get("stepId"), MAX_ID_CHARS) else {
                continue;
            };
            let Some(since) = wobj.get("since").and_then(json_safe_non_neg_i64) else {
                continue;
            };
            let mut ww = Map::new();
            ww.insert("stepId".into(), json!(step_id));
            ww.insert("since".into(), json!(since));
            if let Some(bk) = wobj
                .get("blocked")
                .and_then(|b| b.get("kind"))
                .and_then(|k| sanitize_line(Some(k), 40))
            {
                ww.insert("blockedKind".into(), json!(bk));
            }
            waiting.push(Value::Object(ww));
        }
    }

    let needs = needs_of(task);
    let deliverables = deliverables_of(task, pull_requests);
    let text = sanitize_multiline(task.get("text"), MAX_PROMPT_PREVIEW_CHARS).unwrap_or_default();

    let mut circuit_breaker = Value::Null;
    let mut circuit_breaker_tripped = false;
    if let Some(cb) = task.get("circuitBreaker").and_then(Value::as_object) {
        let tripped = cb.get("tripped").and_then(Value::as_object).and_then(|tr| {
            let kind = tr
                .get("kind")
                .and_then(Value::as_str)
                .filter(|k| is_breaker_kind(k))?;
            Some(json!({
                "kind": kind,
                "at": tr.get("at").and_then(json_safe_non_neg_i64).unwrap_or(0),
                "rounds": tr.get("rounds").and_then(json_safe_non_neg_i64).unwrap_or(0),
                "elapsedMs": tr.get("elapsedMs").and_then(json_safe_non_neg_i64).unwrap_or(0),
                "limit": tr.get("limit").and_then(json_safe_pos_i64).unwrap_or(1),
            }))
        });
        circuit_breaker_tripped = tripped.is_some();
        circuit_breaker = json!({
            "maxRounds": cb.get("maxRounds").and_then(json_safe_pos_i64),
            "maxDurationMinutes": cb.get("maxDurationMinutes").and_then(json_safe_pos_i64),
            "tripped": tripped,
        });
    }

    let raw_perm = task.get("permission").and_then(Value::as_object);
    let permission_level = raw_perm
        .and_then(|p| p.get("level"))
        .and_then(Value::as_str)
        .filter(|s| is_workflow_permission_mode(s));
    let permission_mode = raw_perm.and_then(|p| sanitize_line(p.get("mode"), 40));

    let raw_step_model = task.get("stepModel").and_then(Value::as_object);
    let step_model_is_auto = raw_step_model
        .and_then(|s| s.get("mode"))
        .and_then(Value::as_str)
        == Some("auto");
    let auto_pool = if step_model_is_auto && raw_step_model.and_then(|s| s.get("pool")).is_some() {
        project_auto_pool(raw_step_model.and_then(|s| s.get("pool")))
    } else {
        project_auto_pool(task.get("autoPool"))
    };
    let auto_pool_source = sanitize_line(
        if step_model_is_auto {
            raw_step_model
                .and_then(|s| s.get("poolSource"))
                .or_else(|| task.get("autoPoolSource"))
        } else {
            task.get("autoPoolSource")
        },
        40,
    );

    let workflow_hash = task
        .get("workflowHash")
        .and_then(Value::as_str)
        .filter(|h| is_valid_workflow_hash(h))
        .map(str::to_owned);
    let workflow_description =
        sanitize_multiline(Some(&Value::String(wf_text.description)), MAX_DETAIL_CHARS).or_else(
            || {
                wf_text
                    .when
                    .as_deref()
                    .and_then(|w| sanitize_str_line(w, MAX_DETAIL_CHARS))
            },
        );
    let summary_status = out.get("status").and_then(Value::as_str).unwrap_or("");
    let summary_wf_id = out.get("workflowId").and_then(Value::as_str).unwrap_or("");
    let summary_wf_name = out
        .get("workflowName")
        .and_then(Value::as_str)
        .unwrap_or("");
    let save_eligible = summary_status == "done"
        && is_draft_workflow_id(summary_wf_id)
        && workflow_hash.is_some()
        && !workflow_steps.is_empty()
        && !summary_wf_name.trim().is_empty();
    let has_from_session = task
        .get("from")
        .and_then(Value::as_object)
        .and_then(|f| f.get("sessionId"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let can_publish = save_eligible && has_from_session;

    let mut save_wf = Map::new();
    save_wf.insert("eligible".into(), json!(save_eligible));
    save_wf.insert("canPublish".into(), json!(can_publish));
    if let Some(ref h) = workflow_hash {
        save_wf.insert("workflowHash".into(), json!(h));
    }
    if let Some(desc) = workflow_description {
        save_wf.insert("workflowDescription".into(), json!(desc));
    }
    if let Some(saved) = saved_workflow {
        save_wf.insert("saved".into(), saved);
    }

    out.insert("text".into(), json!(text));
    out.insert("workflowSteps".into(), Value::Array(workflow_steps));
    out.insert("pins".into(), Value::Object(pins));
    out.insert("notes".into(), Value::Array(notes));
    out.insert("rounds".into(), Value::Array(rounds));
    out.insert("waiting".into(), Value::Array(waiting));
    out.insert("needs".into(), Value::Array(needs));
    out.insert("deliverables".into(), Value::Array(deliverables));
    out.insert(
        "permissionLevel".into(),
        permission_level.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    out.insert(
        "permissionMode".into(),
        permission_mode.map(|s| json!(s)).unwrap_or(Value::Null),
    );
    if let Some(ap) = auto_pool {
        out.insert("autoPool".into(), ap);
    }
    if let Some(aps) = auto_pool_source {
        out.insert("autoPoolSource".into(), json!(aps));
    }
    out.insert("circuitBreaker".into(), circuit_breaker);
    out.insert(
        "circuitBreakerTripped".into(),
        json!(circuit_breaker_tripped),
    );
    out.insert("saveWorkflow".into(), Value::Object(save_wf));
    Some(Value::Object(out))
}

/// Projects one persisted cold session into `WireTaskSession` matching `live-tasks.ts`.
pub(crate) fn project_task_session(
    sess: &SessionRecord,
    fallback_step: Option<(&str, &str)>,
) -> Option<Value> {
    let id = sanitize_str_line(&sess.id, MAX_ID_CHARS)?;
    let agent_id = sanitize_agent_id(Some(&Value::String(sess.agent_id.clone())))?;
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("agentId".into(), json!(agent_id));
    if let Some(title) = sess
        .title
        .as_deref()
        .and_then(|t| sanitize_str_line(t, MAX_DISPLAY_CHARS))
    {
        out.insert("title".into(), json!(title));
    }
    // Cold sessions not in `running-sessions.json` have status `"closed"` (matching catalog.rs).
    out.insert("status".into(), json!("closed"));
    out.insert("permissionCount".into(), json!(0));
    out.insert("updatedAt".into(), json!(sess.updated_at.max(0)));
    let step_id = sess
        .step_id
        .as_deref()
        .or_else(|| fallback_step.map(|(s, _)| s));
    let round_id = sess
        .round_id
        .as_deref()
        .or_else(|| fallback_step.map(|(_, r)| r));
    if let Some(sid) = step_id.and_then(|s| sanitize_str_line(s, MAX_ID_CHARS)) {
        out.insert("stepId".into(), json!(sid));
    }
    if let Some(rid) = round_id.and_then(|r| sanitize_str_line(r, MAX_ID_CHARS)) {
        out.insert("roundId".into(), json!(rid));
    }
    Some(Value::Object(out))
}

fn extract_user_content_text(content: Option<&Value>) -> String {
    let Some(arr) = content.and_then(Value::as_array) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for part in arr {
        let Some(pobj) = part.as_object() else {
            continue;
        };
        match pobj.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(cleaned) =
                    sanitize_multiline(pobj.get("text"), MAX_PROMPT_PREVIEW_CHARS)
                {
                    parts.push(cleaned);
                }
            }
            Some("image") => parts.push("[image]".to_owned()),
            Some("file") => {
                let name = sanitize_line(pobj.get("name"), 80).unwrap_or_else(|| "file".into());
                parts.push(format!("[file: {name}]"));
            }
            _ => {}
        }
    }
    parts.join("\n").trim().to_owned()
}

/// Projects decoded thread entries into `WireStepSessionResult` matching `live-tasks.ts`.
pub(crate) fn project_step_session_snapshot(
    revision: u64,
    task_id: &str,
    session_id: &str,
    session: &SessionRecord,
    raw_entries: &[Value],
) -> Value {
    let title = session
        .title
        .as_deref()
        .and_then(|t| sanitize_str_line(t, MAX_DISPLAY_CHARS))
        .unwrap_or_default();
    let status = "closed";
    let archived = session.is_archived();
    let total_entries = raw_entries.len();

    let start = raw_entries.len().saturating_sub(60);
    let mut entries = Vec::new();
    for item in &raw_entries[start..] {
        let Some(iobj) = item.as_object() else {
            continue;
        };
        let Some(kind) = iobj.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let id = sanitize_line(iobj.get("id"), MAX_ID_CHARS)
            .unwrap_or_else(|| format!("e-{}", entries.len()));
        let at = iobj.get("at").and_then(json_safe_non_neg_i64);
        match kind {
            "user" => {
                let text = extract_user_content_text(iobj.get("content"));
                if text.is_empty() {
                    continue;
                }
                let role = if iobj.get("kettu").and_then(Value::as_bool) == Some(true) {
                    "kettu"
                } else {
                    "user"
                };
                let mut e = Map::new();
                e.insert("id".into(), json!(id));
                e.insert("role".into(), json!(role));
                e.insert("text".into(), json!(text));
                if let Some(ts) = at {
                    e.insert("at".into(), json!(ts));
                }
                entries.push(Value::Object(e));
            }
            "agent" => {
                let text = sanitize_multiline(iobj.get("markdown"), MAX_PROMPT_PREVIEW_CHARS)
                    .unwrap_or_default();
                let streaming = iobj.get("streaming").and_then(Value::as_bool) == Some(true);
                if text.is_empty() && !streaming {
                    continue;
                }
                let mut e = Map::new();
                e.insert("id".into(), json!(id));
                e.insert("role".into(), json!("assistant"));
                e.insert(
                    "text".into(),
                    json!(if text.is_empty() { "\u{2026}" } else { &text }),
                );
                if streaming {
                    e.insert("streaming".into(), json!(true));
                }
                if let Some(ts) = at {
                    e.insert("at".into(), json!(ts));
                }
                entries.push(Value::Object(e));
            }
            "thought" => {
                let Some(text) = sanitize_multiline(iobj.get("markdown"), 600) else {
                    continue;
                };
                let mut e = Map::new();
                e.insert("id".into(), json!(id));
                e.insert("role".into(), json!("thought"));
                e.insert("text".into(), json!(text));
                if iobj.get("streaming").and_then(Value::as_bool) == Some(true) {
                    e.insert("streaming".into(), json!(true));
                }
                entries.push(Value::Object(e));
            }
            "tool" => {
                let tool_name = sanitize_line(iobj.get("title"), 120)
                    .or_else(|| sanitize_line(iobj.get("name"), 120))
                    .or_else(|| sanitize_line(iobj.get("toolName"), 120))
                    .unwrap_or_else(|| "Tool".into());
                let status_label = sanitize_line(iobj.get("status"), 32).unwrap_or_default();
                let pending = matches!(status_label.as_str(), "running" | "waiting" | "pending");
                let text = if status_label.is_empty() {
                    tool_name.clone()
                } else {
                    format!("{tool_name} ({status_label})")
                };
                let mut e = Map::new();
                e.insert("id".into(), json!(id));
                e.insert("role".into(), json!("tool"));
                e.insert("text".into(), json!(text));
                e.insert("toolName".into(), json!(tool_name));
                if pending {
                    e.insert("pending".into(), json!(true));
                }
                entries.push(Value::Object(e));
            }
            "notice" => {
                let n_title = sanitize_line(iobj.get("title"), 160).unwrap_or_default();
                let n_desc = sanitize_multiline(iobj.get("description"), 400).unwrap_or_default();
                let text = match (n_title.is_empty(), n_desc.is_empty()) {
                    (false, false) => format!("{n_title}\n{n_desc}"),
                    (false, true) => n_title,
                    (true, false) => n_desc,
                    (true, true) => continue,
                };
                entries.push(json!({ "id": id, "role": "notice", "text": text }));
            }
            _ => {}
        }
    }

    json!({
        "action": "readStepSession",
        "revision": revision,
        "taskId": task_id,
        "sessionId": session_id,
        "title": title,
        "status": status,
        "archived": archived,
        "totalEntries": total_entries,
        "entries": entries,
    })
}

/// Best-effort read-only lookup of a saved workflow in `<profile>/workflows/` matching
/// `expected_hash` (SHA-256 of raw UTF-8 YAML bytes), using `<profile>/state/workflows.json`
/// approval metadata. Returns `None` if unavailable or unmatched.
pub(crate) fn find_saved_workflow_by_hash(profile: &Path, expected_hash: &str) -> Option<Value> {
    if !is_valid_workflow_hash(expected_hash) {
        return None;
    }
    let wf_dir = resolve_safe_path(profile, &["workflows"], true).ok()??;
    let entries_meta = read_safe_json(profile, &["state", "workflows.json"], MAX_SMALL_JSON_BYTES)
        .ok()
        .flatten();
    let records = entries_meta
        .as_ref()
        .and_then(|v| v.as_object())
        .and_then(|o| o.get("entries"))
        .and_then(Value::as_object);

    let read_dir = fs::read_dir(&wf_dir).ok()?;
    let mut file_names: Vec<String> = Vec::new();
    for entry in read_dir {
        let Ok(ent) = entry else {
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(ent.path()) else {
            continue;
        };
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            continue;
        }
        let Some(name) = ent.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_safe_segment(&name) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".yaml") || lower.ends_with(".yml") {
            file_names.push(name);
        }
    }
    file_names.sort();

    let mut seen_ids = HashSet::new();
    for name in file_names.into_iter().take(MAX_LIBRARY_WORKFLOWS) {
        let stem = name
            .strip_suffix(".yaml")
            .or_else(|| name.strip_suffix(".yml"))
            .or_else(|| name.strip_suffix(".YAML"))
            .or_else(|| name.strip_suffix(".YML"))
            .unwrap_or(&name)
            .to_ascii_lowercase();
        if !is_valid_workflow_id(&stem) || !seen_ids.insert(stem.clone()) {
            continue;
        }
        let Ok(Some(bytes)) = read_safe_bytes(profile, &["workflows", &name], WORKFLOW_FILE_BYTES)
        else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        let hash_hex = format!("{:x}", hasher.finalize());
        if hash_hex != expected_hash {
            continue;
        }

        let record = records
            .and_then(|r| r.get(&stem))
            .and_then(Value::as_object);
        let approved_hash = record
            .and_then(|r| r.get("approved"))
            .and_then(Value::as_str);
        let approval = match approved_hash {
            Some(h) if h == hash_hex => "approved",
            Some(_) => "changed",
            None => "pending",
        };
        let enabled = record
            .and_then(|r| r.get("enabled"))
            .and_then(Value::as_bool)
            != Some(false);
        let wf_name = extract_yaml_top_name(text)
            .and_then(|n| sanitize_str_line(&n, WORKFLOW_NAME_CHARS))
            .unwrap_or_else(|| stem.clone());
        let usable = enabled && approval == "approved";
        return Some(json!({
            "id": stem,
            "name": wf_name,
            "approval": approval,
            "hash": hash_hex,
            "usable": usable,
        }));
    }
    None
}

fn extract_yaml_top_name(yaml: &str) -> Option<String> {
    for line in yaml.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some(rest) = line.strip_prefix("name:") else {
            continue;
        };
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            continue;
        }
        let unquoted = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                trimmed
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(trimmed)
            .trim();
        if !unquoted.is_empty() {
            return Some(unquoted.to_owned());
        }
    }
    None
}
