//! Local desktop workflows service (`workflows` and `settings` workflow actions).
//!
//! Runs synchronously on the broker host thread for local workflow settings
//! (`workflowSettings` / `updateWorkflowSettings`), library reads (`list`,
//! `read`, `validate`, `options`), AST editing (`editAst`), local and remote
//! workflow management (`add`, `save`, `duplicate`, `update`, `approve`,
//! `keepMine`, `undoApprove`, `remove`, `setEnabled`, `pin`), local role
//! validation (`checkRoles`), community workflow preview/install
//! (`communityWorkflow`, `addCommunityWorkflow`), and suggestion handling
//! (`suggestions`, `suggestionFile`, `answerSuggestion`).
//!
//! Preserves exact on-disk schemas (`state/workflows.json`,
//! `state/workflow-suggestions.json`, `workflows/`, `workflow-approved/`,
//! `workflows/.pending/`, `workflow-replaced/`, `workflow-cards/`), SHA-256
//! approval binding, backup/undo receipts, and credential-free wire projection.

mod ast;
mod diff;
pub mod execution;
mod format;
mod project;
mod remote;
mod settings;
mod state;
mod suggestions;
mod yaml;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{harness_of, is_agent_id};

use self::ast::{build_copy_name, handle_edit_ast, patch_workflow_name};
use self::diff::build_review_summary;
use self::format::{
    DEFAULT_WORKFLOW_YAML, MAX_WORKFLOW_DURATION_MINUTES, MAX_WORKFLOW_ROUNDS, Workflow,
    WorkflowProblem, inspect_workflow_yaml, parse_workflow, tool_problems,
};
use self::project::{
    EFFORT_MAX, EvaluatedEntry, FILE_NAME_MAX, LISTING_ID_MAX, MAX_DISPLAY_CHARS,
    MAX_PROBLEM_MSG_CHARS, PendingSummaryData, STEP_ID_MAX, TASK_TEXT_CHARS, URL_MAX, edited_of,
    evaluate_review_read, has_forbidden_control, has_forbidden_multiline, project_ast_view,
    project_pending_read, project_problems, project_steps, safe_display,
};
use self::remote::{
    handle_add_community_workflow, handle_add_url, handle_community_workflow, handle_update,
};
use self::settings::handle_settings_action;
use self::state::{
    AUTO_MODEL_ID_CHARS, KnownTools, LibraryRecord, MAX_LIBRARY, MAX_WORKFLOWS_JSON_BYTES,
    OPERATION_RESTRICTED, REQUEST_FAILED, ReplacedState, STEP_HOST_CHARS, StepPick,
    UNSUPPORTED_VERSION, WORKFLOW_FILE_BYTES, WORKFLOW_ID_CHARS, WorkflowOrigin, WorkflowsFile,
    approved_file_of, drop_all_replaced_copies, drop_replaced_copy, ensure_safe_dir, file_stem_id,
    is_regular_single_link_file, is_symlink_or_reparse, is_valid_copy_id, is_valid_sha256,
    is_valid_workflow_id, is_workflow_permission_mode, keep_replaced_copy, known_tools_from_raw,
    list_workflow_file_names, load_workflows_file, matching_files_of, now_ms, pending_file_of,
    probe_safe_dir, prune_replaced_copies, put_back_replaced_copy, read_checked_file_bytes,
    read_replaced_state, read_verified_snapshot_text, remove_file_if_exists, replaced_copy_matches,
    save_workflows_file, sha256_hex, sort_candidates, target_file_of, utf16_len,
    validate_profile_root, validate_raw_settings, workflow_slug, workflows_dir, write_atomic_bytes,
    write_new_exclusive,
};
use self::suggestions::{
    handle_answer_suggestion, handle_suggestion_file, handle_suggestions, is_valid_suggestion_id,
};

const COPY_ID_MAX: usize = 64;
const PLAN_ID_MAX: usize = 128;

/// Returns `true` when `action` is a `"settings"` service action owned by the
/// local workflows service (`"workflowSettings"` or `"updateWorkflowSettings"`).
pub fn is_settings_action(action: &str) -> bool {
    matches!(action, "workflowSettings" | "updateWorkflowSettings")
}

/// Dispatches a local desktop `"settings"` (workflow settings actions) or
/// `"workflows"` service request synchronously against `profile` and raw
/// `settings.json` (`raw`).
pub fn service(
    profile: &Path,
    raw: &Value,
    service: &str,
    data: &Value,
) -> Result<Value, &'static str> {
    service_with_events(profile, raw, service, data).map(|(reply, _)| reply)
}

/// Same as [`service`], also returning any `token = 0` event payloads to emit
/// for the same service (e.g. `{"event": "changed"}` after committed library
/// mutations).
pub fn service_with_events(
    profile: &Path,
    raw: &Value,
    service: &str,
    data: &Value,
) -> Result<(Value, Vec<Value>), &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match service {
        "settings" => {
            if !is_settings_action(action) {
                return Err("unsupported_op");
            }
            let reply = handle_settings_action(profile, raw, action, obj)?;
            Ok((reply, Vec::new()))
        }
        "workflows" => handle_workflows_service(profile, raw, action, obj, data),
        _ => Err("unsupported_op"),
    }
}

