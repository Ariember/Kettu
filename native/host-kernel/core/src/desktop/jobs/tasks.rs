//! Local pure-Rust desktop `"tasks"` service backed by `<profile>/state/threads.db`
//! (`workflow_tasks` and `entries` tables), matching `native/desktop/preview/live-tasks.ts`
//! and `src/agent-host/workflow/engine.ts`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::desktop::entries::read_column;

use super::inbox::{
    ensure_inbox_writable_for_task, remove_for_deleted_task, resolve_open_for_archived_task,
};
use super::storage::{
    MAX_SMALL_JSON_BYTES, NEEDS_HOST, SessionsSnapshot, can_run_workflow_steps,
    canonical_profile_key, check_allowed_keys, check_profile_ready, cut_text_utf16,
    has_control_chars, has_forbidden_multiline_chars, is_fake_agent, is_workflow_permission_mode,
    json_safe_non_neg_i64, json_safe_pos_i64, load_authorized_projects, open_threads_readonly,
    open_threads_readwrite, read_safe_json, sqlite_column_exists, sqlite_table_exists, utf16_len,
};
use super::tasks_project::{
    AUTO_MODEL_ID_CHARS, MAX_AUTO_MODEL_POOL, MAX_EFFORT_CHARS, MAX_ID_CHARS, MAX_OUTCOME_CHARS,
    MAX_STEP_INPUT_ATTACHMENTS, MAX_WORKFLOW_DURATION_MINUTES, MAX_WORKFLOW_ROUNDS,
    MAX_WORKFLOW_STEPS, STEP_HOST_CHARS, STEP_INPUT_CHOICE_CHARS, TASK_NOTE_CHARS, TASK_TEXT_CHARS,
    TASK_TITLE_CHARS, WORKFLOW_FILE_BYTES, WORKFLOW_ID_CHARS, find_saved_workflow_by_hash,
    has_pending_remote_stops, has_unremoved_branch_worktree, is_live_round_state,
    is_valid_tool_name, is_valid_workflow_hash, is_valid_workflow_id, local_step_session_ids,
    project_step_session_snapshot, project_task_session, project_task_summary, project_task_view,
    validate_task_record,
};

const LIST_KEYS: &[&str] = &["action"];
const GET_KEYS: &[&str] = &["action", "taskId"];
const OVERVIEW_STEP_KEYS: &[&str] = &["action", "taskId", "stepId", "mode", "roundId", "text"];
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
const RETRY_KEYS: &[&str] = &["action", "taskId", "stepId", "roundId", "note"];
const CANCEL_KEYS: &[&str] = &["action", "taskId", "confirmed"];
const DELETE_KEYS: &[&str] = &["action", "taskId", "confirmed"];
const PIN_KEYS: &[&str] = &["action", "taskId", "stepId", "pick"];
const PIN_PICK_KEYS: &[&str] = &[
    "agentId",
    "model",
    "effort",
    "fast",
    "host",
    "project",
    "permissionMode",
];
const NOTE_KEYS: &[&str] = &["action", "taskId", "text"];
const UPDATE_KEYS: &[&str] = &[
    "action",
    "taskId",
    "title",
    "pinned",
    "archived",
    "unread",
    "permissionMode",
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
const CLEAR_ASKING_KEYS: &[&str] = &["action", "taskId", "stepId", "roundId", "confirmed"];
const REOPEN_ROUND_KEYS: &[&str] = &["action", "taskId", "stepId", "roundId", "note", "confirmed"];
const RUN_LOCAL_KEYS: &[&str] = &["action", "taskId", "stepId"];
const EXTEND_SEND_BACK_KEYS: &[&str] = &["action", "taskId", "stepId"];
const EXTEND_CIRCUIT_BREAKER_KEYS: &[&str] = &[
    "action",
    "taskId",
    "addRounds",
    "addDurationMinutes",
    "unlimited",
    "note",
];
const IGNORE_PLAN_LIMITS_KEYS: &[&str] = &["action", "taskId", "stepId", "note"];
const SET_AUTO_POOL_KEYS: &[&str] = &["action", "taskId", "pool"];
const ALLOW_SHARED_REVIEW_KEYS: &[&str] = &["action", "taskId", "stepId"];
const SESSIONS_KEYS: &[&str] = &["action", "taskId"];
const READ_STEP_SESSION_KEYS: &[&str] = &["action", "taskId", "sessionId"];
const PROMPT_STEP_SESSION_KEYS: &[&str] = &["action", "taskId", "sessionId", "text"];
const CANCEL_STEP_SESSION_KEYS: &[&str] = &["action", "taskId", "sessionId"];
const SAVE_WORKFLOW_KEYS: &[&str] = &["action", "taskId", "expectedWorkflowHash", "confirmed"];
const PUBLISH_WORKFLOW_KEYS: &[&str] = &["action", "taskId"];
const CHECK_ROLES_KEYS: &[&str] = &[
    "action",
    "workflowId",
    "text",
    "pins",
    "stepOverrides",
    "stepRoles",
];

const STEP_INPUT_ATTACHMENT_NAME_CHARS: usize = 255;
const STEP_INPUT_ATTACHMENT_PATH_CHARS: usize = 1_024;
const STEP_INPUT_ATTACHMENT_DATA_CHARS: usize = 512 * 1024;

#[derive(Clone, Debug)]
struct ParsedPinPick {
    agent_id: String,
    model: Option<String>,
    effort: Option<String>,
    fast: Option<bool>,
    host: Option<Option<String>>,
    project: Option<Option<String>>,
    permission_mode: Option<Option<String>>,
}

impl ParsedPinPick {
    fn to_stored_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("agentId".into(), json!(self.agent_id));
        obj.insert(
            "model".into(),
            self.model.as_ref().map(|m| json!(m)).unwrap_or(Value::Null),
        );
        obj.insert(
            "effort".into(),
            self.effort
                .as_ref()
                .map(|e| json!(e))
                .unwrap_or(Value::Null),
        );
        if let Some(f) = self.fast {
            obj.insert("fast".into(), json!(f));
        }
        if let Some(ref h) = self.host {
            obj.insert(
                "host".into(),
                h.as_ref().map(|s| json!(s)).unwrap_or(Value::Null),
            );
        }
        if let Some(ref p) = self.project {
            obj.insert(
                "project".into(),
                p.as_ref().map(|s| json!(s)).unwrap_or(Value::Null),
            );
        }
        if let Some(ref pm) = self.permission_mode {
            obj.insert(
                "permissionMode".into(),
                pm.as_ref().map(|s| json!(s)).unwrap_or(Value::Null),
            );
        }
        Value::Object(obj)
    }
}

enum ParsedRequest {
    List,
    Get {
        task_id: String,
    },
    OverviewDetail {
        task_id: String,
    },
    Sessions {
        task_id: String,
    },
    ReadStepSession {
        task_id: String,
        session_id: String,
    },
    Update {
        task_id: String,
        title: Option<String>,
        pinned: Option<bool>,
        archived: Option<bool>,
        unread: Option<bool>,
        permission_mode: Option<String>,
    },
    Delete {
        task_id: String,
    },
    Pin {
        task_id: String,
        step_id: String,
        pick: Option<ParsedPinPick>,
    },
    /// Validated action that requires live host execution, remote orchestration,
    /// or workflow-library mutations.
    DelegateToHost,
}

#[derive(Default)]
struct TasksProfileState {
    revision: u64,
    known_summaries: HashMap<String, Value>,
}

impl TasksProfileState {
    fn next_revision(&mut self) -> u64 {
        self.revision = self.revision.saturating_add(1);
        self.revision
    }
}

static TASKS_MEMORY: OnceLock<Mutex<HashMap<PathBuf, TasksProfileState>>> = OnceLock::new();

fn memory() -> &'static Mutex<HashMap<PathBuf, TasksProfileState>> {
    TASKS_MEMORY.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn clear_profile_memory(profile: &Path) {
    let key = canonical_profile_key(profile);
    let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
    guard.remove(&key);
    guard.remove(profile);
}

// ---------------------------------------------------------------------------
// Strict request parsing (matching live-tasks.ts::parseRequest)
// ---------------------------------------------------------------------------

fn parse_required_id(value: Option<&Value>, max_len: usize) -> Result<String, &'static str> {
    let raw = value.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > max_len || has_control_chars(trimmed) {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn parse_optional_id(
    value: Option<&Value>,
    max_len: usize,
) -> Result<Option<String>, &'static str> {
    match value {
        None => Ok(None),
        Some(v) => Ok(Some(parse_required_id(Some(v), max_len)?)),
    }
}

fn parse_optional_multiline(
    value: Option<&Value>,
    max_len: usize,
) -> Result<Option<String>, &'static str> {
    let Some(v) = value else {
        return Ok(None);
    };
    let raw = v.as_str().ok_or("invalid_request")?;
    if has_forbidden_multiline_chars(raw) {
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
    value: Option<&Value>,
    max_len: usize,
) -> Result<Option<String>, &'static str> {
    let Some(v) = value else {
        return Ok(None);
    };
    let raw = v.as_str().ok_or("invalid_request")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if has_control_chars(trimmed) {
        return Err("invalid_request");
    }
    if utf16_len(trimmed) > max_len {
        return Err("text_too_long");
    }
    Ok(Some(trimmed.to_owned()))
}

fn parse_optional_positive_int(
    value: Option<&Value>,
    max: i64,
) -> Result<Option<i64>, &'static str> {
    let Some(v) = value else {
        return Ok(None);
    };
    let n = json_safe_pos_i64(v).ok_or("invalid_request")?;
    if n > max {
        return Err("invalid_request");
    }
    Ok(Some(n))
}

fn validate_optional_attachments(value: Option<&Value>) -> Result<(), &'static str> {
    let Some(v) = value else {
        return Ok(());
    };
    let arr = v.as_array().ok_or("invalid_request")?;
    if arr.len() > MAX_STEP_INPUT_ATTACHMENTS {
        return Err("invalid_request");
    }
    for item in arr {
        let obj = item.as_object().ok_or("invalid_request")?;
        if !matches!(
            obj.get("kind").and_then(Value::as_str),
            Some("image" | "file")
        ) {
            return Err("invalid_request");
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .ok_or("invalid_request")?;
        if name.is_empty() || utf16_len(name) > STEP_INPUT_ATTACHMENT_NAME_CHARS {
            return Err("invalid_request");
        }
        if let Some(p) = obj.get("path") {
            let s = p.as_str().ok_or("invalid_request")?;
            if s.is_empty() || utf16_len(s) > STEP_INPUT_ATTACHMENT_PATH_CHARS {
                return Err("invalid_request");
            }
        }
        if let Some(m) = obj.get("mimeType") {
            let s = m.as_str().ok_or("invalid_request")?;
            if s.is_empty() || utf16_len(s) > 128 {
                return Err("invalid_request");
            }
        }
        if let Some(d) = obj.get("dataUrl") {
            let s = d.as_str().ok_or("invalid_request")?;
            if !s.starts_with("data:image/") || utf16_len(s) > STEP_INPUT_ATTACHMENT_DATA_CHARS {
                return Err("invalid_request");
            }
        }
        if let Some(aid) = obj.get("attachmentId") {
            let s = aid.as_str().ok_or("invalid_request")?;
            if s.is_empty() || utf16_len(s) > 128 {
                return Err("invalid_request");
            }
        }
    }
    Ok(())
}

fn parse_pin_pick(value: Option<&Value>) -> Result<Option<ParsedPinPick>, &'static str> {
    let v = value.ok_or("invalid_request")?;
    if v.is_null() {
        return Ok(None);
    }
    let obj = v.as_object().ok_or("invalid_request")?;
    check_allowed_keys(obj, PIN_PICK_KEYS)?;
    let agent_id = parse_required_id(obj.get("agentId"), MAX_ID_CHARS)?;
    if is_fake_agent(Some(&agent_id), None) || !can_run_workflow_steps(&agent_id) {
        return Err("invalid_request");
    }
    let model = match obj.get("model") {
        None | Some(Value::Null) => None,
        Some(mv) => {
            let s = mv.as_str().ok_or("invalid_request")?.trim();
            if utf16_len(s) > AUTO_MODEL_ID_CHARS || has_control_chars(s) {
                return Err("invalid_request");
            }
            (!s.is_empty()).then(|| s.to_owned())
        }
    };
    let effort = match obj.get("effort") {
        None | Some(Value::Null) => None,
        Some(ev) => {
            let s = ev.as_str().ok_or("invalid_request")?.trim();
            if utf16_len(s) > MAX_EFFORT_CHARS || has_control_chars(s) {
                return Err("invalid_request");
            }
            (!s.is_empty()).then(|| s.to_owned())
        }
    };
    let fast = match obj.get("fast") {
        None => None,
        Some(fv) => Some(fv.as_bool().ok_or("invalid_request")?),
    };
    let host = match obj.get("host") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(hv) => {
            let s = hv.as_str().ok_or("invalid_request")?.trim();
            if utf16_len(s) > STEP_HOST_CHARS || has_control_chars(s) {
                return Err("invalid_request");
            }
            Some((!s.is_empty()).then(|| s.to_owned()))
        }
    };
    let project = match obj.get("project") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(pv) => {
            let s = pv.as_str().ok_or("invalid_request")?.trim();
            if utf16_len(s) > 240 || has_control_chars(s) {
                return Err("invalid_request");
            }
            Some((!s.is_empty()).then(|| s.to_owned()))
        }
    };
    let permission_mode = match obj.get("permissionMode") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(pmv) => {
            let s = pmv.as_str().ok_or("invalid_request")?;
            if !is_workflow_permission_mode(s) {
                return Err("invalid_request");
            }
            Some(Some(s.to_owned()))
        }
    };
    Ok(Some(ParsedPinPick {
        agent_id,
        model,
        effort,
        fast,
        host,
        project,
        permission_mode,
    }))
}