fn handle_workflows_service(
    profile: &Path,
    raw: &Value,
    action: &str,
    obj: &Map<String, Value>,
    data: &Value,
) -> Result<(Value, Vec<Value>), &'static str> {
    match action {
        "list" => {
            assert_allowed_keys(obj, &["action"])?;
            validate_raw_settings(raw, false)?;
            let snapshot = fetch_library_snapshot(profile, raw)?;
            Ok((
                json!({
                    "action": "list",
                    "workflows": snapshot.workflows,
                    "defaultYaml": snapshot.default_yaml,
                }),
                Vec::new(),
            ))
        }
        "read" => {
            assert_allowed_keys(obj, &["action", "workflowId"])?;
            let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
            validate_raw_settings(raw, false)?;
            let reply = handle_read(profile, raw, &workflow_id)?;
            Ok((reply, Vec::new()))
        }
        "validate" => {
            assert_allowed_keys(obj, &["action", "text"])?;
            let text = parse_yaml_text(obj.get("text"))?;
            let reply = handle_validate(&text)?;
            Ok((reply, Vec::new()))
        }
        "add" => {
            assert_allowed_keys(obj, &["action", "kind", "url", "name", "text"])?;
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            match kind {
                "url" => {
                    if obj.contains_key("name") || obj.contains_key("text") {
                        return Err("unexpected_field");
                    }
                    let url = parse_http_url(obj.get("url"))?;
                    validate_raw_settings(raw, true)?;
                    let reply = handle_add_url(profile, raw, &url)?;
                    Ok((reply, changed_events()))
                }
                "file" => {
                    if obj.contains_key("url") {
                        return Err("unexpected_field");
                    }
                    let name = parse_required_bounded_string(obj.get("name"), FILE_NAME_MAX)?;
                    let lower = name.to_ascii_lowercase();
                    if !lower.ends_with(".yaml") && !lower.ends_with(".yml") {
                        return Err("invalid_request");
                    }
                    let text = parse_yaml_text(obj.get("text"))?;
                    validate_raw_settings(raw, true)?;
                    let reply = handle_add_file(profile, raw, &name, &text)?;
                    Ok((reply, changed_events()))
                }
                _ => Err("invalid_request"),
            }
        }
        "save" => {
            assert_allowed_keys(obj, &["action", "workflowId", "text", "approve"])?;
            let workflow_id = match obj.get("workflowId") {
                None => None,
                Some(v) => Some(parse_workflow_id(Some(v))?),
            };
            let text = parse_yaml_text(obj.get("text"))?;
            let approve = match obj.get("approve") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            validate_raw_settings(raw, true)?;
            let (reply, mutated) =
                handle_save(profile, raw, workflow_id.as_deref(), &text, approve)?;
            Ok((
                reply,
                if mutated {
                    changed_events()
                } else {
                    Vec::new()
                },
            ))
        }
        "approve" => {
            assert_allowed_keys(obj, &["action", "workflowId", "hash", "confirmed"])?;
            if let Some(c) = obj.get("confirmed")
                && c != &Value::Bool(true)
            {
                return Err("invalid_request");
            }
            let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
            let hash = parse_workflow_hash(obj.get("hash"))?;
            validate_raw_settings(raw, true)?;
            let reply = handle_approve(profile, raw, &workflow_id, &hash)?;
            Ok((reply, changed_events()))
        }
        "keepMine" => {
            assert_allowed_keys(obj, &["action", "workflowId", "hash"])?;
            let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
            let hash = parse_workflow_hash(obj.get("hash"))?;
            validate_raw_settings(raw, true)?;
            let reply = handle_keep_mine(profile, raw, &workflow_id, &hash)?;
            Ok((reply, changed_events()))
        }
        "undoApprove" => {
            assert_allowed_keys(obj, &["action", "workflowId", "copyId"])?;
            let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
            let copy_id = parse_copy_id(obj.get("copyId"))?;
            validate_raw_settings(raw, true)?;
            let reply = handle_undo_approve(profile, raw, &workflow_id, &copy_id)?;
            Ok((reply, changed_events()))
        }
        "remove" => {
            assert_allowed_keys(obj, &["action", "workflowId", "confirmed"])?;
            if let Some(c) = obj.get("confirmed")
                && c != &Value::Bool(true)
            {
                return Err("invalid_request");
            }
            let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
            validate_raw_settings(raw, true)?;
            let reply = handle_remove(profile, raw, &workflow_id)?;
            Ok((reply, changed_events()))
        }
        "setEnabled" => {
            assert_allowed_keys(obj, &["action", "workflowId", "enabled"])?;
            let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
            let enabled = obj
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            validate_raw_settings(raw, true)?;
            let reply = handle_set_enabled(profile, raw, &workflow_id, enabled)?;
            Ok((reply, changed_events()))
        }
        "pin" => {
            assert_allowed_keys(obj, &["action", "workflowId", "stepId", "pick"])?;
            let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
            let step_id = parse_step_id(obj.get("stepId"))?;
            let pick = parse_pin_pick(obj.get("pick"))?;
            validate_raw_settings(raw, true)?;
            let reply = handle_pin(profile, raw, &workflow_id, &step_id, pick)?;
            Ok((reply, changed_events()))
        }
        "suggestions" => {
            assert_allowed_keys(obj, &["action", "sessionId"])?;
            let session_id = parse_session_id(obj.get("sessionId"))?;
            validate_raw_settings(raw, false)?;
            let reply = handle_suggestions(profile, &session_id, |wf_id, hash| {
                is_library_workflow_usable(profile, raw, wf_id, hash)
            })?;
            Ok((reply, Vec::new()))
        }
        "suggestionFile" => {
            assert_allowed_keys(obj, &["action", "id"])?;
            let id = parse_suggestion_id(obj.get("id"))?;
            validate_raw_settings(raw, false)?;
            let reply = handle_suggestion_file(profile, &id)?;
            Ok((reply, Vec::new()))
        }
        "options" => {
            assert_allowed_keys(obj, &["action", "prepare"])?;
            let prepare = if let Some(prepare_val) = obj.get("prepare") {
                let arr = prepare_val.as_array().ok_or("invalid_request")?;
                if arr.is_empty() || arr.len() > 16 {
                    return Err("invalid_request");
                }
                let mut seen = HashSet::new();
                let mut list = Vec::with_capacity(arr.len());
                for item in arr {
                    let aid = parse_workflow_agent_id(Some(item))?;
                    if !seen.insert(aid.clone()) {
                        return Err("invalid_request");
                    }
                    list.push(aid);
                }
                Some(list)
            } else {
                None
            };
            validate_raw_settings(raw, false)?;
            let reply = handle_options(profile, raw, prepare.as_deref())?;
            Ok((reply, Vec::new()))
        }
        "editAst" => {
            assert_allowed_keys(
                obj,
                &[
                    "action",
                    "text",
                    "op",
                    "stepId",
                    "mode",
                    "direction",
                    "name",
                    "targetNodeId",
                    "stepPatch",
                    "metaPatch",
                ],
            )?;
            let reply = handle_edit_ast(obj)?;
            Ok((reply, Vec::new()))
        }
        "plan" => {
            assert_allowed_keys(
                obj,
                &[
                    "action",
                    "planId",
                    "prompt",
                    "currentYaml",
                    "history",
                    "prefs",
                    "language",
                    "projectPath",
                    "agentId",
                ],
            )?;
            validate_plan_request(profile, raw, obj)?;
            // AI workflow planning requires a broker-managed LLM turn runner.
            Err("unsupported_op")
        }
        "cancelPlan" => {
            assert_allowed_keys(obj, &["action", "planId"])?;
            let plan_id = parse_plan_id(obj.get("planId"))?;
            Ok((
                json!({
                    "action": "cancelPlan",
                    "planId": plan_id,
                    "cancelled": false,
                }),
                Vec::new(),
            ))
        }
        "update" => {
            assert_allowed_keys(obj, &["action", "workflowId"])?;
            let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
            validate_raw_settings(raw, true)?;
            let (reply, changed) = handle_update(profile, raw, &workflow_id)?;
            Ok((
                reply,
                if changed {
                    changed_events()
                } else {
                    Vec::new()
                },
            ))
        }
        "duplicate" => {
            assert_allowed_keys(obj, &["action", "workflowId", "approve"])?;
            let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
            let approve = match obj.get("approve") {
                None => true,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            validate_raw_settings(raw, true)?;
            let reply = handle_duplicate(profile, raw, &workflow_id, approve)?;
            Ok((reply, changed_events()))
        }
        "checkRoles" => {
            let reply = execution::check_roles(profile, raw, data)?;
            Ok((reply, Vec::new()))
        }
        "start" => {
            assert_allowed_keys(
                obj,
                &[
                    "action",
                    "workflowId",
                    "projectPath",
                    "agentId",
                    "autoAgent",
                    "text",
                    "title",
                    "options",
                    "draftModel",
                    "draftMode",
                    "permissionMode",
                    "stepModel",
                    "ignorePlanLimits",
                    "maxRounds",
                    "maxDurationMinutes",
                    "pins",
                    "stepOverrides",
                    "stepRoles",
                    "rolesChecked",
                    "worktree",
                    "from",
                    "confirmed",
                ],
            )?;
            if let Some(c) = obj.get("confirmed")
                && c != &Value::Bool(true)
            {
                return Err("invalid_request");
            }
            let _ = parse_workflow_id(obj.get("workflowId"))?;
            if let Some(r) = obj.get("maxRounds") {
                validate_optional_cap(r, MAX_WORKFLOW_ROUNDS)?;
            }
            if let Some(m) = obj.get("maxDurationMinutes") {
                validate_optional_cap(m, MAX_WORKFLOW_DURATION_MINUTES)?;
            }
            // Task execution must go through `workflows::execution` and the broker turn runner.
            Err(OPERATION_RESTRICTED)
        }
        "answerSuggestion" => {
            assert_allowed_keys(
                obj,
                &[
                    "action",
                    "id",
                    "answer",
                    "reason",
                    "agentId",
                    "options",
                    "draftModel",
                    "draftMode",
                    "permissionMode",
                    "stepModel",
                    "maxRounds",
                    "maxDurationMinutes",
                    "worktree",
                    "language",
                ],
            )?;
            let id = parse_suggestion_id(obj.get("id"))?;
            validate_raw_settings(raw, true)?;
            let (reply, mutated) =
                handle_answer_suggestion(profile, raw, obj, &id, |wf_id, hash| {
                    is_library_workflow_usable(profile, raw, wf_id, hash)
                })?;
            Ok((
                reply,
                if mutated {
                    changed_events()
                } else {
                    Vec::new()
                },
            ))
        }
        "communityWorkflow" => {
            assert_allowed_keys(obj, &["action", "id"])?;
            let id = parse_required_bounded_string(obj.get("id"), LISTING_ID_MAX)?;
            validate_raw_settings(raw, false)?;
            let reply = handle_community_workflow(profile, raw, &id)?;
            Ok((reply, Vec::new()))
        }
        "addCommunityWorkflow" => {
            assert_allowed_keys(obj, &["action", "id", "approve", "update"])?;
            let id = parse_required_bounded_string(obj.get("id"), LISTING_ID_MAX)?;
            let approve = match obj.get("approve") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            let update = match obj.get("update") {
                None => false,
                Some(v) => v.as_bool().ok_or("invalid_request")?,
            };
            validate_raw_settings(raw, true)?;
            let reply = handle_add_community_workflow(profile, raw, &id, approve, update)?;
            Ok((reply, changed_events()))
        }
        _ => Err("unsupported_op"),
    }
}

fn changed_events() -> Vec<Value> {
    vec![json!({ "event": "changed" })]
}

// ---------------------------------------------------------------------------
// Strict request validators (matching live-workflows.ts)
// ---------------------------------------------------------------------------