fn validate_auto_pool(value: Option<&Value>) -> Result<(), &'static str> {
    let v = value.ok_or("invalid_request")?;
    if v.is_null() {
        return Ok(());
    }
    let arr = v.as_array().ok_or("invalid_request")?;
    if arr.len() > MAX_AUTO_MODEL_POOL {
        return Err("invalid_request");
    }
    for item in arr {
        let obj = item.as_object().ok_or("invalid_request")?;
        check_allowed_keys(obj, &["agentId", "model"])?;
        let agent_id = parse_required_id(obj.get("agentId"), MAX_ID_CHARS)?;
        if is_fake_agent(Some(&agent_id), None) || !can_run_workflow_steps(&agent_id) {
            return Err("invalid_request");
        }
        let _ = parse_required_id(obj.get("model"), AUTO_MODEL_ID_CHARS)?;
    }
    Ok(())
}

fn validate_step_picks_map(value: Option<&Value>) -> Result<(), &'static str> {
    let Some(v) = value else {
        return Ok(());
    };
    let obj = v.as_object().ok_or("invalid_request")?;
    if obj.len() > MAX_WORKFLOW_STEPS {
        return Err("invalid_request");
    }
    for (k, raw_pick) in obj {
        let _ = parse_required_id(Some(&Value::String(k.clone())), MAX_ID_CHARS)?;
        let _ = parse_pin_pick(Some(raw_pick))?;
    }
    Ok(())
}

fn validate_step_roles_map(value: Option<&Value>) -> Result<(), &'static str> {
    let Some(v) = value else {
        return Ok(());
    };
    let obj = v.as_object().ok_or("invalid_request")?;
    if obj.len() > MAX_WORKFLOW_STEPS {
        return Err("invalid_request");
    }
    for (k, role) in obj {
        let _ = parse_required_id(Some(&Value::String(k.clone())), MAX_ID_CHARS)?;
        if role.is_null() {
            continue;
        }
        let s = role.as_str().ok_or("invalid_request")?;
        if !is_valid_tool_name(s) {
            return Err("invalid_request");
        }
    }
    Ok(())
}

fn parse_request(data: &Value) -> Result<ParsedRequest, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "list" => {
            check_allowed_keys(obj, LIST_KEYS)?;
            Ok(ParsedRequest::List)
        }
        "get" => {
            check_allowed_keys(obj, GET_KEYS)?;
            Ok(ParsedRequest::Get {
                task_id: parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?,
            })
        }
        "overviewDetail" => {
            check_allowed_keys(obj, GET_KEYS)?;
            Ok(ParsedRequest::OverviewDetail {
                task_id: parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?,
            })
        }
        "sessions" => {
            check_allowed_keys(obj, SESSIONS_KEYS)?;
            Ok(ParsedRequest::Sessions {
                task_id: parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?,
            })
        }
        "readStepSession" => {
            check_allowed_keys(obj, READ_STEP_SESSION_KEYS)?;
            Ok(ParsedRequest::ReadStepSession {
                task_id: parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?,
                session_id: parse_required_id(obj.get("sessionId"), MAX_ID_CHARS)?,
            })
        }
        "update" => {
            check_allowed_keys(obj, UPDATE_KEYS)?;
            let task_id = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let title = parse_optional_single_line(obj.get("title"), TASK_TITLE_CHARS)?;
            if obj.contains_key("title") && title.is_none() {
                return Err("empty_text");
            }
            let pinned = match obj.get("pinned") {
                None => None,
                Some(v) => Some(v.as_bool().ok_or("invalid_request")?),
            };
            let archived = match obj.get("archived") {
                None => None,
                Some(v) => Some(v.as_bool().ok_or("invalid_request")?),
            };
            let unread = match obj.get("unread") {
                None => None,
                Some(v) => Some(v.as_bool().ok_or("invalid_request")?),
            };
            let permission_mode = match obj.get("permissionMode") {
                None => None,
                Some(v) => {
                    let s = v.as_str().ok_or("invalid_request")?;
                    if !is_workflow_permission_mode(s) {
                        return Err("invalid_request");
                    }
                    Some(s.to_owned())
                }
            };
            if title.is_none()
                && pinned.is_none()
                && archived.is_none()
                && unread.is_none()
                && permission_mode.is_none()
            {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::Update {
                task_id,
                title,
                pinned,
                archived,
                unread,
                permission_mode,
            })
        }
        "delete" => {
            check_allowed_keys(obj, DELETE_KEYS)?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::Delete {
                task_id: parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?,
            })
        }
        "pin" => {
            check_allowed_keys(obj, PIN_KEYS)?;
            Ok(ParsedRequest::Pin {
                task_id: parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?,
                step_id: parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?,
                pick: parse_pin_pick(obj.get("pick"))?,
            })
        }

        // Live-execution, agent-messaging, and workflow-library actions:
        // validate strictly before delegating to Node so malformed envelopes fail fast.
        "overviewStep" => {
            check_allowed_keys(obj, OVERVIEW_STEP_KEYS)?;
            if !matches!(
                obj.get("mode").and_then(Value::as_str),
                Some("queue" | "retrigger")
            ) {
                return Err("invalid_request");
            }
            let text = parse_optional_multiline(obj.get("text"), TASK_TEXT_CHARS)?;
            if text.is_none() {
                return Err("empty_text");
            }
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            if obj.get("roundId") != Some(&Value::Null) {
                let _ = parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?;
            }
            Ok(ParsedRequest::DelegateToHost)
        }
        "review" => {
            check_allowed_keys(obj, REVIEW_KEYS)?;
            let approve = obj
                .get("approve")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            let note = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            if !approve && note.is_none() {
                return Err("empty_text");
            }
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "answer" => {
            check_allowed_keys(obj, ANSWER_KEYS)?;
            let _ = parse_required_id(obj.get("outcome"), MAX_OUTCOME_CHARS)?;
            let _ = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "triggerInput" => {
            check_allowed_keys(obj, TRIGGER_INPUT_KEYS)?;
            let _ = parse_optional_id(obj.get("roundId"), MAX_ID_CHARS)?;
            let _ = parse_optional_multiline(obj.get("text"), TASK_TEXT_CHARS)?;
            let _ = parse_optional_single_line(obj.get("choice"), STEP_INPUT_CHOICE_CHARS)?;
            let _ = parse_optional_id(obj.get("outcome"), MAX_OUTCOME_CHARS)?;
            validate_optional_attachments(obj.get("attachments"))?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "retry" => {
            check_allowed_keys(obj, RETRY_KEYS)?;
            let _ = parse_optional_id(obj.get("roundId"), MAX_ID_CHARS)?;
            let _ = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "cancel" => {
            check_allowed_keys(obj, CANCEL_KEYS)?;
            if obj.get("confirmed").and_then(Value::as_bool) != Some(true) {
                return Err("invalid_request");
            }
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "note" => {
            check_allowed_keys(obj, NOTE_KEYS)?;
            let raw = obj
                .get("text")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            if has_forbidden_multiline_chars(raw) {
                return Err("invalid_request");
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("empty_text");
            }
            if utf16_len(trimmed) > TASK_NOTE_CHARS {
                return Err("text_too_long");
            }
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "completeStep" => {
            check_allowed_keys(obj, COMPLETE_STEP_KEYS)?;
            if obj
                .get("confirmed")
                .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err("invalid_request");
            }
            let _ = parse_optional_id(obj.get("roundId"), MAX_ID_CHARS)?;
            let _ = parse_optional_id(obj.get("outcome"), MAX_OUTCOME_CHARS)?;
            let _ = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "retriggerStep" => {
            check_allowed_keys(obj, RETRIGGER_STEP_KEYS)?;
            if obj
                .get("confirmed")
                .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err("invalid_request");
            }
            if let Some(er) = obj.get("expectedRoundId")
                && !er.is_null()
            {
                let _ = parse_required_id(Some(er), MAX_ID_CHARS)?;
            }
            let _ = parse_optional_multiline(obj.get("text"), TASK_TEXT_CHARS)?;
            let _ = parse_optional_single_line(obj.get("choice"), STEP_INPUT_CHOICE_CHARS)?;
            let _ = parse_optional_id(obj.get("outcome"), MAX_OUTCOME_CHARS)?;
            validate_optional_attachments(obj.get("attachments"))?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "clearAsking" => {
            check_allowed_keys(obj, CLEAR_ASKING_KEYS)?;
            if obj
                .get("confirmed")
                .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err("invalid_request");
            }
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "reopenRound" => {
            check_allowed_keys(obj, REOPEN_ROUND_KEYS)?;
            if obj
                .get("confirmed")
                .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err("invalid_request");
            }
            let _ = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("roundId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "runLocal" => {
            check_allowed_keys(obj, RUN_LOCAL_KEYS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "extendSendBackLimit" => {
            check_allowed_keys(obj, EXTEND_SEND_BACK_KEYS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "extendCircuitBreaker" => {
            check_allowed_keys(obj, EXTEND_CIRCUIT_BREAKER_KEYS)?;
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
            let _ = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            if add_rounds.is_none() && add_duration.is_none() && unlimited != Some(true) {
                return Err("invalid_request");
            }
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "ignorePlanLimits" => {
            check_allowed_keys(obj, IGNORE_PLAN_LIMITS_KEYS)?;
            let _ = parse_optional_id(obj.get("stepId"), MAX_ID_CHARS)?;
            let _ = parse_optional_multiline(obj.get("note"), TASK_NOTE_CHARS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "setAutoPool" => {
            check_allowed_keys(obj, SET_AUTO_POOL_KEYS)?;
            validate_auto_pool(obj.get("pool"))?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "allowSharedReview" => {
            check_allowed_keys(obj, ALLOW_SHARED_REVIEW_KEYS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("stepId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "promptStepSession" => {
            check_allowed_keys(obj, PROMPT_STEP_SESSION_KEYS)?;
            let text = parse_optional_multiline(obj.get("text"), TASK_TEXT_CHARS)?;
            if text.is_none() {
                return Err("invalid_request");
            }
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("sessionId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "cancelStepSession" => {
            check_allowed_keys(obj, CANCEL_STEP_SESSION_KEYS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            let _ = parse_required_id(obj.get("sessionId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "saveWorkflow" => {
            check_allowed_keys(obj, SAVE_WORKFLOW_KEYS)?;
            if obj
                .get("confirmed")
                .is_some_and(|v| v.as_bool() != Some(true))
            {
                return Err("invalid_request");
            }
            if let Some(h) = obj.get("expectedWorkflowHash") {
                let parsed = parse_required_id(Some(h), 64)?;
                if !is_valid_workflow_hash(&parsed) {
                    return Err("invalid_request");
                }
            }
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "publishWorkflow" => {
            check_allowed_keys(obj, PUBLISH_WORKFLOW_KEYS)?;
            let _ = parse_required_id(obj.get("taskId"), MAX_ID_CHARS)?;
            Ok(ParsedRequest::DelegateToHost)
        }
        "checkRoles" => {
            check_allowed_keys(obj, CHECK_ROLES_KEYS)?;
            let has_id = obj.contains_key("workflowId");
            let has_text = obj.contains_key("text");
            if has_id == has_text {
                return Err("invalid_request");
            }
            if has_id {
                let wf_id = obj
                    .get("workflowId")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                if wf_id.len() > WORKFLOW_ID_CHARS || !is_valid_workflow_id(wf_id) {
                    return Err("invalid_request");
                }
            }
            if has_text {
                let text = obj
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or("invalid_request")?;
                if has_forbidden_multiline_chars(text) {
                    return Err("invalid_request");
                }
                if text.trim().is_empty() {
                    return Err("empty_text");
                }
                if text.len() as u64 > WORKFLOW_FILE_BYTES {
                    return Err("text_too_long");
                }
            }
            validate_step_picks_map(obj.get("pins"))?;
            validate_step_picks_map(obj.get("stepOverrides"))?;
            validate_step_roles_map(obj.get("stepRoles"))?;
            Ok(ParsedRequest::DelegateToHost)
        }
        _ => Err("unsupported_op"),
    }
}

// ---------------------------------------------------------------------------
// SQLite workflow_tasks helpers
// ---------------------------------------------------------------------------

fn ensure_no_running_tasks(conn: &Connection) -> Result<(), &'static str> {
    ensure_owned_tasks(conn, &HashSet::new())
}

fn ensure_owned_tasks(conn: &Connection, owned: &HashSet<String>) -> Result<(), &'static str> {
    let mut stmt = conn
        .prepare("SELECT task_id FROM workflow_tasks WHERE status = 'running'")
        .map_err(|_| NEEDS_HOST)?;
    let mut rows = stmt.query([]).map_err(|_| NEEDS_HOST)?;
    while let Some(row) = rows.next().map_err(|_| NEEDS_HOST)? {
        if !owned.contains(&row.get::<_, String>(0).map_err(|_| NEEDS_HOST)?) {
            return Err(NEEDS_HOST);
        }
    }
    let mut stops_stmt = conn
        .prepare(
            "SELECT json FROM workflow_tasks \
             WHERE status != 'running' AND json LIKE '%pendingRemoteStops%'",
        )
        .map_err(|_| NEEDS_HOST)?;
    let mut rows = stops_stmt.query([]).map_err(|_| NEEDS_HOST)?;
    while let Some(row) = rows.next().map_err(|_| NEEDS_HOST)? {
        let raw_json: String = row.get(0).map_err(|_| NEEDS_HOST)?;
        let parsed: Value = serde_json::from_str(&raw_json).map_err(|_| NEEDS_HOST)?;
        if parsed.as_object().is_some_and(has_pending_remote_stops) {
            return Err(NEEDS_HOST);
        }
    }
    Ok(())
}

fn load_all_tasks(
    conn: &Connection,
    owned: &HashSet<String>,
) -> Result<Vec<Map<String, Value>>, &'static str> {
    ensure_owned_tasks(conn, owned)?;
    let mut stmt = conn
        .prepare("SELECT task_id, json FROM workflow_tasks ORDER BY updated_at")
        .map_err(|_| NEEDS_HOST)?;
    let mut rows = stmt.query([]).map_err(|_| NEEDS_HOST)?;
    let mut tasks = Vec::new();
    while let Some(row) = rows.next().map_err(|_| NEEDS_HOST)? {
        let task_id: String = row.get(0).map_err(|_| NEEDS_HOST)?;
        let raw_json: String = row.get(1).map_err(|_| NEEDS_HOST)?;
        let Ok(parsed) = serde_json::from_str::<Value>(&raw_json) else {
            continue;
        };
        if !validate_task_record(&parsed) {
            continue;
        }
        let Value::Object(mut obj) = parsed else {
            continue;
        };
        if obj.get("id").and_then(Value::as_str) != Some(&task_id)
            || (obj.get("status").and_then(Value::as_str) == Some("running")
                && !owned.contains(&task_id))
            || has_pending_remote_stops(&obj)
        {
            return Err(NEEDS_HOST);
        }
        // Normalize pinScope matching taskRecordOf in workflow/model.ts.
        let keep_scope = obj.get("pinnedAt").is_some_and(|v| !v.is_null())
            && matches!(
                obj.get("pinScope").and_then(Value::as_str),
                Some("project" | "sidebar")
            );
        if !keep_scope {
            obj.remove("pinScope");
        }
        tasks.push(obj);
    }
    Ok(tasks)
}

fn load_task_by_id(
    conn: &Connection,
    task_id: &str,
) -> Result<Option<Map<String, Value>>, &'static str> {
    let raw_json: Option<String> = conn
        .query_row(
            "SELECT json FROM workflow_tasks WHERE task_id = ?1",
            params![task_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| NEEDS_HOST)?;
    let Some(json_str) = raw_json else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&json_str).map_err(|_| NEEDS_HOST)?;
    if !validate_task_record(&parsed) {
        return Err(NEEDS_HOST);
    }
    let Value::Object(mut obj) = parsed else {
        return Err(NEEDS_HOST);
    };
    let keep_scope = obj.get("pinnedAt").is_some_and(|v| !v.is_null())
        && matches!(
            obj.get("pinScope").and_then(Value::as_str),
            Some("project" | "sidebar")
        );
    if !keep_scope {
        obj.remove("pinScope");
    }
    Ok(Some(obj))
}

fn read_task(
    conn: &Connection,
    task_id: &str,
    owned: &HashSet<String>,
) -> Result<Map<String, Value>, &'static str> {
    ensure_owned_tasks(conn, owned)?;
    let task = load_task_by_id(conn, task_id)?.ok_or("not_found")?;
    if task.get("id").and_then(Value::as_str) != Some(task_id)
        || (task.get("status").and_then(Value::as_str) == Some("running")
            && !owned.contains(task_id))
        || has_pending_remote_stops(&task)
    {
        return Err(NEEDS_HOST);
    }
    Ok(task)
}

fn write_task_record(conn: &mut Connection, task: &Map<String, Value>) -> Result<(), &'static str> {
    let task_id = task
        .get("id")
        .and_then(Value::as_str)
        .ok_or("request_failed")?;
    let project_path = task
        .get("projectPath")
        .and_then(Value::as_str)
        .ok_or("request_failed")?;
    let status = task
        .get("status")
        .and_then(Value::as_str)
        .ok_or("request_failed")?;
    let updated_at = task
        .get("updatedAt")
        .and_then(json_safe_non_neg_i64)
        .ok_or("request_failed")?;
    let serialized = serde_json::to_string(task).map_err(|_| "request_failed")?;
    let tx = conn.transaction().map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO workflow_tasks (task_id, project_path, status, updated_at, json) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (task_id) DO UPDATE SET \
           project_path = excluded.project_path, \
           status = excluded.status, \
           updated_at = excluded.updated_at, \
           json = excluded.json",
        params![task_id, project_path, status, updated_at, serialized],
    )
    .map_err(|_| "request_failed")?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(())
}

fn delete_task_row(conn: &mut Connection, task_id: &str) -> Result<(), &'static str> {
    let tx = conn.transaction().map_err(|_| "request_failed")?;
    tx.execute(
        "DELETE FROM workflow_tasks WHERE task_id = ?1",
        params![task_id],
    )
    .map_err(|_| "request_failed")?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(())
}

fn collect_pull_requests_for_task(
    task: &Map<String, Value>,
    sessions: &SessionsSnapshot,
) -> Vec<String> {
    let mut urls = Vec::new();
    for sid in local_step_session_ids(task) {
        if let Some(sess) = sessions.by_id.get(&sid) {
            for pr in &sess.pull_requests {
                urls.push(pr.clone());
            }
        }
    }
    urls
}

fn build_projected_task_view(
    profile: &Path,
    task: &Map<String, Value>,
    authorized_projects: &[String],
    sessions: &SessionsSnapshot,
    locale: &str,
) -> Result<Value, &'static str> {
    let prs = collect_pull_requests_for_task(task, sessions);
    let saved = task
        .get("workflowHash")
        .and_then(Value::as_str)
        .filter(|_| {
            task.get("status").and_then(Value::as_str) == Some("done")
                && task
                    .get("workflowId")
                    .and_then(Value::as_str)
                    .is_some_and(super::tasks_project::is_draft_workflow_id)
        })
        .and_then(|hash| find_saved_workflow_by_hash(profile, hash));
    project_task_view(task, authorized_projects, &prs, locale, saved).ok_or("request_failed")
}

fn read_thread_entries(conn: &Connection, session_id: &str) -> Result<Vec<Value>, &'static str> {
    if !sqlite_table_exists(conn, "entries")? {
        return Ok(Vec::new());
    }
    let has_zstd = sqlite_column_exists(conn, "entries", "json_zstd")?;
    let sql = if has_zstd {
        "SELECT json, json_zstd FROM entries WHERE session_id = ?1 ORDER BY pos ASC"
    } else {
        "SELECT json FROM entries WHERE session_id = ?1 ORDER BY pos ASC"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| NEEDS_HOST)?;
    let mut rows = stmt.query(params![session_id]).map_err(|_| NEEDS_HOST)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|_| NEEDS_HOST)? {
        let decoded = read_column(row, 0, has_zstd)?;
        let parsed: Value = serde_json::from_str(&decoded).map_err(|_| NEEDS_HOST)?;
        out.push(parsed);
    }
    Ok(out)
}

fn workflow_has_step_pin(
    profile: &Path,
    workflow_id: &str,
    step_id: &str,
) -> Result<bool, &'static str> {
    let Some(raw) = read_safe_json(profile, &["state", "workflows.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(false);
    };
    let obj = raw.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(2) {
        return Err(NEEDS_HOST);
    }
    let has_pin = obj
        .get("pins")
        .and_then(Value::as_object)
        .and_then(|pins| pins.get(workflow_id))
        .and_then(Value::as_object)
        .is_some_and(|wf_pins| wf_pins.get(step_id).is_some_and(|v| !v.is_null()));
    Ok(has_pin)
}

// ---------------------------------------------------------------------------
// Main service handler
// ---------------------------------------------------------------------------

pub(crate) fn handle(
    profile: &Path,
    data: &Value,
    projects: Option<&[(String, String)]>,
    locale: &str,
    now_ms: i64,
    owned: &HashSet<String>,
) -> Result<(Value, Vec<(&'static str, Value)>), &'static str> {
    let req = parse_request(data)?;
    if matches!(req, ParsedRequest::DelegateToHost) {
        return Err(NEEDS_HOST);
    }
    let profile_exists = check_profile_ready(profile)?;
    let profile_key = canonical_profile_key(profile);

    match req {
        ParsedRequest::DelegateToHost => Err(NEEDS_HOST),

        ParsedRequest::List => {
            if !profile_exists {
                let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
                let state = guard.entry(profile_key).or_default();
                state.known_summaries.clear();
                let rev = state.next_revision();
                return Ok((
                    json!({ "action": "list", "revision": rev, "tasks": [] }),
                    Vec::new(),
                ));
            }
            let authorized = load_authorized_projects(profile, projects)?;
            let Some(conn) = open_threads_readonly(profile)? else {
                let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
                let state = guard.entry(profile_key).or_default();
                state.known_summaries.clear();
                let rev = state.next_revision();
                return Ok((
                    json!({ "action": "list", "revision": rev, "tasks": [] }),
                    Vec::new(),
                ));
            };
            if !sqlite_table_exists(&conn, "workflow_tasks")? {
                let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
                let state = guard.entry(profile_key).or_default();
                state.known_summaries.clear();
                let rev = state.next_revision();
                return Ok((
                    json!({ "action": "list", "revision": rev, "tasks": [] }),
                    Vec::new(),
                ));
            }

            let raw_tasks = load_all_tasks(&conn, owned)?;
            let mut projected: Vec<Value> = raw_tasks
                .iter()
                .filter_map(|t| project_task_summary(t, &authorized, locale))
                .collect();
            // Sort newest-updated first, matching TaskEngine::list().
            projected.sort_by(|a, b| {
                let ua = a
                    .get("updatedAt")
                    .and_then(json_safe_non_neg_i64)
                    .unwrap_or(0);
                let ub = b
                    .get("updatedAt")
                    .and_then(json_safe_non_neg_i64)
                    .unwrap_or(0);
                ub.cmp(&ua)
            });

            let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
            let state = guard.entry(profile_key).or_default();
            let mut next_ids = HashSet::new();
            for task in &projected {
                if let Some(id) = task.get("id").and_then(Value::as_str) {
                    next_ids.insert(id.to_owned());
                    state.known_summaries.insert(id.to_owned(), task.clone());
                }
            }
            state.known_summaries.retain(|id, _| next_ids.contains(id));
            let rev = state.next_revision();
            Ok((
                json!({ "action": "list", "revision": rev, "tasks": projected }),
                Vec::new(),
            ))
        }

        ParsedRequest::Get { task_id } => {
            if !profile_exists {
                return Err("not_found");
            }
            let authorized = load_authorized_projects(profile, projects)?;
            let sessions = SessionsSnapshot::load(profile)?;
            let Some(conn) = open_threads_readonly(profile)? else {
                return Err("not_found");
            };
            if !sqlite_table_exists(&conn, "workflow_tasks")? {
                return Err("not_found");
            }
            let task = read_task(&conn, &task_id, owned)?;
            let view = build_projected_task_view(profile, &task, &authorized, &sessions, locale)?;

            let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
            let state = guard.entry(profile_key).or_default();
            state.known_summaries.insert(task_id, view.clone());
            let rev = state.next_revision();
            Ok((
                json!({ "action": "get", "revision": rev, "task": view }),
                Vec::new(),
            ))
        }

        ParsedRequest::OverviewDetail { task_id } => {
            if !profile_exists {
                return Err("not_found");
            }
            {
                let guard = memory().lock().unwrap_or_else(|e| e.into_inner());
                if let Some(state) = guard.get(&profile_key)
                    && let Some(known) = state.known_summaries.get(&task_id)
                    && known.get("archived").and_then(Value::as_bool) == Some(true)
                {
                    return Err("not_found");
                }
            }

            let authorized = load_authorized_projects(profile, projects)?;
            let sessions = SessionsSnapshot::load(profile)?;
            let Some(conn) = open_threads_readonly(profile)? else {
                return Err("not_found");
            };
            if !sqlite_table_exists(&conn, "workflow_tasks")? {
                return Err("not_found");
            }
            let task_rec = read_task(&conn, &task_id, owned)?;
            let view =
                build_projected_task_view(profile, &task_rec, &authorized, &sessions, locale)?;
            if view.get("archived").and_then(Value::as_bool) == Some(true) {
                return Err("not_found");
            }
            let summary =
                project_task_summary(&task_rec, &authorized, locale).ok_or("request_failed")?;
            let view_obj = view.as_object().ok_or("request_failed")?;
            let status = view_obj.get("status").and_then(Value::as_str).unwrap_or("");
            let breaker_tripped = view_obj
                .get("circuitBreakerTripped")
                .and_then(Value::as_bool)
                == Some(true);
            let rounds = view_obj.get("rounds").and_then(Value::as_array);
            let raw_rounds = task_rec.get("rounds").and_then(Value::as_array);
            let wf_steps = view_obj.get("workflowSteps").and_then(Value::as_array);

            let mut steps_detail = Vec::new();
            if let Some(wf_arr) = wf_steps {
                for step in wf_arr {
                    let Some(sid) = step.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let round = rounds.and_then(|arr| {
                        arr.iter()
                            .rev()
                            .find(|r| r.get("stepId").and_then(Value::as_str) == Some(sid))
                    });
                    let source = raw_rounds.and_then(|arr| {
                        arr.iter()
                            .rev()
                            .find(|r| r.get("stepId").and_then(Value::as_str) == Some(sid))
                    });
                    let round_id = round.and_then(|r| r.get("id").and_then(Value::as_str));
                    let source_id = source.and_then(|r| r.get("id").and_then(Value::as_str));
                    let mode = if status == "running"
                        && source.is_some_and(|r| {
                            r["hostId"].as_str().is_none_or(str::is_empty)
                                && r["sessionId"]
                                    .as_str()
                                    .is_some_and(|id| !id.trim().is_empty())
                                && matches!(
                                    r["state"].as_str(),
                                    Some("starting" | "working" | "picking")
                                )
                        }) {
                        "queue"
                    } else {
                        "retrigger"
                    };
                    let blocked = status == "cancelled" || breaker_tripped || source_id != round_id;

                    let mut entry = Map::new();
                    entry.insert("id".into(), json!(sid));
                    entry.insert(
                        "roundId".into(),
                        round_id.map(|s| json!(s)).unwrap_or(Value::Null),
                    );
                    if !blocked {
                        entry.insert("mode".into(), json!(mode));
                    }
                    if let Some(note) = round.and_then(|r| r.get("note")).filter(|v| !v.is_null()) {
                        entry.insert("note".into(), note.clone());
                    }
                    if let Some(doc) = round
                        .and_then(|r| r.get("document"))
                        .filter(|v| !v.is_null())
                    {
                        entry.insert("document".into(), doc.clone());
                    }
                    if let Some(oc) = round
                        .and_then(|r| r.get("outcome"))
                        .filter(|v| !v.is_null())
                    {
                        entry.insert("outcome".into(), oc.clone());
                    }
                    if let Some(problem) = round
                        .and_then(|r| r.get("stuck"))
                        .and_then(|st| st.get("detail"))
                        .filter(|v| !v.is_null())
                    {
                        entry.insert("problem".into(), problem.clone());
                    }
                    steps_detail.push(Value::Object(entry));
                }
            }

            let mut task_summary = match summary {
                Value::Object(m) => m,
                _ => return Err("request_failed"),
            };
            if let Some(steps_val) = view_obj.get("steps") {
                task_summary.insert("steps".into(), steps_val.clone());
            }
            if let Some(wf_name) = view_obj.get("workflowName") {
                task_summary.insert("workflowName".into(), wf_name.clone());
            }
            if let Some(edges) = view_obj.get("edges") {
                task_summary.insert("edges".into(), edges.clone());
            }

            Ok((
                json!({
                    "action": "overviewDetail",
                    "task": Value::Object(task_summary),
                    "text": view_obj.get("text").cloned().unwrap_or_else(|| json!("")),
                    "outputs": view_obj.get("deliverables").cloned().unwrap_or_else(|| json!([])),
                    "steps": steps_detail,
                }),
                Vec::new(),
            ))
        }

        ParsedRequest::Sessions { task_id } => {
            if !profile_exists {
                return Err("not_found");
            }
            let sessions = SessionsSnapshot::load(profile)?;
            if !sessions.running_ids.is_empty() && !owned.contains(&task_id) {
                return Err(NEEDS_HOST);
            }
            let Some(conn) = open_threads_readonly(profile)? else {
                return Err("not_found");
            };
            if !sqlite_table_exists(&conn, "workflow_tasks")? {
                return Err("not_found");
            }
            let task = read_task(&conn, &task_id, owned)?;
            let mut step_by_session: HashMap<String, (String, String)> = HashMap::new();
            if let Some(rounds) = task.get("rounds").and_then(Value::as_array) {
                for r in rounds {
                    if r.get("hostId")
                        .and_then(Value::as_str)
                        .is_some_and(|h| !h.is_empty())
                    {
                        continue;
                    }
                    if let (Some(sid), Some(step_id), Some(round_id)) = (
                        r.get("sessionId").and_then(Value::as_str),
                        r.get("stepId").and_then(Value::as_str),
                        r.get("id").and_then(Value::as_str),
                    ) {
                        step_by_session
                            .insert(sid.to_owned(), (step_id.to_owned(), round_id.to_owned()));
                    }
                }
            }

            let mut wire_sessions = Vec::new();
            for sid in local_step_session_ids(&task) {
                if let Some(sess) = sessions.by_id.get(&sid) {
                    let fallback = step_by_session
                        .get(&sid)
                        .map(|(s, r)| (s.as_str(), r.as_str()));
                    if let Some(projected) = project_task_session(sess, fallback) {
                        wire_sessions.push(projected);
                    }
                }
            }

            let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
            let state = guard.entry(profile_key).or_default();
            let rev = state.next_revision();
            Ok((
                json!({
                    "action": "sessions",
                    "revision": rev,
                    "taskId": task_id,
                    "sessions": wire_sessions,
                }),
                Vec::new(),
            ))
        }

        ParsedRequest::ReadStepSession {
            task_id,
            session_id,
        } => {
            if !profile_exists {
                return Err("not_found");
            }
            let sessions = SessionsSnapshot::load(profile)?;
            if sessions.running_ids.contains(&session_id) && !owned.contains(&task_id) {
                return Err(NEEDS_HOST);
            }
            let Some(conn) = open_threads_readonly(profile)? else {
                return Err("not_found");
            };
            if !sqlite_table_exists(&conn, "workflow_tasks")? {
                return Err("not_found");
            }
            let task = read_task(&conn, &task_id, owned)?;
            // Enforce step-session ownership: sessionId must belong to a local round of task_id.
            let owns_session = local_step_session_ids(&task)
                .iter()
                .any(|sid| sid == &session_id);
            if !owns_session {
                return Err("not_found");
            }
            let session = sessions.by_id.get(&session_id).ok_or("not_found")?;
            let entries = read_thread_entries(&conn, &session_id)?;

            let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
            let state = guard.entry(profile_key).or_default();
            let rev = state.next_revision();
            let projected =
                project_step_session_snapshot(rev, &task_id, &session_id, session, &entries);
            Ok((projected, Vec::new()))
        }

        ParsedRequest::Update {
            task_id,
            title,
            pinned,
            archived,
            unread,
            permission_mode,
        } => {
            if !profile_exists {
                return Err("not_found");
            }
            let authorized = load_authorized_projects(profile, projects)?;
            let sessions = SessionsSnapshot::load(profile)?;
            let Some(mut conn) = open_threads_readwrite(profile)? else {
                return Err("not_found");
            };
            if !sqlite_table_exists(&conn, "workflow_tasks")? {
                return Err("not_found");
            }
            ensure_no_running_tasks(&conn)?;
            let mut task = load_task_by_id(&conn, &task_id)?.ok_or("not_found")?;
            if task.get("status").and_then(Value::as_str) == Some("running")
                || has_pending_remote_stops(&task)
            {
                return Err(NEEDS_HOST);
            }

            let local_sessions = local_step_session_ids(&task);
            // Renaming a task propagates `taskTitle` to local step sessions in SessionManager.
            // Delegate before mutating if any local step session exists in sessions.json.
            if title.is_some()
                && local_sessions
                    .iter()
                    .any(|sid| sessions.by_id.contains_key(sid))
            {
                return Err(NEEDS_HOST);
            }
            // Validate agent-inbox.json before committing SQLite write if archiving.
            if archived == Some(true) {
                ensure_inbox_writable_for_task(profile)?;
            }

            // Apply mutations matching TaskEngine::update() + applyTaskPinAndArchive().
            if let Some(ref new_title) = title {
                task.insert("title".into(), json!(cut_text_utf16(new_title.trim(), 120)));
                task.insert("titleManuallySet".into(), json!(true));
            }
            if pinned == Some(false) {
                task.insert("pinnedAt".into(), Value::Null);
                task.remove("pinScope");
            } else if pinned == Some(true) {
                let current_scope = if task.get("pinnedAt").is_none_or(Value::is_null) {
                    None
                } else {
                    match task.get("pinScope").and_then(Value::as_str) {
                        Some("project") => Some("project"),
                        Some("sidebar") => Some("sidebar"),
                        _ => Some("global"),
                    }
                };
                if current_scope != Some("global") {
                    task.insert("pinnedAt".into(), json!(now_ms));
                    task.remove("pinScope");
                }
            }
            if let Some(arch) = archived {
                if arch {
                    task.insert("archivedAt".into(), json!(now_ms));
                    task.insert("pinnedAt".into(), Value::Null);
                    task.remove("pinScope");
                } else {
                    task.insert("archivedAt".into(), Value::Null);
                }
            }
            if unread == Some(true) {
                task.insert("unread".into(), json!(true));
                task.insert("manualUnread".into(), json!(true));
            } else if unread == Some(false) {
                task.insert("unread".into(), json!(false));
                task.remove("manualUnread");
            }
            if let Some(ref mode) = permission_mode {
                task.insert(
                    "permission".into(),
                    json!({ "source": "explicit", "level": mode }),
                );
            }

            let touch_updated_at = (archived.is_none() && pinned.is_none())
                || title.is_some()
                || permission_mode.is_some();
            if touch_updated_at {
                task.insert("updatedAt".into(), json!(now_ms));
            }

            write_task_record(&mut conn, &task)?;

            let mut events = Vec::new();
            if archived == Some(true)
                && let Ok(inbox_events) =
                    resolve_open_for_archived_task(profile, &task_id, &local_sessions, now_ms)
            {
                events.extend(inbox_events);
            }

            let view = build_projected_task_view(profile, &task, &authorized, &sessions, locale)?;
            let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
            let state = guard.entry(profile_key).or_default();
            state.known_summaries.insert(task_id, view.clone());
            let ev_rev = state.next_revision();
            let resp_rev = state.next_revision();
            events.push((
                "tasks",
                json!({ "event": "changed", "revision": ev_rev, "task": view }),
            ));
            Ok((
                json!({ "action": "update", "revision": resp_rev, "task": view }),
                events,
            ))
        }

        ParsedRequest::Delete { task_id } => {
            if !profile_exists {
                return Err("not_found");
            }
            let sessions = SessionsSnapshot::load(profile)?;
            let Some(mut conn) = open_threads_readwrite(profile)? else {
                return Err("not_found");
            };
            if !sqlite_table_exists(&conn, "workflow_tasks")? {
                return Err("not_found");
            }
            ensure_no_running_tasks(&conn)?;
            let task = load_task_by_id(&conn, &task_id)?.ok_or("not_found")?;
            if task.get("status").and_then(Value::as_str) == Some("running") {
                return Err("conflict");
            }
            if has_pending_remote_stops(&task) || has_unremoved_branch_worktree(&task) {
                return Err(NEEDS_HOST);
            }
            // Deleting a task with local step sessions requires SessionManager::delete() cleanup.
            if local_step_session_ids(&task)
                .iter()
                .any(|sid| sessions.by_id.contains_key(sid))
            {
                return Err(NEEDS_HOST);
            }
            ensure_inbox_writable_for_task(profile)?;

            delete_task_row(&mut conn, &task_id)?;

            let mut events = Vec::new();
            if let Ok(inbox_events) = remove_for_deleted_task(profile, &task_id) {
                events.extend(inbox_events);
            }

            let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
            let state = guard.entry(profile_key).or_default();
            state.known_summaries.remove(&task_id);
            let ev_rev = state.next_revision();
            let resp_rev = state.next_revision();
            events.push((
                "tasks",
                json!({ "event": "removed", "revision": ev_rev, "taskId": task_id }),
            ));
            Ok((
                json!({ "action": "delete", "revision": resp_rev, "taskId": task_id }),
                events,
            ))
        }

        ParsedRequest::Pin {
            task_id,
            step_id,
            pick,
        } => {
            if !profile_exists {
                return Err("not_found");
            }
            let authorized = load_authorized_projects(profile, projects)?;
            let sessions = SessionsSnapshot::load(profile)?;
            let Some(mut conn) = open_threads_readwrite(profile)? else {
                return Err("not_found");
            };
            if !sqlite_table_exists(&conn, "workflow_tasks")? {
                return Err("not_found");
            }
            ensure_no_running_tasks(&conn)?;
            let mut task = load_task_by_id(&conn, &task_id)?.ok_or("not_found")?;
            if task.get("status").and_then(Value::as_str) == Some("running")
                || has_pending_remote_stops(&task)
            {
                return Err(NEEDS_HOST);
            }
            let step = task
                .get("workflow")
                .and_then(|w| w.get("steps"))
                .and_then(Value::as_array)
                .and_then(|steps| {
                    steps
                        .iter()
                        .find(|s| s.get("id").and_then(Value::as_str) == Some(step_id.as_str()))
                })
                .ok_or("not_found")?;
            if step.get("by").and_then(Value::as_str) != Some("agent") {
                return Err("conflict");
            }
            let blocked_by_live_round =
                task.get("rounds")
                    .and_then(Value::as_array)
                    .is_some_and(|rounds| {
                        rounds.iter().any(|r| {
                            r.get("stepId").and_then(Value::as_str) == Some(step_id.as_str())
                                && r.get("state")
                                    .and_then(Value::as_str)
                                    .is_some_and(|s| is_live_round_state(s) && s != "stuck")
                                && !(r.get("state").and_then(Value::as_str) == Some("working")
                                    && r.get("limited").is_some_and(|l| !l.is_null()))
                        })
                    });
            if blocked_by_live_round {
                return Err("conflict");
            }

            let workflow_id = task
                .get("workflowId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let has_wf_pin = if pick.is_none() {
                workflow_has_step_pin(profile, &workflow_id, &step_id)?
            } else {
                false
            };

            let had_task_pin = task
                .get("pins")
                .and_then(Value::as_object)
                .is_some_and(|pins| pins.contains_key(&step_id));
            if let Some(ref parsed_pick) = pick {
                if let Some(pins) = task.get_mut("pins").and_then(Value::as_object_mut) {
                    pins.insert(step_id.clone(), parsed_pick.to_stored_json());
                }
                if let Some(Value::Array(ignored)) = task.get_mut("ignoredWorkflowPins") {
                    ignored.retain(|v| v.as_str() != Some(step_id.as_str()));
                    if ignored.is_empty() {
                        task.remove("ignoredWorkflowPins");
                    }
                }
            } else {
                if let Some(pins) = task.get_mut("pins").and_then(Value::as_object_mut) {
                    pins.remove(&step_id);
                }
                if has_wf_pin && !had_task_pin {
                    let entry = task
                        .entry("ignoredWorkflowPins".to_owned())
                        .or_insert_with(|| Value::Array(Vec::new()));
                    if let Some(arr) = entry.as_array_mut()
                        && !arr.iter().any(|v| v.as_str() == Some(step_id.as_str()))
                    {
                        arr.push(json!(step_id));
                    }
                }
            }
            task.insert("updatedAt".into(), json!(now_ms));
            write_task_record(&mut conn, &task)?;

            let view = build_projected_task_view(profile, &task, &authorized, &sessions, locale)?;
            let mut guard = memory().lock().unwrap_or_else(|e| e.into_inner());
            let state = guard.entry(profile_key).or_default();
            state.known_summaries.insert(task_id, view.clone());
            let ev_rev = state.next_revision();
            let resp_rev = state.next_revision();
            let events = vec![(
                "tasks",
                json!({ "event": "changed", "revision": ev_rev, "task": view }),
            )];
            Ok((
                json!({ "action": "pin", "revision": resp_rev, "task": view }),
                events,
            ))
        }
    }
}