fn assert_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn parse_workflow_id(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_valid_workflow_id(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_workflow_hash(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_valid_sha256(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_suggestion_id(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_valid_suggestion_id(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_copy_id(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    if s.trim().is_empty() || utf16_len(s) > COPY_ID_MAX || has_forbidden_control(s) {
        return Err("invalid_request");
    }
    Ok(s.trim().to_owned())
}

fn parse_plan_id(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = s.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > PLAN_ID_MAX || has_forbidden_control(s) {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn parse_step_id(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    if s.is_empty() || utf16_len(s) > STEP_ID_MAX || has_forbidden_control(s) || s.trim() != s {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_session_id(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    if s.trim().is_empty() || utf16_len(s) > 128 || has_forbidden_control(s) {
        return Err("invalid_request");
    }
    Ok(s.trim().to_owned())
}

fn parse_yaml_text(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("missing_text")?;
    if s.trim().is_empty() {
        return Err("empty_text");
    }
    if has_forbidden_multiline(s) {
        return Err("invalid_request");
    }
    if s.len() > WORKFLOW_FILE_BYTES {
        return Err("text_too_long");
    }
    Ok(s.to_owned())
}

fn parse_optional_bounded_string(
    val: Option<&Value>,
    max_chars: usize,
    allow_null: bool,
) -> Result<Option<String>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    if allow_null && v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or("invalid_request")?;
    if has_forbidden_control(s) {
        return Err("invalid_request");
    }
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if utf16_len(trimmed) > max_chars {
        return Err("text_too_long");
    }
    Ok(Some(trimmed.to_owned()))
}

fn parse_required_bounded_string(
    val: Option<&Value>,
    max_chars: usize,
) -> Result<String, &'static str> {
    parse_optional_bounded_string(val, max_chars, false)?.ok_or("invalid_request")
}

fn parse_http_url(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = s.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > URL_MAX || has_forbidden_control(trimmed) {
        return Err("invalid_request");
    }
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or("invalid_request")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn parse_workflow_agent_id(val: Option<&Value>) -> Result<String, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("agent_unavailable")?;
    if !is_agent_id(s) || s == "fake-agent" || harness_of(s) == "external" {
        return Err("agent_unavailable");
    }
    Ok(s.to_owned())
}

fn validate_optional_cap(val: &Value, max: i64) -> Result<(), &'static str> {
    if val.is_null() {
        return Ok(());
    }
    let n = val.as_i64().ok_or("invalid_request")?;
    if n < 1 || n > max {
        return Err("invalid_request");
    }
    Ok(())
}

fn parse_pin_pick(val: Option<&Value>) -> Result<Option<StepPick>, &'static str> {
    let v = val.ok_or("invalid_request")?;
    if v.is_null() {
        return Ok(None);
    }
    let obj = v.as_object().ok_or("invalid_request")?;
    assert_allowed_keys(
        obj,
        &[
            "agentId",
            "model",
            "effort",
            "fast",
            "host",
            "project",
            "permissionMode",
        ],
    )?;
    let agent_id = parse_workflow_agent_id(obj.get("agentId"))?;
    let model = parse_optional_bounded_string(obj.get("model"), AUTO_MODEL_ID_CHARS, true)?;
    let effort = parse_optional_bounded_string(obj.get("effort"), EFFORT_MAX, true)?;
    let fast = match obj.get("fast") {
        None => None,
        Some(f) => Some(Some(f.as_bool().ok_or("invalid_request")?)),
    };
    let host = match obj.get("host") {
        None => None,
        Some(h) => Some(parse_optional_bounded_string(
            Some(h),
            STEP_HOST_CHARS,
            true,
        )?),
    };
    let project = match obj.get("project") {
        None => None,
        Some(p) => Some(parse_optional_bounded_string(Some(p), 240, true)?),
    };
    let permission_mode = match obj.get("permissionMode") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) if is_workflow_permission_mode(s) => Some(Some(s.clone())),
        Some(_) => return Err("invalid_request"),
    };
    Ok(Some(StepPick {
        agent_id,
        model,
        effort,
        fast,
        service_tier: None,
        host,
        project,
        permission_mode,
    }))
}

// ---------------------------------------------------------------------------
// Core library reading & projection
// ---------------------------------------------------------------------------

struct DiskRead {
    id: String,
    file: PathBuf,
    text: Option<String>,
    workflow: Option<Workflow>,
    problems: Vec<WorkflowProblem>,
    hash: String,
    mtime_ms: Option<i64>,
}

fn read_one_workflow(
    profile: &Path,
    id: &str,
    candidates: Option<&[PathBuf]>,
) -> Result<DiskRead, &'static str> {
    let fallback = workflows_dir(profile).join(format!("{id}.yaml"));
    if !is_valid_workflow_id(id) {
        return Ok(DiskRead {
            id: id.to_owned(),
            file: fallback,
            text: None,
            workflow: None,
            problems: Vec::new(),
            hash: String::new(),
            mtime_ms: None,
        });
    }
    let owned_candidates;
    let files: &[PathBuf] = match candidates {
        Some(c) => c,
        None => {
            owned_candidates = matching_files_of(profile, id)?;
            &owned_candidates
        }
    };
    for file in files {
        let meta = match fs::symlink_metadata(file) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                return Ok(DiskRead {
                    id: id.to_owned(),
                    file: file.clone(),
                    text: None,
                    workflow: None,
                    problems: vec![WorkflowProblem {
                        at: String::new(),
                        message: "could not be read: io error".to_owned(),
                    }],
                    hash: String::new(),
                    mtime_ms: None,
                });
            }
        };
        if is_symlink_or_reparse(&meta) || !is_regular_single_link_file(&meta) {
            return Err(OPERATION_RESTRICTED);
        }
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64);
        if meta.len() > WORKFLOW_FILE_BYTES as u64 {
            return Ok(DiskRead {
                id: id.to_owned(),
                file: file.clone(),
                text: None,
                workflow: None,
                problems: vec![WorkflowProblem {
                    at: String::new(),
                    message: format!("the file is larger than {} KB", WORKFLOW_FILE_BYTES / 1024),
                }],
                hash: String::new(),
                mtime_ms,
            });
        }
        let bytes = match fs::read(file) {
            Ok(b) => b,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                return Ok(DiskRead {
                    id: id.to_owned(),
                    file: file.clone(),
                    text: None,
                    workflow: None,
                    problems: vec![WorkflowProblem {
                        at: String::new(),
                        message: "could not be read: io error".to_owned(),
                    }],
                    hash: String::new(),
                    mtime_ms: None,
                });
            }
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(DiskRead {
                id: id.to_owned(),
                file: file.clone(),
                text: None,
                workflow: None,
                problems: vec![WorkflowProblem {
                    at: String::new(),
                    message: "could not be read: invalid utf-8".to_owned(),
                }],
                hash: String::new(),
                mtime_ms,
            });
        };
        let hash = sha256_hex(text.as_bytes());
        let parsed = parse_workflow(&text)?;
        return Ok(DiskRead {
            id: id.to_owned(),
            file: file.clone(),
            text: Some(text),
            workflow: parsed.workflow,
            problems: parsed.problems,
            hash,
            mtime_ms,
        });
    }
    Ok(DiskRead {
        id: id.to_owned(),
        file: fallback,
        text: None,
        workflow: None,
        problems: Vec::new(),
        hash: String::new(),
        mtime_ms: None,
    })
}

fn read_library_files(profile: &Path) -> Result<Vec<DiskRead>, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(Vec::new());
    }
    let names = list_workflow_file_names(profile)?;
    let mut by_id: HashMap<String, Vec<String>> = HashMap::new();
    for name in names {
        if let Some(id) = file_stem_id(&name) {
            by_id.entry(id).or_default().push(name);
        }
    }
    let mut ids: Vec<String> = by_id.keys().cloned().collect();
    ids.sort();
    ids.truncate(MAX_LIBRARY);

    let dir = workflows_dir(profile);
    let mut reads = Vec::with_capacity(ids.len());
    for id in ids {
        let mut names = by_id.remove(&id).unwrap_or_default();
        sort_candidates(&id, &mut names);
        let paths: Vec<PathBuf> = names.into_iter().map(|n| dir.join(n)).collect();
        reads.push(read_one_workflow(profile, &id, Some(&paths))?);
    }
    Ok(reads)
}

fn changed_at_for(read: &DiskRead, record: &LibraryRecord, now: i64) -> i64 {
    if let Some(mtime) = read.mtime_ms
        && mtime >= 0
        && mtime <= now
        && record.approved_at.is_none_or(|at| mtime >= at)
    {
        return mtime;
    }
    now
}

fn evaluate_entry(
    read: &DiskRead,
    state: &WorkflowsFile,
    known_tools: &KnownTools,
    now: i64,
) -> EvaluatedEntry {
    let record = state.entries.get(&read.id);
    let source = record
        .map(|r| r.source.clone())
        .unwrap_or_else(|| "user".to_owned());
    let mut problems = read.problems.clone();
    let file_gone = read.text.is_none() && problems.is_empty();
    if file_gone {
        problems.push(WorkflowProblem {
            at: String::new(),
            message: "the file is gone".to_owned(),
        });
    }
    let raw_pins = state.pins.get(&read.id);
    if let Some(ref wf) = read.workflow {
        problems.extend(tool_problems(wf, known_tools, raw_pins));
    }
    let approval = match record.and_then(|r| r.approved.as_deref()) {
        None => "pending",
        Some(h) if h == read.hash => "approved",
        Some(_) => "changed",
    };

    let changed_at = if let Some(rec) = record
        && rec.approved.is_some()
        && approval == "changed"
    {
        if rec.changed_hash.as_deref() == Some(read.hash.as_str()) && rec.changed_at.is_some() {
            rec.changed_at
        } else {
            Some(changed_at_for(read, rec, now))
        }
    } else {
        None
    };

    let edited = record.and_then(|rec| edited_of(rec, file_gone, &read.hash));
    let pending = record.and_then(|rec| {
        let p = rec.pending.as_ref()?;
        let version = match &p.origin {
            Some(WorkflowOrigin::Community { version, .. }) => Some(version.clone()),
            _ => None,
        };
        Some(PendingSummaryData {
            hash: p.hash.clone(),
            version,
            at: p.at,
            edited,
            keepable: true,
        })
    });

    // While an upgraded file awaits approval, preserve all saved pins so diff
    // views can report pinsKept vs pinsDropped; once approved, show live pins.
    let mut pins = raw_pins.cloned().unwrap_or_default();
    if approval == "approved"
        && let Some(ref wf) = read.workflow
    {
        pins.retain(|step_id, _| wf.steps.iter().any(|s| s.id == *step_id && s.by == "agent"));
    }

    EvaluatedEntry {
        id: read.id.clone(),
        source,
        workflow: read.workflow.clone(),
        problems,
        approval,
        hash: read.hash.clone(),
        origin: record.and_then(|r| r.origin.clone()),
        added_at: record.map(|r| r.added_at),
        approved_at: record.and_then(|r| r.approved.as_ref().and(r.approved_at)),
        changed_at,
        pins,
        enabled: record.is_none_or(|r| !r.disabled),
        edited,
        pending,
        kept: record.is_some_and(|r| r.kept.is_some()),
    }
}

struct LibrarySnapshot {
    workflows: Vec<Value>,
    default_yaml: &'static str,
}

fn fetch_library_snapshot(profile: &Path, raw: &Value) -> Result<LibrarySnapshot, &'static str> {
    let state = load_workflows_file(profile)?;
    let known = known_tools_from_raw(raw);
    let reads = read_library_files(profile)?;
    let now = now_ms();
    let workflows = reads
        .iter()
        .map(|r| evaluate_entry(r, &state, &known, now).to_wire())
        .collect();
    Ok(LibrarySnapshot {
        workflows,
        default_yaml: DEFAULT_WORKFLOW_YAML,
    })
}

fn is_library_workflow_usable(
    profile: &Path,
    raw: &Value,
    workflow_id: &str,
    expected_hash: &str,
) -> Result<bool, &'static str> {
    let state = load_workflows_file(profile)?;
    let known = known_tools_from_raw(raw);
    let read = read_one_workflow(profile, workflow_id, None)?;
    if read.text.is_none() || read.hash != expected_hash {
        return Ok(false);
    }
    let entry = evaluate_entry(&read, &state, &known, now_ms());
    Ok(entry.usable())
}

/// Refreshes the library snapshot after a committed write.
fn refresh_after_mutation(profile: &Path, raw: &Value, target: &mut Map<String, Value>) {
    match fetch_library_snapshot(profile, raw) {
        Ok(snap) => {
            target.insert("workflows".into(), Value::Array(snap.workflows));
            target.insert(
                "defaultYaml".into(),
                Value::String(snap.default_yaml.to_owned()),
            );
            target.insert("refreshed".into(), Value::Bool(true));
        }
        Err(_) => {
            target.insert("refreshed".into(), Value::Bool(false));
            target.insert(
                "refreshError".into(),
                Value::String(REQUEST_FAILED.to_owned()),
            );
        }
    }
}

fn prune_pins_in_state(state: &mut WorkflowsFile, workflow_id: &str, workflow: &Workflow) {
    let Some(pins) = state.pins.get_mut(workflow_id) else {
        return;
    };
    pins.retain(|step_id, _| {
        workflow
            .steps
            .iter()
            .any(|s| s.id == *step_id && s.by == "agent")
    });
    if pins.is_empty() {
        state.pins.remove(workflow_id);
    }
}

fn mark_replaced(record: &mut LibraryRecord, text: &str, now: i64) {
    let Some(ref approved) = record.approved else {
        return;
    };
    let next_hash = sha256_hex(text.as_bytes());
    if next_hash == *approved {
        record.changed_hash = None;
        record.changed_at = None;
    } else if record.changed_hash.as_deref() != Some(next_hash.as_str())
        || record.changed_at.is_none()
    {
        record.changed_hash = Some(next_hash);
        record.changed_at = Some(now);
    }
}

// ---------------------------------------------------------------------------
// Action handlers
// ---------------------------------------------------------------------------

fn handle_read(profile: &Path, raw: &Value, workflow_id: &str) -> Result<Value, &'static str> {
    let state = load_workflows_file(profile)?;
    let known = known_tools_from_raw(raw);
    let read = read_one_workflow(profile, workflow_id, None)?;
    let now = now_ms();
    let entry = evaluate_entry(&read, &state, &known, now);
    let workflow_wire = entry.to_wire();
    let record = state.entries.get(workflow_id);

    let evaluated = evaluate_review_read(&entry, read.text.as_deref());

    // Approved baseline snapshot when `approval == "changed"`.
    let (approved_text, approved_workflow, has_approved_obj) = if entry.approval == "changed"
        && let Some(rec) = record
        && let Some(ref approved_hash) = rec.approved
    {
        let text =
            read_verified_snapshot_text(&approved_file_of(profile, workflow_id), approved_hash)?;
        let wf = match text.as_deref() {
            Some(t) => parse_workflow(t)?.workflow,
            None => None,
        };
        let wire_text =
            text.filter(|t| !has_forbidden_multiline(t) && t.len() <= WORKFLOW_FILE_BYTES);
        (wire_text, wf, true)
    } else {
        (None, None, false)
    };

    let review_summary = build_review_summary(
        entry.workflow.as_ref(),
        entry.approval,
        approved_workflow.as_ref(),
        &entry.pins,
    );

    // Waiting pending version snapshot when `record.pending` exists.
    let pending_wire = if let Some(ref summary) = entry.pending {
        let pending_text =
            read_verified_snapshot_text(&pending_file_of(profile, workflow_id), &summary.hash)?;
        if let Some(ref ptext) = pending_text {
            let parsed = parse_workflow(ptext)?;
            let problems = match parsed.workflow.as_ref() {
                Some(pw) => tool_problems(pw, &known, None),
                None => parsed.problems,
            };
            project_pending_read(
                summary,
                Some(ptext),
                parsed.workflow.as_ref(),
                &problems,
                &entry,
            )
        } else {
            Value::Null
        }
    } else {
        Value::Null
    };

    Ok(json!({
        "action": "read",
        "workflow": workflow_wire,
        "text": evaluated.text,
        "approvedText": approved_text,
        "reviewHash": evaluated.review_hash,
        "reviewable": evaluated.reviewable,
        "reviewBlockedReason": evaluated.review_blocked_reason,
        "pending": pending_wire,
        "reviewSummary": review_summary,
        "approvedChanged": entry.approval == "changed" || has_approved_obj,
        "approvedAt": entry.approved_at.filter(|&t| t >= 0),
        "changedAt": entry.changed_at.filter(|&t| t >= 0),
    }))
}

fn handle_validate(text: &str) -> Result<Value, &'static str> {
    let inspected = inspect_workflow_yaml(text)?;
    let syntax_error = inspected.syntax_error.as_deref().map(|msg| {
        let clean = safe_display(msg, MAX_PROBLEM_MSG_CHARS);
        if clean.is_empty() {
            "Invalid YAML syntax".to_owned()
        } else {
            clean
        }
    });
    let problems = inspected
        .view
        .as_ref()
        .map(|v| project_problems(&v.problems))
        .unwrap_or_default();
    let valid = syntax_error.is_none() && inspected.view.is_some() && problems.is_empty();
    let empty_pins = BTreeMap::new();
    let steps = inspected
        .view
        .as_ref()
        .and_then(|v| v.workflow.as_ref())
        .map(|wf| project_steps(Some(wf), &empty_pins))
        .unwrap_or_default();
    let name = inspected
        .view
        .as_ref()
        .map(|v| safe_display(&v.name, MAX_DISPLAY_CHARS))
        .filter(|s| !s.is_empty());
    let format = inspected.view.as_ref().and_then(|v| v.format);
    let (ast_meta, ast_steps) = project_ast_view(inspected.view.as_ref());

    Ok(json!({
        "action": "validate",
        "valid": valid,
        "syntaxError": syntax_error,
        "problems": problems,
        "name": name,
        "format": format,
        "stepCount": steps.len(),
        "steps": steps,
        "astMeta": ast_meta,
        "astSteps": ast_steps,
    }))
}

fn publish_new_workflow_file(
    profile: &Path,
    name: &str,
    text: &str,
) -> Result<String, &'static str> {
    let existing = list_workflow_file_names(profile)?;
    let mut taken: HashSet<String> = HashSet::new();
    for fname in &existing {
        if let Some(id) = file_stem_id(fname) {
            taken.insert(id);
        }
    }
    if taken.len() >= MAX_LIBRARY {
        return Err("operation_restricted");
    }
    let dir = workflows_dir(profile);
    ensure_safe_dir(&dir)?;

    let base = workflow_slug(name);
    let mut id = base.clone();
    for n in 2usize.. {
        if !taken.contains(&id) {
            let target = dir.join(format!("{id}.yaml"));
            match write_new_exclusive(&target, text.as_bytes()) {
                Ok(()) => return Ok(id),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(REQUEST_FAILED),
            }
        }
        let candidate = format!("{base}-{n}");
        id = if candidate.len() > WORKFLOW_ID_CHARS {
            candidate[..WORKFLOW_ID_CHARS].to_owned()
        } else {
            candidate
        };
    }
    Err(REQUEST_FAILED)
}

fn handle_add_file(
    profile: &Path,
    raw: &Value,
    file_name: &str,
    text: &str,
) -> Result<Value, &'static str> {
    let mut state = load_workflows_file(profile)?;
    let parsed = parse_workflow(text)?;
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let slug_name = parsed
        .workflow
        .as_ref()
        .map(|w| w.name.as_str())
        .unwrap_or(stem);

    // Check library limit before writing anything.
    let existing = list_workflow_file_names(profile)?;
    let count: HashSet<String> = existing.iter().filter_map(|f| file_stem_id(f)).collect();
    if count.len() >= MAX_LIBRARY {
        return Err("operation_restricted");
    }

    let id = publish_new_workflow_file(profile, slug_name, text)?;
    let now = now_ms();
    let hash = sha256_hex(text.as_bytes());
    state.entries.insert(
        id.clone(),
        LibraryRecord {
            source: "file".to_owned(),
            origin: Some(WorkflowOrigin::File {
                name: file_name.to_owned(),
            }),
            added_at: now,
            approved: None,
            approved_at: None,
            changed_hash: None,
            changed_at: None,
            disabled: false,
            pending: None,
            kept: None,
            installed: Some(hash.clone()),
        },
    );
    save_workflows_file(profile, &state)?;

    let known = known_tools_from_raw(raw);
    let read = DiskRead {
        id: id.clone(),
        file: workflows_dir(profile).join(format!("{id}.yaml")),
        text: Some(text.to_owned()),
        workflow: parsed.workflow,
        problems: parsed.problems,
        hash,
        mtime_ms: Some(now),
    };
    let workflow_wire = evaluate_entry(&read, &state, &known, now).to_wire();

    let mut out = Map::new();
    out.insert("action".into(), Value::String("add".to_owned()));
    out.insert("workflow".into(), workflow_wire);
    refresh_after_mutation(profile, raw, &mut out);
    Ok(Value::Object(out))
}

fn handle_save(
    profile: &Path,
    raw: &Value,
    workflow_id: Option<&str>,
    text: &str,
    approve: bool,
) -> Result<(Value, bool), &'static str> {
    // Validate draft first before touching disk (matching live-workflows.ts).
    let check = handle_validate(text)?;
    if check.get("valid") != Some(&Value::Bool(true)) {
        return Ok((
            json!({
                "action": "save",
                "saved": false,
                "workflow": Value::Null,
                "text": Value::Null,
                "syntaxError": check["syntaxError"],
                "problems": check["problems"],
            }),
            false,
        ));
    }

    let parsed = parse_workflow(text)?;
    let Some(parsed_wf) = parsed.workflow else {
        return Ok((
            json!({
                "action": "save",
                "saved": false,
                "workflow": Value::Null,
                "text": Value::Null,
                "syntaxError": Value::Null,
                "problems": project_problems(&parsed.problems),
            }),
            false,
        ));
    };

    let mut state = load_workflows_file(profile)?;
    let now = now_ms();

    let id = if let Some(existing_id) = workflow_id {
        let existing_read = read_one_workflow(profile, existing_id, None)?;
        let has_record = state.entries.contains_key(existing_id);
        if existing_read.text.is_none() && !has_record {
            return Err("not_found");
        }
        let dir = workflows_dir(profile);
        ensure_safe_dir(&dir)?;
        let gone = existing_read.text.is_none() && existing_read.problems.is_empty();
        if gone {
            match write_new_exclusive(&existing_read.file, text.as_bytes()) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Err("conflict"),
                Err(_) => return Err(REQUEST_FAILED),
            }
        } else {
            write_atomic_bytes(&existing_read.file, text.as_bytes())?;
        }
        let record = state
            .entries
            .entry(existing_id.to_owned())
            .or_insert_with(|| LibraryRecord {
                source: "user".to_owned(),
                origin: None,
                added_at: now,
                approved: None,
                approved_at: None,
                changed_hash: None,
                changed_at: None,
                disabled: false,
                pending: None,
                kept: None,
                installed: None,
            });
        mark_replaced(record, text, now);
        existing_id.to_owned()
    } else {
        // Check library limit before writing.
        let existing = list_workflow_file_names(profile)?;
        let count: HashSet<String> = existing.iter().filter_map(|f| file_stem_id(f)).collect();
        if count.len() >= MAX_LIBRARY {
            return Err("operation_restricted");
        }
        let new_id = publish_new_workflow_file(profile, &parsed_wf.name, text)?;
        state.entries.insert(
            new_id.clone(),
            LibraryRecord {
                source: "user".to_owned(),
                origin: None,
                added_at: now,
                approved: None,
                approved_at: None,
                changed_hash: None,
                changed_at: None,
                disabled: false,
                pending: None,
                kept: None,
                installed: None,
            },
        );
        new_id
    };

    let hash = sha256_hex(text.as_bytes());
    if approve {
        write_atomic_bytes(&approved_file_of(profile, &id), text.as_bytes())?;
        if let Some(rec) = state.entries.get_mut(&id) {
            rec.approved = Some(hash.clone());
            rec.approved_at = Some(now);
            rec.changed_hash = None;
            rec.changed_at = None;
        }
        prune_pins_in_state(&mut state, &id, &parsed_wf);
    }
    save_workflows_file(profile, &state)?;

    let known = known_tools_from_raw(raw);
    let saved_read = DiskRead {
        id: id.clone(),
        file: workflows_dir(profile).join(format!("{id}.yaml")),
        text: Some(text.to_owned()),
        workflow: Some(parsed_wf),
        problems: Vec::new(),
        hash,
        mtime_ms: Some(now),
    };
    let entry = evaluate_entry(&saved_read, &state, &known, now);
    let problems_wire = project_problems(&entry.problems);
    let workflow_wire = entry.to_wire();

    let mut out = Map::new();
    out.insert("action".into(), Value::String("save".to_owned()));
    out.insert("saved".into(), Value::Bool(true));
    out.insert("workflow".into(), workflow_wire);
    out.insert("text".into(), Value::String(text.to_owned()));
    out.insert("syntaxError".into(), Value::Null);
    out.insert("problems".into(), Value::Array(problems_wire));
    refresh_after_mutation(profile, raw, &mut out);
    Ok((Value::Object(out), true))
}

fn handle_approve(
    profile: &Path,
    raw: &Value,
    workflow_id: &str,
    hash: &str,
) -> Result<Value, &'static str> {
    let mut state = load_workflows_file(profile)?;
    let known = known_tools_from_raw(raw);
    let now = now_ms();

    let promoting_pending = state
        .entries
        .get(workflow_id)
        .and_then(|r| r.pending.as_ref())
        .is_some_and(|p| p.hash == hash);

    let (promoted_text, promoted_wf, replaced_copy) = if promoting_pending {
        // Validate pending file & YAML completely BEFORE mutating disk.
        let pending_path = pending_file_of(profile, workflow_id);
        let Some(pending_text) = read_verified_snapshot_text(&pending_path, hash)? else {
            return Err("conflict");
        };
        let parsed = parse_workflow(&pending_text)?;
        let Some(pending_wf) = parsed.workflow else {
            return Err("invalid_request");
        };
        if !tool_problems(&pending_wf, &known, None).is_empty() {
            return Err("invalid_request");
        }

        let current_read = read_one_workflow(profile, workflow_id, None)?;
        let target_file = target_file_of(profile, workflow_id)?;
        let file_gone = current_read.text.is_none() && current_read.problems.is_empty();
        let rec_clone = state.entries.get(workflow_id).cloned().ok_or("conflict")?;

        let copy_id = if edited_of(&rec_clone, file_gone, &current_read.hash) == Some(false) {
            None
        } else {
            let approved_text = match rec_clone.approved.as_deref() {
                Some(ah) => {
                    read_verified_snapshot_text(&approved_file_of(profile, workflow_id), ah)?
                }
                None => None,
            };
            let pins_json = state
                .pins
                .get(workflow_id)
                .map(|m| {
                    let mut map = Map::new();
                    for (k, v) in m {
                        map.insert(k.clone(), v.to_json());
                    }
                    Value::Object(map)
                })
                .unwrap_or_else(|| json!({}));
            let replaced_state = ReplacedState {
                by: hash.to_owned(),
                record: rec_clone.to_json(),
                pins: pins_json,
                approved_text,
            };
            let mut kept_copy = None;
            for _ in 0..3 {
                let fresh_read = read_one_workflow(profile, workflow_id, None)?;
                let fresh_gone = fresh_read.text.is_none() && fresh_read.problems.is_empty();
                if edited_of(&rec_clone, fresh_gone, &fresh_read.hash) == Some(false) {
                    kept_copy = None;
                    break;
                }
                let cid = keep_replaced_copy(
                    profile,
                    workflow_id,
                    &fresh_read.file,
                    &replaced_state,
                    now,
                )?;
                if replaced_copy_matches(profile, workflow_id, &cid, &fresh_read.file) {
                    kept_copy = Some(cid);
                    break;
                }
                let _ = drop_replaced_copy(profile, workflow_id, &cid);
            }
            if kept_copy.is_none()
                && edited_of(&rec_clone, file_gone, &current_read.hash) != Some(false)
            {
                return Err("conflict");
            }
            kept_copy
        };

        if let Err(err) = write_atomic_bytes(&target_file, pending_text.as_bytes()) {
            if let Some(ref cid) = copy_id {
                let _ = drop_replaced_copy(profile, workflow_id, cid);
            }
            return Err(err);
        }

        if let Some(rec) = state.entries.get_mut(workflow_id) {
            if let Some(pending) = rec.pending.take()
                && let Some(origin) = pending.origin
            {
                rec.origin = Some(origin);
            }
            rec.installed = Some(hash.to_owned());
            rec.kept = None;
        }
        let _ = remove_file_if_exists(&pending_path);
        if copy_id.is_some() {
            prune_replaced_copies(profile, workflow_id);
        }

        (pending_text, pending_wf, copy_id)
    } else {
        let read = read_one_workflow(profile, workflow_id, None)?;
        let Some(text) = read.text else {
            return Err("not_found");
        };
        if read.hash != hash {
            return Err("conflict");
        }
        let Some(wf) = read.workflow else {
            return Err("invalid_request");
        };
        (text, wf, None)
    };

    // Write approved snapshot & update record.
    if let Err(err) = write_atomic_bytes(
        &approved_file_of(profile, workflow_id),
        promoted_text.as_bytes(),
    ) {
        if let Some(ref cid) = replaced_copy
            && let Ok(target) = target_file_of(profile, workflow_id)
        {
            let _ = put_back_replaced_copy(profile, workflow_id, cid, &target);
        }
        return Err(err);
    }

    let record = state
        .entries
        .entry(workflow_id.to_owned())
        .or_insert_with(|| LibraryRecord {
            source: "user".to_owned(),
            origin: None,
            added_at: now,
            approved: None,
            approved_at: None,
            changed_hash: None,
            changed_at: None,
            disabled: false,
            pending: None,
            kept: None,
            installed: None,
        });
    let same_approval = record.approved.as_deref() == Some(hash);
    record.approved = Some(hash.to_owned());
    if !same_approval || record.approved_at.is_none() {
        record.approved_at = Some(now);
    }
    record.changed_hash = None;
    record.changed_at = None;
    prune_pins_in_state(&mut state, workflow_id, &promoted_wf);
    save_workflows_file(profile, &state)?;

    let final_read = DiskRead {
        id: workflow_id.to_owned(),
        file: workflows_dir(profile).join(format!("{workflow_id}.yaml")),
        text: Some(promoted_text),
        workflow: Some(promoted_wf),
        problems: Vec::new(),
        hash: hash.to_owned(),
        mtime_ms: Some(now),
    };
    let workflow_wire = evaluate_entry(&final_read, &state, &known, now).to_wire();

    let mut out = Map::new();
    out.insert("action".into(), Value::String("approve".to_owned()));
    out.insert("workflow".into(), workflow_wire);
    out.insert(
        "replacedCopy".into(),
        replaced_copy.map_or(Value::Null, Value::String),
    );
    refresh_after_mutation(profile, raw, &mut out);
    Ok(Value::Object(out))
}

fn handle_keep_mine(
    profile: &Path,
    raw: &Value,
    workflow_id: &str,
    hash: &str,
) -> Result<Value, &'static str> {
    let mut state = load_workflows_file(profile)?;
    // Verify current file is readable/parseable before mutating.
    let current_read = read_one_workflow(profile, workflow_id, None)?;

    let record = state.entries.get_mut(workflow_id).ok_or("conflict")?;
    if record.pending.as_ref().map(|p| p.hash.as_str()) != Some(hash) {
        return Err("conflict");
    }
    record.kept = record.pending.take();
    remove_file_if_exists(&pending_file_of(profile, workflow_id))?;
    save_workflows_file(profile, &state)?;

    let known = known_tools_from_raw(raw);
    let workflow_wire = evaluate_entry(&current_read, &state, &known, now_ms()).to_wire();

    let mut out = Map::new();
    out.insert("action".into(), Value::String("keepMine".to_owned()));
    out.insert("workflow".into(), workflow_wire);
    refresh_after_mutation(profile, raw, &mut out);
    Ok(Value::Object(out))
}

fn handle_undo_approve(
    profile: &Path,
    raw: &Value,
    workflow_id: &str,
    copy_id: &str,
) -> Result<Value, &'static str> {
    if !is_valid_copy_id(copy_id) {
        return Err("not_found");
    }
    let mut state = load_workflows_file(profile)?;
    let current_rec = state.entries.get(workflow_id).cloned().ok_or("not_found")?;
    let replaced = read_replaced_state(profile, workflow_id, copy_id)?.ok_or("not_found")?;

    let old_record = LibraryRecord::from_json(&replaced.record).ok_or("not_found")?;
    let mut old_pins = BTreeMap::new();
    if let Some(pins_obj) = replaced.pins.as_object() {
        for (step_id, pick_val) in pins_obj {
            if let Some(pick) = StepPick::from_stored_json(pick_val) {
                old_pins.insert(step_id.clone(), pick);
            }
        }
    }

    let current_read = read_one_workflow(profile, workflow_id, None)?;
    let Some(current_text) = current_read.text else {
        return Err("conflict");
    };
    if current_read.hash != replaced.by {
        return Err("conflict");
    }

    // Verify backup YAML exists and parses cleanly before writing anything.
    let backup_yaml_path = state::replaced_dir(profile)
        .join(workflow_id)
        .join(format!("{copy_id}.yaml"));
    let Some((backup_bytes, _)) =
        read_checked_file_bytes(&backup_yaml_path, WORKFLOW_FILE_BYTES as u64)?
    else {
        return Err("not_found");
    };
    let backup_text = String::from_utf8(backup_bytes).map_err(|_| REQUEST_FAILED)?;
    let backup_parsed = parse_workflow(&backup_text)?;

    // Restore pending file if no newer version arrived since.
    let newer = current_rec.pending.clone();
    if newer.is_none() && old_record.pending.is_some() {
        write_atomic_bytes(
            &pending_file_of(profile, workflow_id),
            current_text.as_bytes(),
        )?;
    }
    if let Some(ref approved_text) = replaced.approved_text {
        write_atomic_bytes(
            &approved_file_of(profile, workflow_id),
            approved_text.as_bytes(),
        )?;
    }

    put_back_replaced_copy(profile, workflow_id, copy_id, &current_read.file)?;

    let mut restored = old_record;
    if newer.is_some() {
        restored.pending = newer;
    }
    restored.disabled = current_rec.disabled;
    state.entries.insert(workflow_id.to_owned(), restored);

    let mut merged_pins = old_pins;
    if let Some(cur_pins) = state.pins.get(workflow_id) {
        for (k, v) in cur_pins {
            merged_pins.insert(k.clone(), v.clone());
        }
    }
    if !merged_pins.is_empty() {
        state.pins.insert(workflow_id.to_owned(), merged_pins);
    }
    save_workflows_file(profile, &state)?;
    let _ = drop_replaced_copy(profile, workflow_id, copy_id);

    let now = now_ms();
    let known = known_tools_from_raw(raw);
    let restored_read = DiskRead {
        id: workflow_id.to_owned(),
        file: current_read.file,
        hash: sha256_hex(backup_text.as_bytes()),
        text: Some(backup_text),
        workflow: backup_parsed.workflow,
        problems: backup_parsed.problems,
        mtime_ms: Some(now),
    };
    let workflow_wire = evaluate_entry(&restored_read, &state, &known, now).to_wire();

    let mut out = Map::new();
    out.insert("action".into(), Value::String("undoApprove".to_owned()));
    out.insert("workflow".into(), workflow_wire);
    refresh_after_mutation(profile, raw, &mut out);
    Ok(Value::Object(out))
}

fn handle_remove(profile: &Path, raw: &Value, workflow_id: &str) -> Result<Value, &'static str> {
    let mut state = load_workflows_file(profile)?;
    let files = matching_files_of(profile, workflow_id)?;
    for f in files {
        remove_file_if_exists(&f)?;
    }
    remove_file_if_exists(&approved_file_of(profile, workflow_id))?;
    remove_file_if_exists(&pending_file_of(profile, workflow_id))?;
    drop_all_replaced_copies(profile, workflow_id)?;
    state.entries.remove(workflow_id);
    state.pins.remove(workflow_id);
    save_workflows_file(profile, &state)?;

    let mut out = Map::new();
    out.insert("action".into(), Value::String("remove".to_owned()));
    out.insert("workflowId".into(), Value::String(workflow_id.to_owned()));
    refresh_after_mutation(profile, raw, &mut out);
    Ok(Value::Object(out))
}

fn handle_set_enabled(
    profile: &Path,
    raw: &Value,
    workflow_id: &str,
    enabled: bool,
) -> Result<Value, &'static str> {
    let mut state = load_workflows_file(profile)?;
    let read = read_one_workflow(profile, workflow_id, None)?;
    if read.text.is_none() && !state.entries.contains_key(workflow_id) {
        return Err("not_found");
    }
    let now = now_ms();
    let record = state
        .entries
        .entry(workflow_id.to_owned())
        .or_insert_with(|| LibraryRecord {
            source: "user".to_owned(),
            origin: None,
            added_at: now,
            approved: None,
            approved_at: None,
            changed_hash: None,
            changed_at: None,
            disabled: false,
            pending: None,
            kept: None,
            installed: None,
        });
    record.disabled = !enabled;
    save_workflows_file(profile, &state)?;

    let known = known_tools_from_raw(raw);
    let workflow_wire = evaluate_entry(&read, &state, &known, now).to_wire();

    let mut out = Map::new();
    out.insert("action".into(), Value::String("setEnabled".to_owned()));
    out.insert("workflow".into(), workflow_wire);
    refresh_after_mutation(profile, raw, &mut out);
    Ok(Value::Object(out))
}

fn check_agent_for_pin(profile: &Path, raw: &Value, agent_id: &str) -> Result<(), &'static str> {
    let agents_frame = crate::desktop::agents::agents(profile, raw)?;
    let listed = agents_frame
        .get("agents")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    let target = listed
        .iter()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
        .ok_or("agent_unavailable")?;
    let state = target
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unavailable");
    if state == "missing" || state == "unavailable" {
        return Err("agent_unavailable");
    }
    if state == "auth_required" {
        return Err("auth_required");
    }

    // Check cached `state/agents.json` for explicit `signIn: "required"`.
    if validate_profile_root(profile)? {
        let state_dir = profile.join("state");
        if probe_safe_dir(&state_dir)? {
            let path = state_dir.join("agents.json");
            if let Some((bytes, _)) = read_checked_file_bytes(&path, MAX_WORKFLOWS_JSON_BYTES)? {
                let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
                let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
                let root: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
                if root.get("version").and_then(Value::as_u64) != Some(1) {
                    return Err(UNSUPPORTED_VERSION);
                }
                if root
                    .get("agents")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get(agent_id))
                    .and_then(Value::as_object)
                    .and_then(|e| e.get("signIn"))
                    .and_then(Value::as_str)
                    == Some("required")
                {
                    return Err("auth_required");
                }
            }
        }
    }
    Ok(())
}

fn validate_plan_request(
    profile: &Path,
    raw: &Value,
    obj: &Map<String, Value>,
) -> Result<(), &'static str> {
    if let Some(pid) = obj.get("planId") {
        let _ = parse_plan_id(Some(pid))?;
    }
    let prompt_raw = obj
        .get("prompt")
        .and_then(Value::as_str)
        .ok_or("missing_text")?;
    if has_forbidden_multiline(prompt_raw) {
        return Err("invalid_request");
    }
    let prompt = prompt_raw.trim();
    if prompt.is_empty() {
        return Err("empty_text");
    }
    if utf16_len(prompt) > TASK_TEXT_CHARS {
        return Err("text_too_long");
    }
    if let Some(yaml) = obj.get("currentYaml") {
        let _ = parse_yaml_text(Some(yaml))?;
    }
    if let Some(history) = obj.get("history") {
        let arr = history.as_array().ok_or("invalid_request")?;
        if arr.len() > 16 {
            return Err("invalid_request");
        }
        for item in arr {
            let iobj = item.as_object().ok_or("invalid_request")?;
            assert_allowed_keys(iobj, &["role", "text"])?;
            if !matches!(
                iobj.get("role").and_then(Value::as_str),
                Some("user" | "assistant")
            ) {
                return Err("invalid_request");
            }
            let text = iobj
                .get("text")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if has_forbidden_multiline(text) || utf16_len(text) > 8_000 {
                return Err("invalid_request");
            }
        }
    }
    if let Some(prefs) = obj.get("prefs") {
        let pobj = prefs.as_object().ok_or("invalid_request")?;
        assert_allowed_keys(pobj, &["addReview", "allowParallel"])?;
        if pobj.get("addReview").is_some_and(|v| !v.is_boolean())
            || pobj.get("allowParallel").is_some_and(|v| !v.is_boolean())
        {
            return Err("invalid_request");
        }
    }
    let _ = parse_optional_bounded_string(obj.get("language"), 32, false)?;
    let _ = parse_optional_bounded_string(obj.get("projectPath"), 1024, true)?;
    if let Some(aid_val) = obj.get("agentId").filter(|v| !v.is_null()) {
        let aid = parse_workflow_agent_id(Some(aid_val))?;
        check_agent_for_pin(profile, raw, &aid)?;
    }
    Ok(())
}

fn load_cached_options_state(
    profile: &Path,
) -> Result<HashMap<String, (bool, Vec<String>, HashMap<String, Vec<String>>)>, &'static str> {
    let mut out = HashMap::new();
    if !validate_profile_root(profile)? {
        return Ok(out);
    }
    let state_dir = profile.join("state");
    if !probe_safe_dir(&state_dir)? {
        return Ok(out);
    }
    let path = state_dir.join("agent-options.json");
    let Some((bytes, _)) = read_checked_file_bytes(&path, MAX_WORKFLOWS_JSON_BYTES)? else {
        return Ok(out);
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(out);
    };
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Ok(root) = serde_json::from_str::<Value>(trimmed) else {
        return Ok(out);
    };
    let Some(agents_map) = root.get("agents").and_then(Value::as_object) else {
        return Ok(out);
    };
    for (aid, entry) in agents_map {
        let Some(eobj) = entry.as_object() else {
            continue;
        };
        let provisional = eobj
            .get("provisional")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut agent_efforts = Vec::new();
        if let Some(cfg) = eobj.get("config").and_then(Value::as_array) {
            for opt in cfg {
                let is_effort = matches!(
                    opt.get("category").and_then(Value::as_str),
                    Some("thought_level")
                ) || matches!(
                    opt.get("id").and_then(Value::as_str),
                    Some("effort" | "thought_level" | "reasoning_effort")
                );
                if !is_effort {
                    continue;
                }
                if let Some(choices) = opt.get("options").and_then(Value::as_array) {
                    for c in choices {
                        if let Some(v) = c
                            .get("value")
                            .and_then(Value::as_str)
                            .map(|s| safe_display(s, EFFORT_MAX))
                            .filter(|s| !s.is_empty())
                            && !agent_efforts.contains(&v)
                        {
                            agent_efforts.push(v);
                        }
                    }
                }
            }
        }
        let mut model_efforts: HashMap<String, Vec<String>> = HashMap::new();
        if let Some(levels) = eobj.get("levels").and_then(Value::as_object) {
            for (model_id, opt) in levels {
                let mut list = Vec::new();
                if let Some(choices) = opt.get("options").and_then(Value::as_array) {
                    for c in choices {
                        if let Some(v) = c
                            .get("value")
                            .and_then(Value::as_str)
                            .map(|s| safe_display(s, EFFORT_MAX))
                            .filter(|s| !s.is_empty())
                            && !list.contains(&v)
                        {
                            list.push(v);
                        }
                    }
                }
                if !list.is_empty() {
                    model_efforts.insert(model_id.clone(), list);
                }
            }
        }
        out.insert(aid.clone(), (provisional, agent_efforts, model_efforts));
    }
    Ok(out)
}

fn load_wire_projects(profile: &Path) -> Result<Vec<Value>, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(Vec::new());
    }
    let state_dir = profile.join("state");
    if !probe_safe_dir(&state_dir)? {
        return Ok(Vec::new());
    }
    let path = state_dir.join("projects.json");
    let Some((bytes, _)) = read_checked_file_bytes(&path, MAX_WORKFLOWS_JSON_BYTES)? else {
        return Ok(Vec::new());
    };
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let root: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    let obj = root.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(UNSUPPORTED_VERSION);
    }
    let arr = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    let mut projects = Vec::new();
    for entry in arr {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(p) = rec
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let fallback_name = Path::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(p);
        let name = rec
            .get("name")
            .and_then(Value::as_str)
            .map(|s| safe_display(s, MAX_DISPLAY_CHARS))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| safe_display(fallback_name, MAX_DISPLAY_CHARS));
        let missing = !Path::new(p).is_dir();
        projects.push(json!({
            "path": p,
            "name": name,
            "missing": missing,
        }));
    }
    Ok(projects)
}

fn handle_options(
    profile: &Path,
    raw: &Value,
    prepare: Option<&[String]>,
) -> Result<Value, &'static str> {
    let mut cached_opts = load_cached_options_state(profile)?;
    let mut read_failed: HashSet<String> = HashSet::new();

    if let Some(wanted) = prepare {
        let mut refreshed_any = false;
        for aid in wanted {
            let needs_read = match cached_opts.get(aid) {
                None => true,
                Some((provisional, _, _)) => *provisional,
            };
            if needs_read {
                match crate::desktop::agents::refresh(profile, raw, aid, None) {
                    Ok(_) => refreshed_any = true,
                    Err(_) => {
                        read_failed.insert(aid.clone());
                    }
                }
            }
        }
        if refreshed_any {
            cached_opts = load_cached_options_state(profile)?;
        }
    }

    let agents_frame = crate::desktop::agents::agents(profile, raw)?;
    let raw_agents = agents_frame
        .get("agents")
        .and_then(Value::as_array)
        .ok_or(REQUEST_FAILED)?;
    let projects = load_wire_projects(profile)?;

    let mut req = Map::new();
    req.insert(
        "action".into(),
        Value::String("workflowSettings".to_owned()),
    );
    let wf_settings = handle_settings_action(profile, raw, "workflowSettings", &req).ok();
    let mut allowed_map: HashMap<String, (bool, bool)> = HashMap::new();
    if let Some(arr) = wf_settings
        .as_ref()
        .and_then(|s| s.get("agents"))
        .and_then(Value::as_array)
    {
        for item in arr {
            if let Some(aid) = item.get("agentId").and_then(Value::as_str) {
                let allowed = item.get("allowed").and_then(Value::as_bool).unwrap_or(true);
                let by_default = item
                    .get("byDefault")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                allowed_map.insert(aid.to_owned(), (allowed, by_default));
            }
        }
    }
    let auto_model_pool = wf_settings
        .as_ref()
        .and_then(|s| s.get("autoModelPool"))
        .cloned()
        .unwrap_or(Value::Null);

    let mut agents = Vec::new();
    for item in raw_agents {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_agent_id(id) || id == "fake-agent" || harness_of(id) == "external" {
            continue;
        }
        let harness_id = harness_of(id);
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(|s| safe_display(s, MAX_DISPLAY_CHARS))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.to_owned());
        let state = match item.get("state").and_then(Value::as_str) {
            Some(s @ ("available" | "unchecked" | "missing" | "auth_required" | "unavailable")) => {
                s
            }
            _ => "unavailable",
        };
        let (allowed_for_auto, by_default_for_auto) =
            allowed_map.get(id).copied().unwrap_or((true, true));
        let (needs_read, agent_efforts, model_efforts) = match cached_opts.get(id) {
            None => (state != "auth_required", Vec::new(), HashMap::new()),
            Some((provisional, effs, meffs)) => (
                *provisional && state != "auth_required",
                effs.clone(),
                meffs.clone(),
            ),
        };
        let default_model = item.get("model").and_then(Value::as_str);
        let mut models = Vec::new();
        if let Some(raw_models) = item.get("models").and_then(Value::as_array) {
            for m in raw_models {
                let Some(mid_raw) = m
                    .get("value")
                    .or_else(|| m.get("id"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let mid = safe_display(mid_raw, AUTO_MODEL_ID_CHARS);
                if mid.is_empty() {
                    continue;
                }
                let mname = m
                    .get("name")
                    .or_else(|| m.get("label"))
                    .and_then(Value::as_str)
                    .map(|s| safe_display(s, MAX_DISPLAY_CHARS))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| mid.clone());
                let efforts = model_efforts
                    .get(mid_raw)
                    .cloned()
                    .or_else(|| (default_model == Some(mid_raw)).then(|| agent_efforts.clone()))
                    .unwrap_or_default();
                models.push(json!({
                    "id": mid,
                    "name": mname,
                    "efforts": efforts,
                }));
            }
        }
        let mut agent_obj = Map::new();
        agent_obj.insert("id".into(), Value::String(id.to_owned()));
        agent_obj.insert("name".into(), Value::String(name));
        agent_obj.insert("harnessId".into(), Value::String(harness_id.to_owned()));
        agent_obj.insert("state".into(), Value::String(state.to_owned()));
        agent_obj.insert("allowedForAuto".into(), Value::Bool(allowed_for_auto));
        agent_obj.insert("byDefaultForAuto".into(), Value::Bool(by_default_for_auto));
        agent_obj.insert("models".into(), Value::Array(models));
        agent_obj.insert("efforts".into(), json!(agent_efforts));
        agent_obj.insert("needsRead".into(), Value::Bool(needs_read));
        if read_failed.contains(id) && needs_read {
            agent_obj.insert("readFailed".into(), Value::Bool(true));
        }
        agents.push(Value::Object(agent_obj));
    }

    Ok(json!({
        "action": "options",
        "agents": agents,
        "projects": projects,
        "autoModelPool": auto_model_pool,
    }))
}

fn handle_duplicate(
    profile: &Path,
    raw: &Value,
    workflow_id: &str,
    approve: bool,
) -> Result<Value, &'static str> {
    let read = read_one_workflow(profile, workflow_id, None)?;
    let Some(source_text) = read.text else {
        return Err("not_found");
    };
    if source_text.trim().is_empty()
        || has_forbidden_multiline(&source_text)
        || source_text.len() > WORKFLOW_FILE_BYTES
    {
        return Err("invalid_request");
    }
    let source_name = read
        .workflow
        .as_ref()
        .map(|w| w.name.as_str())
        .unwrap_or(workflow_id);
    let copy_name = build_copy_name(source_name);
    let copied_text = patch_workflow_name(&source_text, &copy_name)?;
    let (saved, mutated) = handle_save(profile, raw, None, &copied_text, approve)?;
    if !mutated || saved.get("saved") != Some(&Value::Bool(true)) {
        return Err("invalid_request");
    }
    let mut out = Map::new();
    out.insert("action".into(), Value::String("duplicate".to_owned()));
    out.insert("workflow".into(), saved["workflow"].clone());
    out.insert("text".into(), saved["text"].clone());
    if let Some(refreshed) = saved.get("refreshed") {
        out.insert("refreshed".into(), refreshed.clone());
    }
    if let Some(wfs) = saved.get("workflows") {
        out.insert("workflows".into(), wfs.clone());
    }
    if let Some(dy) = saved.get("defaultYaml") {
        out.insert("defaultYaml".into(), dy.clone());
    }
    if let Some(re) = saved.get("refreshError") {
        out.insert("refreshError".into(), re.clone());
    }
    Ok(Value::Object(out))
}

fn handle_pin(
    profile: &Path,
    raw: &Value,
    workflow_id: &str,
    step_id: &str,
    pick: Option<StepPick>,
) -> Result<Value, &'static str> {
    let mut state = load_workflows_file(profile)?;
    let read = read_one_workflow(profile, workflow_id, None)?;
    let has_agent_step = read
        .workflow
        .as_ref()
        .is_some_and(|wf| wf.steps.iter().any(|s| s.id == step_id && s.by == "agent"));
    if !has_agent_step {
        return Err("invalid_request");
    }
    if let Some(ref p) = pick {
        check_agent_for_pin(profile, raw, &p.agent_id)?;
    }

    match pick {
        None => {
            if let Some(pins) = state.pins.get_mut(workflow_id) {
                pins.remove(step_id);
                if pins.is_empty() {
                    state.pins.remove(workflow_id);
                }
            }
        }
        Some(p) => {
            state
                .pins
                .entry(workflow_id.to_owned())
                .or_default()
                .insert(step_id.to_owned(), p);
        }
    }
    save_workflows_file(profile, &state)?;

    let known = known_tools_from_raw(raw);
    let workflow_wire = evaluate_entry(&read, &state, &known, now_ms()).to_wire();

    let mut out = Map::new();
    out.insert("action".into(), Value::String("pin".to_owned()));
    out.insert("workflow".into(), workflow_wire);
    out.insert("stepId".into(), Value::String(step_id.to_owned()));
    refresh_after_mutation(profile, raw, &mut out);
    Ok(Value::Object(out))
}
