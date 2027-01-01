//! Native pure-Rust workflow execution engine backed by persisted
//! `<profile>/state/threads.db` (`workflow_tasks`), `<profile>/state/workflows.json`,
//! and `<profile>/marketplace/roles/*.md`.
//!
//! Executes local approved workflows without launching child processes, spawning
//! threads, or faking AI responses. Every state transition persists atomically
//! to SQLite and returns explicit [`ExecutionAction`] directives for the broker's
//! unified `runtime::Turn` adapter (`DispatchAgent`, `SendMessage`, `CancelSession`,
//! `PersistDocument`). Unsupported capabilities (remote hosts, Git worktree
//! creation/merging, `allowed_paths` enforcement, or mismatched DB schemas)
//! fail closed with domain errors strictly before any mutation.

mod engine;
mod policy;
mod store;
mod wire;

#[cfg(test)]
mod tests;

pub use self::policy::ResolvedStepPermission;
pub(crate) use self::policy::permission_mode_rank;
pub use self::wire::{
    ExecutionDirectiveKind, ExecutionPreflight, active_task_ids, allows_auto_fallback,
    has_open_task_of, is_active_step_session, is_execution_action, mode_option_id,
    parse_step_session, preflight_execute, preflight_execute_at, preview_execute,
    resolve_step_permission_mode, try_execute,
};

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::harness_of;

use super::format::{
    MAX_WORKFLOW_DURATION_MINUTES, MAX_WORKFLOW_ROUNDS, MAX_WORKFLOW_STEPS, Workflow,
    is_local_host_alias, is_valid_tool_name, parse_workflow,
};
use super::project::{
    MAX_DISPLAY_CHARS, TASK_TEXT_CHARS, has_forbidden_control, has_forbidden_multiline,
    safe_display, slice_utf16,
};
use super::state::{
    AUTO_MODEL_ID_CHARS, AutoModelCandidate, MAX_AUTO_MODEL_POOL, OPERATION_RESTRICTED,
    REQUEST_FAILED, StepPick, is_workflow_permission_mode, known_tools_from_raw,
    load_workflows_file, normalize_auto_model_pool, now_ms, utf16_len, validate_raw_settings,
};
use super::{
    assert_allowed_keys, check_agent_for_pin, evaluate_entry, parse_optional_bounded_string,
    parse_pin_pick, parse_session_id, parse_step_id, parse_workflow_agent_id, parse_workflow_id,
    parse_yaml_text, read_one_workflow, validate_optional_cap,
};

use self::engine::{
    MAIN_LANE, ReportRejection, activate_step, active_elapsed_ms, advance_and_pump, after_report,
    append_task_note, apply_step_report, arrow_key, check_duration_breaker, count_breaker_rounds,
    drop_unread_mark, ensure_task_supported_locally, ensure_task_supported_locally_with,
    ensure_wf_pins_supported_locally, ensure_wf_pins_supported_locally_with,
    find_last_round_matching, find_round, find_round_mut, first_pick_from_task, follow_round,
    inc_arrow_count, inc_extra_count, is_breaker_tripped, is_live_round_state, latest_step_round,
    make_base_round, new_round_id, new_task_id, next_step_round_n, outcome_of, pump_dispatches,
    reopen_ended_task, round_state, round_waits_for_user_or_limit, settle_tripped_breaker_pause,
    step_of, stick_round, stop_from, stop_round, task_changed_event, task_status, task_workflow_id,
    update_needing_flag, workflow_from_task_json, workflow_to_task_json,
};
use self::policy::{
    ParsedStepReport, build_carry_on_prompt, build_reminder_prompt, build_resume_prompt,
    check_local_roles, explicit_task_permission, holds_whole_report, mode_option_id_for,
    parse_structured_step_report, question_in, question_of, role_unmet_tools,
};
use self::store::{
    LocalRole, check_profile_ready, find_local_role, is_valid_task_id, load_known_session_ids,
    load_local_roles, load_running_tasks, load_task, open_threads_ro, open_threads_rw,
    resolve_authorized_project, save_task, with_profile_write_lock,
};

const TASK_TITLE_CHARS: usize = 120;
pub(self) const TASK_NOTE_CHARS: usize = 8_000;
const MAX_CONFIG_OPTIONS: usize = 32;
const MAX_OPTION_KEY_CHARS: usize = 64;
const MAX_OPTION_VALUE_CHARS: usize = 200;
const DEFAULT_EXTEND_ROUNDS: i64 = 5;
const DEFAULT_EXTEND_DURATION_MINUTES: i64 = 30;
const SYNTHETIC_MODE_ID: &str = "__kettu_mode__";
const CODEX_COLLABORATION_OPTION_ID: &str = "collaboration_mode";

const START_KEYS: &[&str] = &[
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
    "language",
];

const CHECK_ROLES_KEYS: &[&str] = &[
    "action",
    "workflowId",
    "text",
    "pins",
    "stepOverrides",
    "stepRoles",
];

// ---------------------------------------------------------------------------
// Public broker handoff types
// ---------------------------------------------------------------------------

/// Resolved local role metadata attached to an agent step dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRole {
    pub ref_name: String,
    pub title: String,
    pub instructions: String,
}

/// Verified document artifact reference produced by a `document` hand-in step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentRef {
    pub artifact_id: String,
    pub version: i64,
    pub title: String,
}

/// Unpersisted markdown document draft returned inside a structured step report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepDocumentDraft {
    pub title: String,
    pub content: String,
}

/// File or link deliverable reported by a workflow step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepDeliverable {
    File {
        title: String,
        detail: Option<String>,
        path: String,
    },
    Link {
        title: String,
        detail: Option<String>,
        url: String,
    },
}

impl StepDeliverable {
    pub(self) fn to_json(&self) -> Value {
        match self {
            Self::File {
                title,
                detail,
                path,
            } => json!({ "kind": "file", "title": title, "detail": detail, "path": path }),
            Self::Link { title, detail, url } => {
                json!({ "kind": "link", "title": title, "detail": detail, "url": url })
            }
        }
    }
}

/// Concrete agent turn specification for the broker's unified `runtime::Turn` adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentDispatch {
    pub task_id: String,
    pub round_id: String,
    pub step_id: String,
    pub step_name: String,
    pub round_n: u32,
    pub agent_id: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    pub permission_level: Option<String>,
    pub full_access: bool,
    pub read_only: bool,
    pub cwd: PathBuf,
    pub resume_session_id: Option<String>,
    pub is_followup: bool,
    pub prompt: String,
    pub role: Option<ResolvedRole>,
    pub required_mcp: Vec<String>,
    pub required_skills: Vec<String>,
    pub structured_report: bool,
    pub interactive: bool,
}

/// Side-effect directive emitted by the execution engine for the broker to perform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecutionAction {
    DispatchAgent(AgentDispatch),
    SendMessage {
        task_id: String,
        round_id: String,
        session_id: String,
        text: String,
    },
    CancelSession {
        task_id: String,
        round_id: String,
        session_id: String,
    },
    PersistDocument {
        task_id: String,
        round_id: String,
        session_id: String,
        project_path: PathBuf,
        title: String,
        content: String,
        outcome: Option<String>,
        note: Option<String>,
        deliverables: Vec<StepDeliverable>,
    },
}

/// Result returned from a committed workflow execution operation.
#[derive(Clone, Debug)]
pub struct ExecutionOutcome {
    pub task_id: String,
    pub status: String,
    pub reply: Value,
    pub actions: Vec<ExecutionAction>,
    pub events: Vec<Value>,
}

/// Turn completion payload supplied by the broker after a `runtime::Turn` finishes.
#[derive(Clone, Debug, Default)]
pub struct TurnOutcome {
    pub by_user: bool,
    pub cancelled: bool,
    pub error: Option<String>,
    pub output: Option<String>,
    pub document: Option<DocumentRef>,
}

/// Explicit step report payload (from structured persistence or MCP `report_step`).
#[derive(Clone, Debug, Default)]
pub struct StepReportInput {
    pub outcome: Option<String>,
    pub note: Option<String>,
    pub document: Option<DocumentRef>,
    pub deliverables: Vec<StepDeliverable>,
    pub question: Option<String>,
}

/// Restart recovery options matching `TaskEngine::load({ hold })`.
#[derive(Clone, Debug, Default)]
pub struct RecoveryOptions {
    pub hold: bool,
    pub live_sessions: Option<HashSet<String>>,
}

/// Summary of persisted running tasks reconciled on startup.
#[derive(Clone, Debug, Default)]
pub struct RecoveryReport {
    pub recovered_tasks: Vec<String>,
    pub actions: Vec<ExecutionAction>,
    pub skipped_remote: usize,
}

// ---------------------------------------------------------------------------
// Internal loaded-task helper (deduplicates preflight + persistence boilerplate)
// ---------------------------------------------------------------------------

struct LoadedTask {
    conn: Option<Connection>,
    task: Map<String, Value>,
}

impl LoadedTask {
    fn open_mode(
        profile: &Path,
        raw: Option<&Value>,
        task_id: &str,
        commit: bool,
    ) -> Result<Self, &'static str> {
        Self::open_mode_with(profile, raw, task_id, commit, false, false)
    }

    fn open_mode_with(
        profile: &Path,
        raw: Option<&Value>,
        task_id: &str,
        commit: bool,
        allow_remote_host: bool,
        allow_limited: bool,
    ) -> Result<Self, &'static str> {
        if let Some(r) = raw {
            validate_raw_settings(r, true)?;
        }
        if !is_valid_task_id(task_id) {
            return Err("invalid_request");
        }
        if !check_profile_ready(profile)? {
            return Err("not_found");
        }
        if commit {
            let conn = open_threads_rw(profile)?;
            let task = load_task(&conn, task_id)?.ok_or("not_found")?;
            ensure_task_supported_locally_with(&task, allow_remote_host, allow_limited)?;
            Ok(Self {
                conn: Some(conn),
                task,
            })
        } else {
            let conn = open_threads_ro(profile)?.ok_or("not_found")?;
            let task = load_task(&conn, task_id)?.ok_or("not_found")?;
            ensure_task_supported_locally_with(&task, allow_remote_host, allow_limited)?;
            Ok(Self { conn: None, task })
        }
    }

    fn open(profile: &Path, task_id: &str) -> Result<Self, &'static str> {
        Self::open_mode(profile, None, task_id, true)
    }

    fn open_with_settings(
        profile: &Path,
        raw: &Value,
        task_id: &str,
    ) -> Result<Self, &'static str> {
        Self::open_mode(profile, Some(raw), task_id, true)
    }

    fn load_runtime(
        &self,
        profile: &Path,
    ) -> Result<(Workflow, BTreeMap<String, StepPick>, Vec<LocalRole>), &'static str> {
        self.load_runtime_with(profile, false)
    }

    fn load_runtime_with(
        &self,
        profile: &Path,
        allow_remote_host: bool,
    ) -> Result<(Workflow, BTreeMap<String, StepPick>, Vec<LocalRole>), &'static str> {
        let wf = workflow_from_task_json(&self.task)?;
        let wf_state = load_workflows_file(profile)?;
        let wf_pins = wf_state
            .pins
            .get(task_workflow_id(&self.task))
            .cloned()
            .unwrap_or_default();
        ensure_wf_pins_supported_locally_with(&self.task, &wf_pins, allow_remote_host)?;
        let local_roles = load_local_roles(profile)?;
        Ok((wf, wf_pins, local_roles))
    }

    fn commit(
        mut self,
        now_ms: i64,
        reply: Value,
        actions: Vec<ExecutionAction>,
    ) -> Result<ExecutionOutcome, &'static str> {
        self.task.insert("updatedAt".into(), json!(now_ms));
        update_needing_flag(&mut self.task);
        if let Some(ref mut conn) = self.conn {
            save_task(conn, &self.task)?;
        }
        let task_id = self
            .task
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let status = task_status(&self.task).to_owned();
        Ok(ExecutionOutcome {
            task_id,
            status,
            reply,
            actions,
            events: vec![task_changed_event(&self.task)],
        })
    }
}

fn noop_outcome(task: &Map<String, Value>, reply: Value) -> ExecutionOutcome {
    ExecutionOutcome {
        task_id: task
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        status: task_status(task).to_owned(),
        reply,
        actions: Vec::new(),
        events: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

/// Local CLI and MCP discovery share the same role metadata. Instructions
/// remain private until the role is explicitly selected by a step.
pub fn role_summaries(profile: &Path) -> Result<Vec<Value>, &'static str> {
    Ok(store::load_local_roles(profile)?
        .into_iter()
        .map(|role| {
            let mut summary =
                json!({"id":role.slug,"name":role.title,"description":role.description});
            for (field, value) in [
                ("agent", role.agent),
                ("model", role.model),
                ("effort", role.effort),
            ] {
                if let Some(value) = value {
                    summary[field] = json!(value);
                }
            }
            summary
        })
        .collect())
}

/// Checks whether local roles referenced by a workflow exist in
/// `<profile>/marketplace/roles/*.md`. Remote-host role steps are reported
/// in `unchecked` rather than failing the check.
pub fn check_roles(profile: &Path, raw: &Value, data: &Value) -> Result<Value, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    assert_allowed_keys(obj, CHECK_ROLES_KEYS)?;
    let has_id = obj.contains_key("workflowId");
    let has_text = obj.contains_key("text");
    if has_id == has_text {
        return Err("invalid_request");
    }
    let workflow_id = if has_id {
        Some(parse_workflow_id(obj.get("workflowId"))?)
    } else {
        None
    };
    let raw_text = if has_text {
        Some(parse_yaml_text(obj.get("text"))?)
    } else {
        None
    };
    let pins = parse_step_picks_map(obj.get("pins"))?;
    let step_overrides = parse_step_picks_map(obj.get("stepOverrides"))?;
    let step_roles = parse_step_roles_map(obj.get("stepRoles"))?;
    validate_raw_settings(raw, false)?;

    let state = load_workflows_file(profile)?;
    let known_tools = known_tools_from_raw(raw);

    let mut workflow = if let Some(ref wf_id) = workflow_id {
        let read = read_one_workflow(profile, wf_id, None)?;
        if read.text.is_none() {
            return Err("not_found");
        }
        let entry = evaluate_entry(&read, &state, &known_tools, now_ms());
        if entry.workflow.is_none() || !entry.problems.is_empty() {
            return Err("invalid_request");
        }
        if !entry.usable() {
            return Err("operation_restricted");
        }
        entry.workflow.ok_or("invalid_request")?
    } else {
        let text = raw_text.as_deref().ok_or("missing_text")?;
        let Some(wf) = parse_workflow(text)?.workflow else {
            return Ok(json!({
                "action": "checkRoles",
                "missing": [],
                "unchecked": [],
            }));
        };
        wf
    };

    apply_step_roles(&mut workflow, &step_roles);
    let wf_pins = workflow_id.as_deref().and_then(|id| state.pins.get(id));

    let mut has_local_role = false;
    let mut unchecked_by_host: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut local_workflow = workflow.clone();
    for (step, local_step) in workflow.steps.iter().zip(local_workflow.steps.iter_mut()) {
        if step.by != "agent" || step.role.is_none() {
            continue;
        }
        let host = step_overrides
            .get(&step.id)
            .and_then(|p| p.host.as_ref().and_then(|h| h.as_deref()))
            .or_else(|| {
                pins.get(&step.id)
                    .and_then(|p| p.host.as_ref().and_then(|h| h.as_deref()))
            })
            .or_else(|| {
                wf_pins
                    .and_then(|m| m.get(&step.id))
                    .and_then(|p| p.host.as_ref().and_then(|h| h.as_deref()))
            })
            .or(step.host.as_deref());
        if !is_local_host_alias(host) {
            let host_label = safe_display(host.unwrap_or("").trim(), MAX_DISPLAY_CHARS);
            unchecked_by_host
                .entry(host_label.clone())
                .or_default()
                .push(json!({
                    "id": step.id,
                    "hostId": Value::Null,
                    "host": host_label,
                }));
            local_step.role = None;
        } else {
            has_local_role = true;
        }
    }

    let unchecked_wire: Vec<Value> = unchecked_by_host
        .into_iter()
        .map(|(host, steps)| {
            json!({
                "host": host,
                "why": "unsupported",
                "steps": steps,
            })
        })
        .collect();

    if !has_local_role {
        return Ok(json!({
            "action": "checkRoles",
            "missing": [],
            "unchecked": unchecked_wire,
        }));
    }

    let local_roles = load_local_roles(profile)?;
    let known_agents = listed_agents(profile, raw)?;
    let mut out = check_local_roles(&local_workflow, &local_roles, &known_agents);
    if let Some(obj) = out.as_object_mut() {
        obj.insert("unchecked".into(), Value::Array(unchecked_wire));
    }
    Ok(out)
}

/// Starts a local approved workflow task, persists it atomically to
/// `<profile>/state/threads.db`, and returns initial [`ExecutionAction`] directives.
pub fn start(
    profile: &Path,
    raw: &Value,
    data: &Value,
    projects: Option<&[(String, String)]>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        start_plan(profile, raw, data, projects, now_ms, true)
    })
}

pub(self) fn start_plan(
    profile: &Path,
    raw: &Value,
    data: &Value,
    projects: Option<&[(String, String)]>,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    assert_allowed_keys(obj, START_KEYS)?;
    if let Some(c) = obj.get("confirmed")
        && c != &Value::Bool(true)
    {
        return Err("invalid_request");
    }
    let workflow_id = parse_workflow_id(obj.get("workflowId"))?;
    let raw_project = obj
        .get("projectPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("invalid_path")?;
    let agent_id = parse_workflow_agent_id(obj.get("agentId"))?;
    let text_raw = obj
        .get("text")
        .and_then(Value::as_str)
        .ok_or("missing_text")?;
    if has_forbidden_multiline(text_raw) {
        return Err("invalid_request");
    }
    let text = text_raw.trim();
    if text.is_empty() {
        return Err("empty_text");
    }
    if utf16_len(text) > TASK_TEXT_CHARS {
        return Err("text_too_long");
    }
    let explicit_title = parse_optional_bounded_string(obj.get("title"), TASK_TITLE_CHARS, true)?;
    let auto_agent = parse_optional_bool(obj.get("autoAgent"))?.unwrap_or(false);
    let ignore_plan_limits = parse_optional_bool(obj.get("ignorePlanLimits"))?.unwrap_or(false);
    let roles_checked = parse_optional_bool(obj.get("rolesChecked"))?.unwrap_or(false);
    let language = parse_optional_bounded_string(obj.get("language"), 32, true)?;
    let options = parse_config_options(obj.get("options"))?;
    let draft_model =
        parse_optional_bounded_string(obj.get("draftModel"), AUTO_MODEL_ID_CHARS, true)?;
    let draft_mode = parse_optional_bounded_string(obj.get("draftMode"), 64, true)?;
    let permission_mode = parse_permission_mode_field(obj.get("permissionMode"))?;
    let step_model = parse_step_model_policy(obj.get("stepModel"))?;
    let max_rounds = parse_optional_cap_value(obj.get("maxRounds"), MAX_WORKFLOW_ROUNDS)?;
    let max_duration_minutes =
        parse_optional_cap_value(obj.get("maxDurationMinutes"), MAX_WORKFLOW_DURATION_MINUTES)?;
    let mut initial_pins = parse_step_picks_map(obj.get("pins"))?;
    for (sid, pick) in parse_step_picks_map(obj.get("stepOverrides"))? {
        initial_pins.insert(sid, pick);
    }
    let step_roles = parse_step_roles_map(obj.get("stepRoles"))?;

    let from_session_id = match obj.get("from") {
        None | Some(Value::Null) => None,
        Some(Value::Object(m)) => {
            assert_allowed_keys(m, &["sessionId"])?;
            Some(parse_session_id(m.get("sessionId"))?)
        }
        Some(_) => return Err("invalid_request"),
    };
    match obj.get("worktree") {
        None | Some(Value::Bool(false)) => {}
        Some(Value::Object(m)) => {
            assert_allowed_keys(m, &["base", "branch", "repositories"])?;
            return Err(OPERATION_RESTRICTED);
        }
        Some(_) => return Err("invalid_request"),
    }

    validate_raw_settings(raw, true)?;
    if !check_profile_ready(profile)? {
        return Err("not_found");
    }
    if let Some(ref sid) = from_session_id {
        let (active_sessions, _) = load_known_session_ids(profile)?;
        if !active_sessions.contains(sid) {
            return Err("invalid_session_id");
        }
    }

    let wf_state = load_workflows_file(profile)?;
    let known_tools = known_tools_from_raw(raw);
    let disk_read = read_one_workflow(profile, &workflow_id, None)?;
    if disk_read.text.is_none() {
        return Err("not_found");
    }
    let entry = evaluate_entry(&disk_read, &wf_state, &known_tools, now_ms);
    if !entry.usable() {
        return Err("operation_restricted");
    }
    let mut workflow = entry.workflow.clone().ok_or("operation_restricted")?;
    apply_step_roles(&mut workflow, &step_roles);

    let empty_wf_pins = BTreeMap::new();
    let wf_pins = wf_state.pins.get(&workflow_id).unwrap_or(&empty_wf_pins);
    let local_roles = load_local_roles(profile)?;

    for step in &workflow.steps {
        if !step.allowed_paths.is_empty() {
            return Err(OPERATION_RESTRICTED);
        }
        if step
            .project
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            return Err(OPERATION_RESTRICTED);
        }
        if step.by != "agent" {
            continue;
        }
        let host = initial_pins
            .get(&step.id)
            .and_then(|p| p.host.as_ref().and_then(|h| h.as_deref()))
            .or_else(|| {
                wf_pins
                    .get(&step.id)
                    .and_then(|p| p.host.as_ref().and_then(|h| h.as_deref()))
            })
            .or(step.host.as_deref());
        if !is_local_host_alias(host) {
            return Err(OPERATION_RESTRICTED);
        }
        let pin_project = initial_pins
            .get(&step.id)
            .and_then(|p| p.project.as_ref().and_then(|pr| pr.as_deref()))
            .or_else(|| {
                wf_pins
                    .get(&step.id)
                    .and_then(|p| p.project.as_ref().and_then(|pr| pr.as_deref()))
            });
        if pin_project.is_some_and(|p| !p.trim().is_empty()) {
            return Err(OPERATION_RESTRICTED);
        }
        if let Some(ref role_ref) = step.role {
            match find_local_role(role_ref, &local_roles) {
                None if !roles_checked => return Err("operation_restricted"),
                Some(r) if !role_unmet_tools(r, &known_tools).is_empty() => {
                    return Err("operation_restricted");
                }
                _ => {}
            }
        }
    }

    if let Some(StepModelPolicy::Locked { ref pick }) = step_model {
        let host = pick.host.as_ref().and_then(|h| h.as_deref());
        if !is_local_host_alias(host)
            || pick
                .project
                .as_ref()
                .and_then(|p| p.as_deref())
                .is_some_and(|p| !p.trim().is_empty())
        {
            return Err(OPERATION_RESTRICTED);
        }
        check_agent_for_pin(profile, raw, &pick.agent_id)?;
    }

    let project_path = resolve_authorized_project(profile, projects, raw_project)?;
    check_agent_for_pin(profile, raw, &agent_id)?;
    for pick in initial_pins.values() {
        check_agent_for_pin(profile, raw, &pick.agent_id)?;
    }
    // A new profile has no thread store. Validate any existing schema during
    // preflight, and publish a new one only after all dispatch checks pass.
    open_threads_ro(profile)?;

    let mut start_options = options;
    if let Some(ref dm) = draft_model
        && !start_options.contains_key("model")
    {
        start_options.insert("model".to_owned(), Value::String(dm.clone()));
    }
    if let Some(ref dmode) = draft_mode
        && permission_mode.is_none()
        && dmode != "plan"
    {
        let key = mode_option_id_for(&agent_id).unwrap_or("mode");
        start_options
            .entry(key.to_owned())
            .or_insert_with(|| Value::String(dmode.clone()));
    }

    let raw_mode_key = mode_option_id_for(&agent_id);
    let explicit_mode_val = raw_mode_key
        .and_then(|k| start_options.get(k).and_then(Value::as_str))
        .or_else(|| {
            if raw_mode_key.is_none() {
                start_options.get("mode").and_then(Value::as_str)
            } else {
                None
            }
        })
        .or_else(|| start_options.get(SYNTHETIC_MODE_ID).and_then(Value::as_str));
    let codex_planning = harness_of(&agent_id) == "codex"
        && start_options
            .get(CODEX_COLLABORATION_OPTION_ID)
            .and_then(Value::as_str)
            == Some("plan");
    let task_permission = explicit_task_permission(
        permission_mode.as_deref(),
        &agent_id,
        explicit_mode_val,
        codex_planning,
    );

    let mut clean_options = Map::new();
    for (k, v) in &start_options {
        if k == SYNTHETIC_MODE_ID
            || raw_mode_key == Some(k.as_str())
            || (raw_mode_key.is_none() && k == "mode")
            || (codex_planning && k == CODEX_COLLABORATION_OPTION_ID)
        {
            continue;
        }
        clean_options.insert(k.clone(), v.clone());
    }

    let origin_pick = (!auto_agent).then(|| StepPick {
        agent_id: agent_id.clone(),
        model: clean_options
            .get("model")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        effort: clean_options
            .get("effort")
            .or_else(|| clean_options.get("reasoning_effort"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        fast: None,
        service_tier: None,
        host: None,
        project: None,
        permission_mode: None,
    });

    let (auto_pool, auto_pool_source) = match &step_model {
        Some(StepModelPolicy::Auto {
            pool: Some(Some(p)),
        }) => (Some(normalize_auto_model_pool(p)), Some("override")),
        Some(StepModelPolicy::Auto { pool: Some(None) }) => (None, Some("override")),
        _ => match &wf_state.auto_pick.pool {
            Some(p) => (Some(p.clone()), Some("settings")),
            None => (None, None),
        },
    };

    let effective_max_rounds = match max_rounds {
        OptionalCap::Set(v) => Some(v),
        OptionalCap::Clear => None,
        OptionalCap::Omitted => workflow.max_rounds,
    };
    let effective_max_duration = match max_duration_minutes {
        OptionalCap::Set(v) => Some(v),
        OptionalCap::Clear => None,
        OptionalCap::Omitted => workflow.max_duration_minutes,
    };
    let circuit_breaker = (effective_max_rounds.is_some() || effective_max_duration.is_some())
        .then(|| {
            json!({
                "maxRounds": effective_max_rounds,
                "maxDurationMinutes": effective_max_duration,
                "tripped": Value::Null,
                "pausedMs": 0,
            })
        });

    let title = explicit_title
        .as_deref()
        .map(|s| slice_utf16(s, TASK_TITLE_CHARS))
        .unwrap_or_else(|| {
            let first = first_line(text);
            slice_utf16(
                if first.is_empty() {
                    workflow.name.as_str()
                } else {
                    first
                },
                TASK_TITLE_CHARS,
            )
        });

    let task_id = new_task_id()?;
    let mut pins_json = Map::new();
    for (sid, pick) in &initial_pins {
        pins_json.insert(sid.clone(), pick.to_json());
    }

    let mut task = Map::new();
    task.insert("id".into(), Value::String(task_id.clone()));
    task.insert("projectPath".into(), Value::String(project_path));
    task.insert("title".into(), Value::String(title.clone()));
    if explicit_title.is_some() {
        task.insert("titleManuallySet".into(), Value::Bool(true));
    }
    if let Some(ref lang) = language {
        task.insert("language".into(), Value::String(lang.clone()));
    }
    task.insert("text".into(), Value::String(text.to_owned()));
    task.insert("workflowId".into(), Value::String(workflow_id.clone()));
    task.insert("workflowName".into(), Value::String(workflow.name.clone()));
    task.insert("workflowSource".into(), Value::String(entry.source.clone()));
    task.insert("workflowHash".into(), Value::String(entry.hash.clone()));
    task.insert("workflow".into(), workflow_to_task_json(&workflow));
    task.insert(
        "first".into(),
        json!({ "agentId": agent_id, "options": Value::Object(clean_options) }),
    );
    if let Some(ref orig) = origin_pick {
        task.insert("origin".into(), orig.to_json());
    }
    if let Some(ref perm) = task_permission {
        task.insert("permission".into(), perm.to_json());
    }
    if let Some(ref sm) = step_model {
        task.insert("stepModel".into(), sm.to_json(origin_pick.as_ref()));
    }
    if let Some(ref pool) = auto_pool {
        task.insert(
            "autoPool".into(),
            Value::Array(pool.iter().map(AutoModelCandidate::to_json).collect()),
        );
    }
    if let Some(src) = auto_pool_source {
        task.insert("autoPoolSource".into(), Value::String(src.to_owned()));
    }
    if ignore_plan_limits {
        task.insert("ignorePlanLimits".into(), Value::Bool(true));
    }
    if let Some(cb) = circuit_breaker {
        task.insert("circuitBreaker".into(), cb);
    }
    task.insert("pins".into(), Value::Object(pins_json));
    task.insert("status".into(), Value::String("running".to_owned()));
    task.insert("end".into(), Value::Null);
    task.insert("rounds".into(), Value::Array(Vec::new()));
    task.insert("waiting".into(), Value::Array(Vec::new()));
    task.insert(
        "lanes".into(),
        json!([{
            "id": MAIN_LANE,
            "parent": Value::Null,
            "worktree": Value::Null,
            "base": Value::Null,
            "state": "open",
            "createdAt": now_ms,
        }]),
    );
    task.insert("arrows".into(), json!({}));
    task.insert("extra".into(), json!({}));
    task.insert("ahead".into(), json!({}));
    task.insert("notes".into(), json!([]));
    task.insert("ending".into(), Value::Null);
    task.insert("needing".into(), Value::Bool(false));
    task.insert(
        "from".into(),
        from_session_id
            .as_ref()
            .map_or(Value::Null, |sid| json!({ "sessionId": sid })),
    );
    task.insert("outside".into(), Value::Bool(false));
    task.insert("pinnedAt".into(), Value::Null);
    task.insert("archivedAt".into(), Value::Null);
    task.insert("unread".into(), Value::Bool(false));
    task.insert("createdAt".into(), json!(now_ms));
    task.insert("updatedAt".into(), json!(now_ms));
    task.insert("endedAt".into(), Value::Null);

    let first_step_id = workflow.steps[0].id.clone();
    activate_step(
        &mut task,
        &first_step_id,
        MAIN_LANE,
        None,
        None,
        None,
        now_ms,
    );
    let mut actions = Vec::new();
    advance_and_pump(
        &mut task,
        &workflow,
        wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;

    if commit {
        crate::desktop::threads::create_if_missing(profile)?;
        save_task(&mut open_threads_rw(profile)?, &task)?;
    }
    let status = task_status(&task).to_owned();
    let reply = json!({
        "action": "start",
        "taskId": &task_id,
        "workflowId": workflow_id,
        "title": safe_display(&title, MAX_DISPLAY_CHARS),
        "status": &status,
    });
    Ok(ExecutionOutcome {
        task_id,
        status,
        reply,
        actions,
        events: vec![task_changed_event(&task)],
    })
}

/// Records that the broker bound a session and started executing a dispatched round.
/// Idempotent when called again with the same `(task_id, round_id, session_id)`.
pub fn begin_dispatch(
    profile: &Path,
    task_id: &str,
    round_id: &str,
    session_id: &str,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        if round_id.trim().is_empty() || session_id.trim().is_empty() {
            return Err("invalid_request");
        }
        let mut ctx = LoadedTask::open(profile, task_id)?;
        if task_status(&ctx.task) != "running" {
            return Err("conflict");
        }
        let round = find_round_mut(&mut ctx.task, round_id).ok_or("not_found")?;
        let state = round_state(round);
        if state == "working" && round.get("sessionId").and_then(Value::as_str) == Some(session_id)
        {
            return Ok(noop_outcome(
                &ctx.task,
                json!({ "taskId": task_id, "roundId": round_id, "state": "working", "status": task_status(&ctx.task) }),
            ));
        }
        if state != "queued" && state != "starting" {
            return Err("conflict");
        }
        round.insert("state".into(), Value::String("working".to_owned()));
        round.insert("sessionId".into(), Value::String(session_id.to_owned()));
        if round.get("startedAt").is_none_or(Value::is_null) {
            round.insert("startedAt".into(), json!(now_ms));
        }
        round.insert("structuredReport".into(), Value::Bool(true));
        round.insert("stuck".into(), Value::Null);
        let reply = json!({
            "taskId": task_id,
            "roundId": round_id,
            "state": "working",
            "status": task_status(&ctx.task),
        });
        ctx.commit(now_ms, reply, Vec::new())
    })
}

/// Records that launching an agent process failed, settling the round into `stuck(start_failed)`.
pub fn fail_dispatch(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    round_id: &str,
    detail: &str,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        if round_id.trim().is_empty() {
            return Err("invalid_request");
        }
        let mut ctx = LoadedTask::open_with_settings(profile, raw, task_id)?;
        if task_status(&ctx.task) != "running" {
            return Err("conflict");
        }
        let round = find_round_mut(&mut ctx.task, round_id).ok_or("not_found")?;
        let state = round_state(round);
        if state == "stuck" {
            return Ok(noop_outcome(
                &ctx.task,
                json!({ "taskId": task_id, "roundId": round_id, "state": "stuck" }),
            ));
        }
        if !matches!(state, "queued" | "starting" | "working") {
            return Err("conflict");
        }
        stick_round(round, "start_failed", Some(detail), now_ms);
        let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
        let mut actions = Vec::new();
        pump_dispatches(
            &mut ctx.task,
            &wf,
            &wf_pins,
            &local_roles,
            now_ms,
            &mut actions,
        )?;
        ctx.commit(
            now_ms,
            json!({ "taskId": task_id, "roundId": round_id, "state": "stuck" }),
            actions,
        )
    })
}

/// Records that an agent turn started inside a working round's session.
pub fn record_turn_started(
    profile: &Path,
    task_id: &str,
    round_id: &str,
    by_user: bool,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        if round_id.trim().is_empty() {
            return Err("invalid_request");
        }
        let mut ctx = LoadedTask::open(profile, task_id)?;
        if task_status(&ctx.task) != "running" {
            return Err("conflict");
        }
        let round = find_round_mut(&mut ctx.task, round_id).ok_or("not_found")?;
        if !matches!(round_state(round), "working" | "picking") {
            return Err("conflict");
        }
        round.insert("turned".into(), Value::Bool(true));
        round.remove("awaitingUser");
        if by_user && round.contains_key("question") {
            round.remove("question");
            round.remove("askedAt");
            round.insert("reminded".into(), Value::Bool(false));
        }
        ctx.commit(
            now_ms,
            json!({ "taskId": task_id, "roundId": round_id, "turned": true }),
            Vec::new(),
        )
    })
}

/// Mirror approval state only for the live session of the named round.
pub fn record_permission(
    profile: &Path,
    task_id: &str,
    round_id: &str,
    session: &str,
    waiting: bool,
    now: i64,
) -> Result<(), &'static str> {
    with_profile_write_lock(profile, || {
        let mut ctx = LoadedTask::open(profile, task_id)?;
        let round = find_round_mut(&mut ctx.task, round_id).ok_or("not_found")?;
        if round.get("sessionId").and_then(Value::as_str) != Some(session) {
            return Err("conflict");
        }
        if matches!(round_state(round), "working" | "picking") {
            round.insert("asking".into(), json!(waiting));
            ctx.commit(now, Value::Null, Vec::new())?;
        }
        Ok(())
    })
}

/// Processes completion of an agent turn for a `working` round.
/// Idempotent when called on an already settled (`done` / `stopped` / `reviewing`) round.
pub fn record_turn_ended(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    round_id: &str,
    turn: TurnOutcome,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        record_turn_ended_inner(profile, raw, task_id, round_id, turn, now_ms)
    })
}

fn record_turn_ended_inner(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    round_id: &str,
    turn: TurnOutcome,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    if round_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let mut ctx = LoadedTask::open_with_settings(profile, raw, task_id)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Ok(noop_outcome(
            &ctx.task,
            json!({ "taskId": task_id, "roundId": round_id, "ignored": true }),
        ));
    }
    let round_snap = find_round(&ctx.task, round_id).ok_or("not_found")?.clone();
    let state = round_state(&round_snap);
    if matches!(state, "done" | "stopped" | "reviewing") {
        return Ok(noop_outcome(
            &ctx.task,
            json!({ "taskId": task_id, "roundId": round_id, "state": state, "idempotent": true }),
        ));
    }
    if !matches!(state, "working" | "picking") {
        return Err("conflict");
    }
    if round_snap
        .get("pausedByCircuitBreaker")
        .and_then(Value::as_bool)
        == Some(true)
    {
        return Ok(noop_outcome(
            &ctx.task,
            json!({ "taskId": task_id, "roundId": round_id, "paused": true }),
        ));
    }

    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    let step_id = round_snap
        .get("stepId")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    let step = step_of(&wf, step_id).ok_or(REQUEST_FAILED)?.clone();
    let interactive = step.mode == "collab" || step.interactive;
    let session_id = round_snap
        .get("sessionId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let mut actions = Vec::new();

    if turn.cancelled {
        let reason = if state == "picking" {
            "no_pick"
        } else {
            "no_report"
        };
        if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
            stick_round(r, reason, None, now_ms);
        }
        pump_dispatches(
            &mut ctx.task,
            &wf,
            &wf_pins,
            &local_roles,
            now_ms,
            &mut actions,
        )?;
        return ctx.commit(
            now_ms,
            json!({ "taskId": task_id, "roundId": round_id, "state": "stuck", "reason": reason }),
            actions,
        );
    }

    let output = turn.output.as_deref().unwrap_or("");
    if let Some(ref err) = turn.error
        && !holds_whole_report(turn.output.as_deref(), interactive)
    {
        let reason = if state == "picking" {
            "no_pick"
        } else {
            "no_report"
        };
        if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
            stick_round(r, reason, Some(err), now_ms);
        }
        pump_dispatches(
            &mut ctx.task,
            &wf,
            &wf_pins,
            &local_roles,
            now_ms,
            &mut actions,
        )?;
        return ctx.commit(
            now_ms,
            json!({ "taskId": task_id, "roundId": round_id, "state": "stuck", "reason": reason }),
            actions,
        );
    }

    if let Some(question) = question_in(Some(output)) {
        if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
            r.insert("question".into(), Value::String(question.clone()));
            r.insert("askedAt".into(), json!(now_ms));
            r.insert("reminded".into(), Value::Bool(false));
            r.remove("awaitingUser");
        }
        return ctx.commit(
            now_ms,
            json!({ "taskId": task_id, "roundId": round_id, "state": "working", "question": question }),
            actions,
        );
    }

    match parse_structured_step_report(output) {
        ParsedStepReport::Missing(detail) => {
            if interactive {
                if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
                    r.insert("awaitingUser".into(), Value::Bool(true));
                    r.insert("reminded".into(), Value::Bool(false));
                }
                return ctx.commit(
                    now_ms,
                    json!({ "taskId": task_id, "roundId": round_id, "state": "working", "awaitingUser": true }),
                    actions,
                );
            }
            if turn.by_user {
                return Ok(noop_outcome(
                    &ctx.task,
                    json!({ "taskId": task_id, "roundId": round_id, "state": state }),
                ));
            }
            remind_or_stick(
                ctx,
                &wf,
                &step,
                round_id,
                session_id.as_deref(),
                &[],
                &detail,
                &wf_pins,
                &local_roles,
                now_ms,
            )
        }
        ParsedStepReport::Invalid(detail) => remind_or_stick(
            ctx,
            &wf,
            &step,
            round_id,
            session_id.as_deref(),
            std::slice::from_ref(&detail),
            &detail,
            &wf_pins,
            &local_roles,
            now_ms,
        ),
        ParsedStepReport::Ok {
            outcome,
            note,
            document: draft_doc,
            mut deliverables,
        } => {
            if step.hand_in == "document" && turn.document.is_none() {
                if let Some(doc_draft) = draft_doc {
                    if let Err(reason) = engine::validate_hand_in(
                        &ctx.task,
                        &step,
                        outcome.as_deref(),
                        &mut deliverables,
                    ) {
                        return remind_or_stick(
                            ctx,
                            &wf,
                            &step,
                            round_id,
                            session_id.as_deref(),
                            std::slice::from_ref(&reason),
                            &reason,
                            &wf_pins,
                            &local_roles,
                            now_ms,
                        );
                    }
                    let sid = session_id.ok_or(REQUEST_FAILED)?;
                    let project_path = PathBuf::from(
                        ctx.task
                            .get("projectPath")
                            .and_then(Value::as_str)
                            .unwrap_or(""),
                    );
                    actions.push(ExecutionAction::PersistDocument {
                        task_id: task_id.to_owned(),
                        round_id: round_id.to_owned(),
                        session_id: sid,
                        project_path,
                        title: doc_draft.title,
                        content: doc_draft.content,
                        outcome,
                        note,
                        deliverables,
                    });
                    return Ok(ExecutionOutcome {
                        task_id: task_id.to_owned(),
                        status: task_status(&ctx.task).to_owned(),
                        reply: json!({ "taskId": task_id, "roundId": round_id, "state": "working", "needsDocumentPersist": true }),
                        actions,
                        events: Vec::new(),
                    });
                }
                let msg = "This step must hand in a document with title and content.".to_owned();
                return remind_or_stick(
                    ctx,
                    &wf,
                    &step,
                    round_id,
                    session_id.as_deref(),
                    std::slice::from_ref(&msg),
                    &msg,
                    &wf_pins,
                    &local_roles,
                    now_ms,
                );
            }

            let input = StepReportInput {
                outcome,
                note,
                document: turn.document,
                deliverables,
                question: None,
            };
            match apply_step_report(
                &mut ctx.task,
                &wf,
                &step,
                round_id,
                input,
                &wf_pins,
                &local_roles,
                now_ms,
                &mut actions,
            ) {
                Ok(next_state) => {
                    let status = task_status(&ctx.task).to_owned();
                    ctx.commit(
                        now_ms,
                        json!({ "taskId": task_id, "roundId": round_id, "state": next_state, "status": status }),
                        actions,
                    )
                }
                Err(ReportRejection::Validation(reason)) => remind_or_stick(
                    ctx,
                    &wf,
                    &step,
                    round_id,
                    session_id.as_deref(),
                    std::slice::from_ref(&reason),
                    &reason,
                    &wf_pins,
                    &local_roles,
                    now_ms,
                ),
                Err(ReportRejection::Fatal(err)) => Err(err),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn remind_or_stick(
    mut ctx: LoadedTask,
    wf: &Workflow,
    step: &super::format::WorkflowStep,
    round_id: &str,
    session_id: Option<&str>,
    failures: &[String],
    detail: &str,
    wf_pins: &BTreeMap<String, StepPick>,
    local_roles: &[LocalRole],
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    let task_id = ctx
        .task
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let already_reminded = find_round(&ctx.task, round_id)
        .and_then(|r| r.get("reminded"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut actions = Vec::new();
    let reply_state = if !already_reminded && let Some(sid) = session_id {
        if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
            r.insert("reminded".into(), Value::Bool(true));
        }
        actions.push(ExecutionAction::SendMessage {
            task_id: task_id.clone(),
            round_id: round_id.to_owned(),
            session_id: sid.to_owned(),
            text: build_reminder_prompt(step, failures),
        });
        "reminded"
    } else {
        if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
            stick_round(r, "no_report", Some(detail), now_ms);
        }
        pump_dispatches(
            &mut ctx.task,
            wf,
            wf_pins,
            local_roles,
            now_ms,
            &mut actions,
        )?;
        "stuck"
    };
    ctx.commit(
        now_ms,
        json!({ "taskId": task_id, "roundId": round_id, "state": reply_state }),
        actions,
    )
}

/// Validate MCP fields and bind a report to its live round, independently of
/// any ids supplied by the model. Fenced reports use the same payload parser.
pub fn report_tool(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    round_id: &str,
    session: &str,
    args: &Map<String, Value>,
    now: i64,
) -> Result<ExecutionOutcome, &'static str> {
    assert_allowed_keys(
        args,
        &[
            "outcome",
            "note",
            "artifact_id",
            "deliverables",
            "waiting_for_user",
        ],
    )?;
    for (field, max) in [
        ("outcome", 60),
        ("note", 8000),
        ("artifact_id", 64),
        ("waiting_for_user", 2000),
    ] {
        if let Some(value) = args.get(field) {
            let text = value.as_str().ok_or("invalid_request")?;
            if utf16_len(text) > max || has_forbidden_multiline(text) {
                return Err("invalid_request");
            }
        }
    }
    if let Some(items) = args.get("deliverables") {
        for item in items.as_array().ok_or("invalid_request")? {
            let fields = item.as_object().ok_or("invalid_request")?;
            assert_allowed_keys(fields, &["title", "detail", "path", "url"])?;
            if fields
                .values()
                .any(|v| v.as_str().is_none_or(has_forbidden_control))
            {
                return Err("invalid_request");
            }
        }
    }
    let question = question_of(args.get("waiting_for_user"));
    if args.contains_key("waiting_for_user") && (question.is_none() || args.len() != 1) {
        return Err("invalid_request");
    }
    let ParsedStepReport::Ok {
        outcome,
        note,
        deliverables,
        ..
    } = policy::parse_report_object(args)
    else {
        return Err("invalid_request");
    };
    with_profile_write_lock(profile, || {
        let ctx = LoadedTask::open_mode(profile, Some(raw), task_id, false)?;
        let round = find_round(&ctx.task, round_id).ok_or("not_found")?;
        if round.get("sessionId").and_then(Value::as_str) != Some(session)
            || round_state(round) != "working"
            || round.get("asking").and_then(Value::as_bool) == Some(true)
        {
            return Err("conflict");
        }
        let project = ctx
            .task
            .get("projectPath")
            .and_then(Value::as_str)
            .ok_or("project_unavailable")?;
        let document = args
            .get("artifact_id")
            .and_then(Value::as_str)
            .map(|id| crate::desktop::artifacts::step_document(profile, project, session, id))
            .transpose()?;
        report_step_inner(
            profile,
            raw,
            task_id,
            round_id,
            StepReportInput {
                outcome,
                note,
                deliverables,
                document,
                question,
            },
            now,
        )
    })
}

/// Applies an explicit step report (e.g. after `PersistDocument` or MCP `report_step`).
/// Idempotent when the round is already settled (`done` / `reviewing`).
pub fn report_step(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    round_id: &str,
    input: StepReportInput,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        report_step_inner(profile, raw, task_id, round_id, input, now_ms)
    })
}

fn report_step_inner(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    round_id: &str,
    input: StepReportInput,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    if round_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let mut ctx = LoadedTask::open_with_settings(profile, raw, task_id)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let round_snap = find_round(&ctx.task, round_id).ok_or("not_found")?.clone();
    let state = round_state(&round_snap);
    if matches!(state, "done" | "reviewing") {
        return Ok(noop_outcome(
            &ctx.task,
            json!({ "taskId": task_id, "roundId": round_id, "state": state, "idempotent": true }),
        ));
    }
    if state != "working" {
        return Err("conflict");
    }
    if let Some(q) = input
        .question
        .as_deref()
        .and_then(|s| question_of(Some(&Value::String(s.to_owned()))))
    {
        if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
            r.insert("question".into(), Value::String(q.clone()));
            r.insert("askedAt".into(), json!(now_ms));
            r.insert("reminded".into(), Value::Bool(false));
            r.remove("awaitingUser");
        }
        return ctx.commit(
            now_ms,
            json!({ "taskId": task_id, "roundId": round_id, "state": "working", "question": q }),
            Vec::new(),
        );
    }

    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    let step_id = round_snap
        .get("stepId")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    let step = step_of(&wf, step_id).ok_or(REQUEST_FAILED)?.clone();
    let mut actions = Vec::new();
    match apply_step_report(
        &mut ctx.task,
        &wf,
        &step,
        round_id,
        input,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    ) {
        Ok(next_state) => {
            let status = task_status(&ctx.task).to_owned();
            ctx.commit(
                now_ms,
                json!({ "taskId": task_id, "roundId": round_id, "state": next_state, "status": status }),
                actions,
            )
        }
        Err(ReportRejection::Validation(_)) => Err("invalid_request"),
        Err(ReportRejection::Fatal(err)) => Err(err),
    }
}

/// Approves a `reviewing` round or sends it back to the same step with feedback.
pub fn review(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    round_id: &str,
    approve: bool,
    note: Option<&str>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        review_plan(
            profile, raw, task_id, None, round_id, approve, note, false, now_ms, true,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(self) fn review_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    expected_step_id: Option<&str>,
    round_id: &str,
    approve: bool,
    note: Option<&str>,
    require_latest: bool,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if round_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let clean_note = sanitize_optional_note(note)?;
    if !approve && clean_note.is_none() {
        return Err("empty_text");
    }
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    if let Some(sid) = expected_step_id {
        if step_of(&wf, sid).is_none() {
            return Err("not_found");
        }
        if require_latest {
            let latest = latest_step_round(&ctx.task, sid).ok_or("conflict")?;
            if latest.get("id").and_then(Value::as_str) != Some(round_id) {
                return Err("conflict");
            }
        }
    }
    let round_snap = find_round(&ctx.task, round_id).ok_or("not_found")?.clone();
    if let Some(sid) = expected_step_id
        && round_snap.get("stepId").and_then(Value::as_str) != Some(sid)
    {
        return Err("conflict");
    }
    if round_state(&round_snap) != "reviewing" {
        return Err("conflict");
    }
    let mut actions = Vec::new();

    if approve {
        follow_round(
            &mut ctx.task,
            &wf,
            round_id,
            &wf_pins,
            &local_roles,
            now_ms,
            &mut actions,
        )?;
    } else {
        let step_id = round_snap
            .get("stepId")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?
            .to_owned();
        let lane = round_snap
            .get("lane")
            .and_then(Value::as_str)
            .unwrap_or(MAIN_LANE)
            .to_owned();
        let count = inc_arrow_count(&mut ctx.task, &arrow_key(&step_id, None));
        if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
            r.insert("state".into(), Value::String("done".to_owned()));
            if r.get("endedAt").is_none_or(Value::is_null) {
                r.insert("endedAt".into(), json!(now_ms));
            }
            r.insert("asking".into(), Value::Bool(false));
            r.remove("awaitingUser");
            r.remove("question");
        }
        let sent_back = json!({
            "stepId": step_id,
            "roundId": round_id,
            "outcome": Value::Null,
            "note": clean_note,
            "comments": [],
            "by": "person",
            "count": count,
            "limit": wf.send_back_limit,
        });
        activate_step(
            &mut ctx.task,
            &step_id,
            &lane,
            Some(sent_back),
            None,
            None,
            now_ms,
        );
        advance_and_pump(
            &mut ctx.task,
            &wf,
            &wf_pins,
            &local_roles,
            now_ms,
            &mut actions,
        )?;
    }

    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "review", "taskId": task_id, "roundId": round_id, "status": status }),
        actions,
    )
}

/// Answers a `person` (`by: "you"`) step round by selecting an outcome and optional note.
pub fn answer(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    round_id: &str,
    outcome_name: &str,
    note: Option<&str>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        answer_plan(
            profile,
            raw,
            task_id,
            None,
            round_id,
            outcome_name,
            note,
            false,
            now_ms,
            true,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(self) fn answer_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    expected_step_id: Option<&str>,
    round_id: &str,
    outcome_name: &str,
    note: Option<&str>,
    require_latest: bool,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if round_id.trim().is_empty() || outcome_name.trim().is_empty() {
        return Err("invalid_request");
    }
    let clean_note = sanitize_optional_note(note)?;
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    if let Some(sid) = expected_step_id {
        if step_of(&wf, sid).is_none() {
            return Err("not_found");
        }
        if require_latest {
            let latest = latest_step_round(&ctx.task, sid).ok_or("conflict")?;
            if latest.get("id").and_then(Value::as_str) != Some(round_id) {
                return Err("conflict");
            }
        }
    }
    let round_snap = find_round(&ctx.task, round_id).ok_or("not_found")?.clone();
    if let Some(sid) = expected_step_id
        && round_snap.get("stepId").and_then(Value::as_str) != Some(sid)
    {
        return Err("conflict");
    }
    if round_state(&round_snap) != "person" {
        return Err("conflict");
    }
    let step_id = round_snap
        .get("stepId")
        .and_then(Value::as_str)
        .ok_or(REQUEST_FAILED)?;
    let step = step_of(&wf, step_id).ok_or(REQUEST_FAILED)?;
    let outcome_canonical = outcome_of(step, outcome_name)
        .ok_or("invalid_request")?
        .name
        .clone();

    if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
        r.insert("outcome".into(), Value::String(outcome_canonical));
        r.insert("note".into(), clean_note.map_or(Value::Null, Value::String));
        if r.get("startedAt").is_none_or(Value::is_null) {
            let queued_at = r.get("queuedAt").cloned().unwrap_or_else(|| json!(now_ms));
            r.insert("startedAt".into(), queued_at);
        }
    }
    let mut actions = Vec::new();
    follow_round(
        &mut ctx.task,
        &wf,
        round_id,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "answer", "taskId": task_id, "roundId": round_id, "status": status }),
        actions,
    )
}

/// Submits structured user input on an `input` (`by: "you"`) step and advances downstream steps.
#[allow(clippy::too_many_arguments)]
pub fn trigger_input(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    round_id: Option<&str>,
    text: Option<&str>,
    choice: Option<&str>,
    outcome_name: Option<&str>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        trigger_input_plan(
            profile,
            raw,
            task_id,
            step_id,
            round_id,
            text,
            choice,
            outcome_name,
            None,
            false,
            now_ms,
            true,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(self) fn trigger_input_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    round_id: Option<&str>,
    text: Option<&str>,
    choice: Option<&str>,
    outcome_name: Option<&str>,
    attachments: Option<&[Value]>,
    require_latest: bool,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if step_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let clean_text = match text {
        None => None,
        Some(t) => {
            if has_forbidden_multiline(t) {
                return Err("invalid_request");
            }
            let trimmed = t.trim();
            if utf16_len(trimmed) > TASK_TEXT_CHARS {
                return Err("text_too_long");
            }
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
    };
    let clean_choice = match choice {
        None => None,
        Some(c) => {
            let trimmed = c.trim();
            if has_forbidden_control(trimmed) {
                return Err("invalid_request");
            }
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
    };
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    let step = step_of(&wf, step_id).ok_or("not_found")?;
    let target_round_id = if require_latest {
        let latest = latest_step_round(&ctx.task, step_id).ok_or("conflict")?;
        let lid = latest
            .get("id")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        if round_id.is_some_and(|rid| rid != lid) || round_state(latest) != "person" {
            return Err("conflict");
        }
        lid.to_owned()
    } else if let Some(rid) = round_id {
        let r = find_round(&ctx.task, rid).ok_or("not_found")?;
        if r.get("stepId").and_then(Value::as_str) != Some(step_id) || round_state(r) != "person" {
            return Err("conflict");
        }
        rid.to_owned()
    } else {
        find_last_round_matching(&ctx.task, step_id, |r| round_state(r) == "person")
            .and_then(|r| r.get("id").and_then(Value::as_str))
            .map(ToOwned::to_owned)
            .ok_or("conflict")?
    };

    if let Some(ref choices) = step.input.as_ref().and_then(|i| i.choices.as_ref())
        && let Some(ref c) = clean_choice
        && !choices.iter().any(|allowed| allowed == c)
    {
        return Err("invalid_request");
    }
    let has_attachments = attachments.is_some_and(|a| !a.is_empty());
    if step
        .input
        .as_ref()
        .is_some_and(|i| i.required == Some(true))
        && clean_text.is_none()
        && clean_choice.is_none()
        && !has_attachments
    {
        return Err("empty_text");
    }
    let outcome_canonical = if let Some(o) = outcome_name {
        outcome_of(step, o).ok_or("invalid_request")?.name.clone()
    } else if let Some(ref c) = clean_choice
        && let Some(o) = outcome_of(step, c)
    {
        o.name.clone()
    } else if step.outcomes.len() == 1 {
        step.outcomes[0].name.clone()
    } else {
        return Err("invalid_request");
    };

    let mut ui = Map::new();
    ui.insert(
        "text".into(),
        clean_text
            .as_ref()
            .map_or(Value::Null, |s| Value::String(s.clone())),
    );
    ui.insert("at".into(), json!(now_ms));
    if let Some(ref c) = clean_choice {
        ui.insert("choice".into(), Value::String(c.clone()));
    }
    if let Some(att) = attachments
        && !att.is_empty()
    {
        ui.insert("attachments".into(), Value::Array(att.to_vec()));
    }
    let mut note_parts = Vec::new();
    if let Some(ref c) = clean_choice
        && c != &outcome_canonical
    {
        note_parts.push(c.as_str());
    }
    if let Some(ref t) = clean_text {
        note_parts.push(t.as_str());
    }
    let note_val = if note_parts.is_empty() {
        Value::Null
    } else {
        Value::String(note_parts.join("\n\n"))
    };

    if let Some(r) = find_round_mut(&mut ctx.task, &target_round_id) {
        r.insert("userInput".into(), Value::Object(ui));
        r.insert("outcome".into(), Value::String(outcome_canonical));
        r.insert("note".into(), note_val);
        if r.get("startedAt").is_none_or(Value::is_null) {
            let queued_at = r.get("queuedAt").cloned().unwrap_or_else(|| json!(now_ms));
            r.insert("startedAt".into(), queued_at);
        }
    }
    drop_unread_mark(&mut ctx.task);

    let mut actions = Vec::new();
    follow_round(
        &mut ctx.task,
        &wf,
        &target_round_id,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "triggerInput", "taskId": task_id, "roundId": target_round_id, "status": status }),
        actions,
    )
}

/// Explicitly completes an active interactive (`collab`) step and advances downstream.
#[allow(clippy::too_many_arguments)]
pub fn complete_step(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    round_id: Option<&str>,
    outcome_name: Option<&str>,
    note: Option<&str>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        complete_step_plan(
            profile,
            raw,
            task_id,
            step_id,
            round_id,
            outcome_name,
            note,
            false,
            now_ms,
            true,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(self) fn complete_step_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    round_id: Option<&str>,
    outcome_name: Option<&str>,
    note: Option<&str>,
    require_latest: bool,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if step_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let clean_note = sanitize_optional_note(note)?;
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    let step = step_of(&wf, step_id).ok_or("not_found")?;
    if step.mode != "collab" && !step.interactive {
        return Err("conflict");
    }
    let target_round_id = if require_latest {
        let latest = latest_step_round(&ctx.task, step_id).ok_or("conflict")?;
        let lid = latest
            .get("id")
            .and_then(Value::as_str)
            .ok_or(REQUEST_FAILED)?;
        if round_id.is_some_and(|rid| rid != lid)
            || !matches!(round_state(latest), "working" | "stuck")
        {
            return Err("conflict");
        }
        lid.to_owned()
    } else if let Some(rid) = round_id {
        let r = find_round(&ctx.task, rid).ok_or("not_found")?;
        if r.get("stepId").and_then(Value::as_str) != Some(step_id)
            || !matches!(round_state(r), "working" | "stuck")
        {
            return Err("conflict");
        }
        rid.to_owned()
    } else {
        find_last_round_matching(&ctx.task, step_id, |r| {
            matches!(round_state(r), "working" | "stuck")
        })
        .and_then(|r| r.get("id").and_then(Value::as_str))
        .map(ToOwned::to_owned)
        .ok_or("conflict")?
    };

    let outcome_canonical = if let Some(o) = outcome_name {
        outcome_of(step, o).ok_or("invalid_request")?.name.clone()
    } else if step.outcomes.len() == 1 {
        step.outcomes[0].name.clone()
    } else {
        return Err("invalid_request");
    };

    let mut actions = Vec::new();
    if let Some(r) = find_round_mut(&mut ctx.task, &target_round_id) {
        if round_state(r) == "working"
            && let Some(sid) = r
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            actions.push(ExecutionAction::CancelSession {
                task_id: task_id.to_owned(),
                round_id: target_round_id.clone(),
                session_id: sid.to_owned(),
            });
        }
        r.insert("outcome".into(), Value::String(outcome_canonical));
        if let Some(n) = clean_note {
            r.insert("note".into(), Value::String(n));
        }
        r.insert("stuck".into(), Value::Null);
    }
    follow_round(
        &mut ctx.task,
        &wf,
        &target_round_id,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "completeStep", "taskId": task_id, "roundId": target_round_id, "status": status }),
        actions,
    )
}

/// Retriggers any step (including on an ended task) with new user instructions,
/// stopping downstream work and re-running from `step_id` forward.
#[allow(clippy::too_many_arguments)]
pub fn retrigger_step(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    expected_round_id: Option<Option<&str>>,
    text: Option<&str>,
    choice: Option<&str>,
    outcome_name: Option<&str>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        retrigger_step_plan(
            profile,
            raw,
            task_id,
            step_id,
            expected_round_id,
            text,
            choice,
            outcome_name,
            None,
            now_ms,
            true,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(self) fn retrigger_step_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    expected_round_id: Option<Option<&str>>,
    text: Option<&str>,
    choice: Option<&str>,
    outcome_name: Option<&str>,
    attachments: Option<&[Value]>,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if step_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let clean_text = match text {
        None => None,
        Some(t) => {
            if has_forbidden_multiline(t) {
                return Err("invalid_request");
            }
            let trimmed = t.trim();
            if utf16_len(trimmed) > TASK_TEXT_CHARS {
                return Err("text_too_long");
            }
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
    };
    let clean_choice = match choice {
        None => None,
        Some(c) => {
            let trimmed = c.trim();
            if has_forbidden_control(trimmed) {
                return Err("invalid_request");
            }
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
    };
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    let step = step_of(&wf, step_id).ok_or("not_found")?.clone();

    let current_round_id = latest_step_round(&ctx.task, step_id)
        .and_then(|r| r.get("id").and_then(Value::as_str))
        .map(ToOwned::to_owned);
    if let Some(expected) = expected_round_id
        && current_round_id.as_deref() != expected
    {
        return Err("conflict");
    }

    let has_attachments = attachments.is_some_and(|a| !a.is_empty());
    let has_input = clean_text.is_some() || clean_choice.is_some() || has_attachments;
    let mut person_outcome: Option<String> = None;
    if step.by == "you" {
        if let Some(ref choices) = step.input.as_ref().and_then(|i| i.choices.as_ref())
            && let Some(ref c) = clean_choice
            && !choices.iter().any(|allowed| allowed == c)
        {
            return Err("invalid_request");
        }
        if step
            .input
            .as_ref()
            .is_some_and(|i| i.required == Some(true))
            && !has_input
        {
            return Err("empty_text");
        }
        if has_input || outcome_name.is_some() {
            if let Some(o) = outcome_name {
                person_outcome = Some(outcome_of(&step, o).ok_or("invalid_request")?.name.clone());
            } else if let Some(ref c) = clean_choice
                && let Some(o) = outcome_of(&step, c)
            {
                person_outcome = Some(o.name.clone());
            } else if step.outcomes.len() == 1 {
                person_outcome = Some(step.outcomes[0].name.clone());
            }
        }
    } else if clean_text.is_none() && !has_attachments {
        return Err("empty_text");
    }

    let user_input = has_input.then(|| {
        let mut ui = Map::new();
        ui.insert(
            "text".into(),
            clean_text
                .as_ref()
                .map_or(Value::Null, |s| Value::String(s.clone())),
        );
        ui.insert("at".into(), json!(now_ms));
        if let Some(ref c) = clean_choice {
            ui.insert("choice".into(), Value::String(c.clone()));
        }
        if let Some(att) = attachments
            && !att.is_empty()
        {
            ui.insert("attachments".into(), Value::Array(att.to_vec()));
        }
        Value::Object(ui)
    });

    if task_status(&ctx.task) != "running" {
        reopen_ended_task(&mut ctx.task, now_ms);
    }

    let is_reusable_lane = |task: &Map<String, Value>, id: &str| -> bool {
        task.get("lanes")
            .and_then(Value::as_array)
            .is_some_and(|lanes| {
                lanes.iter().any(|l| {
                    l.get("id").and_then(Value::as_str) == Some(id)
                        && (id == MAIN_LANE
                            || l.get("state").and_then(Value::as_str) == Some("open"))
                })
            })
    };
    let prev_lane = latest_step_round(&ctx.task, step_id)
        .and_then(|r| r.get("lane").and_then(Value::as_str))
        .filter(|lane| is_reusable_lane(&ctx.task, lane))
        .unwrap_or(MAIN_LANE)
        .to_owned();

    let mut actions = Vec::new();
    stop_from(&mut ctx.task, &wf, step_id, None, now_ms, &mut actions);
    activate_step(
        &mut ctx.task,
        step_id,
        &prev_lane,
        None,
        clean_text.clone(),
        user_input.clone(),
        now_ms,
    );
    advance_and_pump(
        &mut ctx.task,
        &wf,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;

    if let Some(outcome_canonical) = person_outcome
        && let Some(fresh_id) =
            find_last_round_matching(&ctx.task, step_id, |r| round_state(r) == "person")
                .and_then(|r| r.get("id").and_then(Value::as_str))
                .map(ToOwned::to_owned)
    {
        let mut note_parts = Vec::new();
        if let Some(ref c) = clean_choice
            && c != &outcome_canonical
        {
            note_parts.push(c.as_str());
        }
        if let Some(ref t) = clean_text {
            note_parts.push(t.as_str());
        }
        let note_val = if note_parts.is_empty() {
            Value::Null
        } else {
            Value::String(note_parts.join("\n\n"))
        };
        if let Some(r) = find_round_mut(&mut ctx.task, &fresh_id) {
            if let Some(ui) = user_input {
                r.insert("userInput".into(), ui);
            }
            r.insert("outcome".into(), Value::String(outcome_canonical));
            r.insert("note".into(), note_val);
            if r.get("startedAt").is_none_or(Value::is_null) {
                let queued_at = r.get("queuedAt").cloned().unwrap_or_else(|| json!(now_ms));
                r.insert("startedAt".into(), queued_at);
            }
        }
        drop_unread_mark(&mut ctx.task);
        follow_round(
            &mut ctx.task,
            &wf,
            &fresh_id,
            &wf_pins,
            &local_roles,
            now_ms,
            &mut actions,
        )?;
    }

    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "retriggerStep", "taskId": task_id, "stepId": step_id, "status": status }),
        actions,
    )
}

/// Retries a stuck, limited, or blocked waiting step with an optional user note.
pub fn retry(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    round_id: Option<&str>,
    note: Option<&str>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        retry_plan(
            profile, raw, task_id, step_id, round_id, note, false, now_ms, true,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(self) fn retry_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    round_id: Option<&str>,
    note: Option<&str>,
    require_wire_round_guard: bool,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if step_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let clean_note = sanitize_optional_note(note)?;
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    let step = step_of(&wf, step_id).ok_or("not_found")?.clone();
    let mut actions = Vec::new();

    if require_wire_round_guard {
        let latest = latest_step_round(&ctx.task, step_id);
        if let Some(r) = latest
            && round_state(r) == "stuck"
        {
            let lid = r.get("id").and_then(Value::as_str);
            if round_id != lid {
                return Err("conflict");
            }
        } else if let Some(rid) = round_id {
            let lid = latest.and_then(|r| r.get("id").and_then(Value::as_str));
            if lid != Some(rid) {
                return Err("conflict");
            }
        }
    }

    let stuck_round_id = if let Some(rid) = round_id {
        let r = find_round(&ctx.task, rid).ok_or("not_found")?;
        if r.get("stepId").and_then(Value::as_str) != Some(step_id) {
            return Err("conflict");
        }
        (round_state(r) == "stuck").then(|| rid.to_owned())
    } else {
        find_last_round_matching(&ctx.task, step_id, |r| round_state(r) == "stuck")
            .and_then(|r| r.get("id").and_then(Value::as_str))
            .map(ToOwned::to_owned)
    };

    if let Some(rid) = stuck_round_id {
        let round_snap = find_round(&ctx.task, &rid).ok_or("not_found")?.clone();
        let reason = round_snap
            .get("stuck")
            .and_then(|s| s.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("start_failed")
            .to_owned();
        let session_id = round_snap
            .get("sessionId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        if reason == "send_back_limit" {
            let outcome_str = round_snap
                .get("outcome")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            inc_extra_count(&mut ctx.task, &arrow_key(step_id, outcome_str.as_deref()));
            if let Some(r) = find_round_mut(&mut ctx.task, &rid) {
                r.insert("stuck".into(), Value::Null);
                r.insert(
                    "retryNote".into(),
                    clean_note.clone().map_or(Value::Null, Value::String),
                );
            }
            after_report(
                &mut ctx.task,
                &wf,
                &step,
                &rid,
                &wf_pins,
                &local_roles,
                now_ms,
                &mut actions,
            )?;
        } else if matches!(reason.as_str(), "no_report" | "no_pick" | "picks_refused")
            && let Some(sid) = session_id
        {
            let interactive = step.mode == "collab" || step.interactive;
            let next_state = if round_snap.get("picks").is_some_and(|p| !p.is_null()) {
                "picking"
            } else {
                "working"
            };
            if let Some(r) = find_round_mut(&mut ctx.task, &rid) {
                r.insert("state".into(), Value::String(next_state.to_owned()));
                r.insert("stuck".into(), Value::Null);
                r.insert("endedAt".into(), Value::Null);
                r.insert("reminded".into(), Value::Bool(false));
                r.remove("awaitingUser");
                r.insert(
                    "retryNote".into(),
                    clean_note.clone().map_or(Value::Null, Value::String),
                );
                if let Some(picks) = r.get_mut("picks").and_then(Value::as_object_mut) {
                    picks.insert("refusals".into(), json!(0));
                }
            }
            let prompt_body = if interactive {
                build_carry_on_prompt(true)
            } else {
                build_reminder_prompt(&step, &[])
            };
            let msg = match clean_note {
                Some(ref n) => format!("{n}\n\n{prompt_body}"),
                None => prompt_body,
            };
            actions.push(ExecutionAction::SendMessage {
                task_id: task_id.to_owned(),
                round_id: rid,
                session_id: sid,
                text: msg,
            });
        } else {
            if let Some(r) = find_round_mut(&mut ctx.task, &rid) {
                r.insert("state".into(), Value::String("stopped".to_owned()));
                if r.get("endedAt").is_none_or(Value::is_null) {
                    r.insert("endedAt".into(), json!(now_ms));
                }
                r.insert("stuck".into(), Value::Null);
            }
            let lane = round_snap
                .get("lane")
                .and_then(Value::as_str)
                .unwrap_or(MAIN_LANE)
                .to_owned();
            let sent_back = round_snap.get("sentBack").filter(|v| !v.is_null()).cloned();
            let next_round_id = new_round_id(&ctx.task)?;
            let next_n = next_step_round_n(&ctx.task, step_id);
            let mut fresh = make_base_round(
                &next_round_id,
                step_id,
                next_n,
                &lane,
                sent_back,
                clean_note,
                None,
                None,
                now_ms,
            );
            fresh.insert("state".into(), Value::String("queued".to_owned()));
            fresh.insert(
                "by".into(),
                round_snap.get("by").cloned().unwrap_or(Value::Null),
            );
            fresh.insert(
                "pickedBy".into(),
                json!({ "kind": "previous", "roundId": rid }),
            );
            fresh.insert(
                "reason".into(),
                round_snap.get("reason").cloned().unwrap_or(Value::Null),
            );
            if let Some(rounds) = ctx.task.get_mut("rounds").and_then(Value::as_array_mut) {
                rounds.push(Value::Object(fresh));
            }
            pump_dispatches(
                &mut ctx.task,
                &wf,
                &wf_pins,
                &local_roles,
                now_ms,
                &mut actions,
            )?;
        }
    } else {
        let mut found_waiting = false;
        if let Some(waiting) = ctx.task.get_mut("waiting").and_then(Value::as_array_mut) {
            for entry in waiting.iter_mut() {
                if let Some(obj) = entry.as_object_mut()
                    && obj.get("stepId").and_then(Value::as_str) == Some(step_id)
                {
                    obj.insert("blocked".into(), Value::Null);
                    if let Some(ref n) = clean_note {
                        obj.insert("retryNote".into(), Value::String(n.clone()));
                    }
                    found_waiting = true;
                    break;
                }
            }
        }
        if !found_waiting {
            return Err("conflict");
        }
        advance_and_pump(
            &mut ctx.task,
            &wf,
            &wf_pins,
            &local_roles,
            now_ms,
            &mut actions,
        )?;
    }

    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "retry", "taskId": task_id, "stepId": step_id, "status": status }),
        actions,
    )
}

/// Reopens a `stuck`, `working`, `stopped`, or `done` round of a running task.
pub fn reopen_round(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    round_id: &str,
    note: Option<&str>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        reopen_round_plan(
            profile, raw, task_id, step_id, round_id, note, false, now_ms, true,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(self) fn reopen_round_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    round_id: &str,
    note: Option<&str>,
    require_latest: bool,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if step_id.trim().is_empty() || round_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let clean_note = sanitize_optional_note(note)?;
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    let step = step_of(&wf, step_id).ok_or("not_found")?.clone();
    if require_latest {
        let latest = latest_step_round(&ctx.task, step_id).ok_or("conflict")?;
        if latest.get("id").and_then(Value::as_str) != Some(round_id) {
            return Err("conflict");
        }
    }
    let round_snap = find_round(&ctx.task, round_id).ok_or("not_found")?.clone();
    let state = round_state(&round_snap);
    if round_snap.get("stepId").and_then(Value::as_str) != Some(step_id)
        || !matches!(state, "stuck" | "working" | "picking" | "stopped" | "done")
    {
        return Err("conflict");
    }
    if state == "stuck" {
        let reason = round_snap
            .get("stuck")
            .and_then(|s| s.get("reason"))
            .and_then(Value::as_str);
        if reason == Some("send_back_limit") {
            return Err("operation_restricted");
        }
        drop(ctx);
        let mut outcome = retry_plan(
            profile,
            raw,
            task_id,
            step_id,
            Some(round_id),
            note,
            false,
            now_ms,
            commit,
        )?;
        if let Some(obj) = outcome.reply.as_object_mut() {
            obj.insert("action".into(), Value::String("reopenRound".to_owned()));
        }
        return Ok(outcome);
    }

    let mut actions = Vec::new();
    if state == "working" {
        let had_question = find_round(&ctx.task, round_id)
            .is_some_and(|r| r.get("question").is_some_and(|q| !q.is_null()));
        let session_id = round_snap
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
            r.insert("asking".into(), Value::Bool(false));
            r.insert("reminded".into(), Value::Bool(false));
            r.remove("awaitingUser");
            r.remove("question");
            r.remove("askedAt");
        }
        if let Some(sid) = session_id {
            let interactive = step.mode == "collab" || step.interactive;
            let carry_on = build_carry_on_prompt(interactive);
            let msg = if let Some(ref n) = clean_note {
                format!("{n}\n\n{carry_on}")
            } else if had_question {
                format!(
                    "The user did not answer your question and wants the step to go on. That is no approval: leave out what you asked it for, or ask again when the step cannot be done without it.\n\n{carry_on}"
                )
            } else {
                carry_on
            };
            actions.push(ExecutionAction::SendMessage {
                task_id: task_id.to_owned(),
                round_id: round_id.to_owned(),
                session_id: sid,
                text: msg,
            });
        } else {
            if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
                r.insert("state".into(), Value::String("queued".to_owned()));
            }
            pump_dispatches(
                &mut ctx.task,
                &wf,
                &wf_pins,
                &local_roles,
                now_ms,
                &mut actions,
            )?;
        }
    } else {
        stop_from(
            &mut ctx.task,
            &wf,
            step_id,
            Some(round_id),
            now_ms,
            &mut actions,
        );
        if let Some(r) = find_round_mut(&mut ctx.task, round_id) {
            r.insert("state".into(), Value::String("stopped".to_owned()));
            if r.get("endedAt").is_none_or(Value::is_null) {
                r.insert("endedAt".into(), json!(now_ms));
            }
            r.insert("asking".into(), Value::Bool(false));
            r.remove("awaitingUser");
            r.remove("question");
        }
        let lane = round_snap
            .get("lane")
            .and_then(Value::as_str)
            .unwrap_or(MAIN_LANE)
            .to_owned();
        let sent_back = round_snap.get("sentBack").filter(|v| !v.is_null()).cloned();
        activate_step(
            &mut ctx.task,
            step_id,
            &lane,
            sent_back,
            clean_note,
            None,
            now_ms,
        );
        advance_and_pump(
            &mut ctx.task,
            &wf,
            &wf_pins,
            &local_roles,
            now_ms,
            &mut actions,
        )?;
    }

    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "reopenRound", "taskId": task_id, "stepId": step_id, "status": status }),
        actions,
    )
}

/// Clears a pending `asking` / `question` state on a working round and tells
/// the broker to resume the session without an answer.
pub fn clear_asking(
    profile: &Path,
    task_id: &str,
    step_id: &str,
    round_id: &str,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        clear_asking_plan(
            profile, None, task_id, step_id, round_id, false, now_ms, true,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(self) fn clear_asking_plan(
    profile: &Path,
    raw: Option<&Value>,
    task_id: &str,
    step_id: &str,
    round_id: &str,
    require_latest: bool,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if step_id.trim().is_empty() || round_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let mut ctx = LoadedTask::open_mode(profile, raw, task_id, commit)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    if require_latest {
        let latest = latest_step_round(&ctx.task, step_id).ok_or("conflict")?;
        if latest.get("id").and_then(Value::as_str) != Some(round_id) {
            return Err("conflict");
        }
    }
    let round = find_round_mut(&mut ctx.task, round_id).ok_or("not_found")?;
    if round.get("stepId").and_then(Value::as_str) != Some(step_id) {
        return Err("conflict");
    }
    let had_question = round.get("question").is_some_and(|v| !v.is_null());
    let was_asking = round.get("asking").and_then(Value::as_bool) == Some(true);
    if require_latest && !had_question && !was_asking {
        return Err("conflict");
    }
    round.remove("question");
    round.remove("askedAt");
    round.remove("awaitingUser");
    round.insert("asking".into(), Value::Bool(false));
    round.insert("reminded".into(), Value::Bool(false));
    let session_id = round
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut actions = Vec::new();
    if (had_question || was_asking)
        && let Some(sid) = session_id
    {
        actions.push(ExecutionAction::SendMessage {
            task_id: task_id.to_owned(),
            round_id: round_id.to_owned(),
            session_id: sid,
            text: "The user did not answer your question and wants the step to go on. That is no approval: leave out what you asked it for, or ask again when the step cannot be done without it.".to_owned(),
        });
    }
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "clearAsking", "taskId": task_id, "roundId": round_id, "status": status }),
        actions,
    )
}

/// Extends a step's send-back limit by 1 and resumes it when stuck on `send_back_limit`.
pub fn extend_send_back_limit(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        extend_send_back_limit_plan(profile, raw, task_id, step_id, now_ms, true)
    })
}

pub(self) fn extend_send_back_limit_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    let mut outcome = retry_plan(
        profile, raw, task_id, step_id, None, None, false, now_ms, commit,
    )?;
    if let Some(obj) = outcome.reply.as_object_mut() {
        obj.insert(
            "action".into(),
            Value::String("extendSendBackLimit".to_owned()),
        );
    }
    Ok(outcome)
}

/// Extends or lifts a tripped global circuit breaker (`max_rounds` / `max_duration`).
#[allow(clippy::too_many_arguments)]
pub fn extend_circuit_breaker(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    add_rounds: Option<i64>,
    add_duration_minutes: Option<i64>,
    unlimited: bool,
    note: Option<&str>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        extend_circuit_breaker_plan(
            profile,
            raw,
            task_id,
            add_rounds,
            add_duration_minutes,
            unlimited,
            note,
            now_ms,
            true,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(self) fn extend_circuit_breaker_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    add_rounds: Option<i64>,
    add_duration_minutes: Option<i64>,
    unlimited: bool,
    note: Option<&str>,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if add_rounds.is_none() && add_duration_minutes.is_none() && !unlimited {
        return Err("invalid_request");
    }
    if let Some(r) = add_rounds
        && !(1..=MAX_WORKFLOW_ROUNDS).contains(&r)
    {
        return Err("invalid_request");
    }
    if let Some(m) = add_duration_minutes
        && !(1..=MAX_WORKFLOW_DURATION_MINUTES).contains(&m)
    {
        return Err("invalid_request");
    }
    let clean_note = sanitize_optional_note(note)?;
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if task_status(&ctx.task) != "running" {
        return Err("conflict");
    }
    let tripped_kind = ctx
        .task
        .get("circuitBreaker")
        .and_then(|cb| cb.get("tripped"))
        .and_then(|t| t.get("kind"))
        .and_then(Value::as_str)
        .ok_or("conflict")?
        .to_owned();

    settle_tripped_breaker_pause(&mut ctx.task, now_ms);
    let counted_rounds = count_breaker_rounds(&ctx.task).0 as i64;
    let elapsed_min = ((active_elapsed_ms(&ctx.task, now_ms) + 59_999) / 60_000).max(0);
    if let Some(cb) = ctx
        .task
        .get_mut("circuitBreaker")
        .and_then(Value::as_object_mut)
    {
        if unlimited {
            if tripped_kind == "max_rounds" {
                cb.insert("maxRounds".into(), Value::Null);
            } else {
                cb.insert("maxDurationMinutes".into(), Value::Null);
            }
        } else {
            if add_rounds.is_some() || tripped_kind == "max_rounds" {
                let delta = add_rounds.unwrap_or(DEFAULT_EXTEND_ROUNDS);
                let base = cb
                    .get("maxRounds")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    .max(counted_rounds);
                cb.insert("maxRounds".into(), json!(base.saturating_add(delta)));
            }
            if add_duration_minutes.is_some() || tripped_kind == "max_duration" {
                let delta = add_duration_minutes.unwrap_or(DEFAULT_EXTEND_DURATION_MINUTES);
                let base = cb
                    .get("maxDurationMinutes")
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    .max(elapsed_min);
                cb.insert(
                    "maxDurationMinutes".into(),
                    json!(base.saturating_add(delta)),
                );
            }
        }
    }
    if let Some(ref text) = clean_note {
        append_task_note(&mut ctx.task, text, now_ms);
    }

    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    let mut actions = Vec::new();
    let mut resume_messages = Vec::new();
    if let Some(rounds) = ctx.task.get_mut("rounds").and_then(Value::as_array_mut) {
        for r in rounds.iter_mut() {
            let Some(robj) = r.as_object_mut() else {
                continue;
            };
            if robj.get("pausedByCircuitBreaker").and_then(Value::as_bool) != Some(true) {
                continue;
            }
            robj.remove("pausedByCircuitBreaker");
            let state = round_state(robj);
            if state == "starting" {
                robj.insert("state".into(), Value::String("queued".to_owned()));
            } else if matches!(state, "working" | "picking") {
                if let (Some(rid), Some(sid), Some(step_id)) = (
                    robj.get("id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    robj.get("sessionId")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    robj.get("stepId").and_then(Value::as_str),
                ) {
                    let interactive =
                        step_of(&wf, step_id).is_some_and(|s| s.mode == "collab" || s.interactive);
                    resume_messages.push((rid, sid, interactive));
                } else {
                    robj.insert("state".into(), Value::String("queued".to_owned()));
                }
            }
        }
    }
    for (rid, sid, interactive) in resume_messages {
        let body = build_carry_on_prompt(interactive);
        let text = match clean_note {
            Some(ref n) => format!("{n}\n\n{body}"),
            None => body,
        };
        actions.push(ExecutionAction::SendMessage {
            task_id: task_id.to_owned(),
            round_id: rid,
            session_id: sid,
            text,
        });
    }
    advance_and_pump(
        &mut ctx.task,
        &wf,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "extendCircuitBreaker", "taskId": task_id, "status": status }),
        actions,
    )
}

/// Adjusts a task's Auto candidate pool and re-evaluates blocked waiting steps.
fn set_auto_pool_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    pool: Option<Vec<AutoModelCandidate>>,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if task_status(&ctx.task) != "running" {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    let normalized = pool.map(|list| normalize_auto_model_pool(&list));
    let pool_val = match &normalized {
        None => Value::Null,
        Some(list) => Value::Array(list.iter().map(AutoModelCandidate::to_json).collect()),
    };
    ctx.task.insert("autoPool".into(), pool_val.clone());
    ctx.task.insert(
        "autoPoolSource".into(),
        Value::String("override".to_owned()),
    );
    if let Some(sm) = ctx.task.get_mut("stepModel").and_then(Value::as_object_mut)
        && sm.get("mode").and_then(Value::as_str) == Some("auto")
    {
        sm.insert("pool".into(), pool_val);
        sm.insert("poolSource".into(), Value::String("override".to_owned()));
    }
    if let Some(ref list) = normalized
        && let Some(ahead) = ctx.task.get_mut("ahead").and_then(Value::as_object_mut)
    {
        ahead.retain(|_, entry| {
            let Some(by) = entry.get("by").and_then(Value::as_object) else {
                return true;
            };
            let Some(aid) = by.get("agentId").and_then(Value::as_str) else {
                return false;
            };
            let Some(model) = by.get("model").and_then(Value::as_str) else {
                return false;
            };
            list.iter().any(|c| c.agent_id == aid && c.model == model)
        });
    }
    if let Some(waiting) = ctx.task.get_mut("waiting").and_then(Value::as_array_mut) {
        for entry in waiting.iter_mut() {
            if let Some(wobj) = entry.as_object_mut()
                && matches!(
                    wobj.get("blocked")
                        .and_then(|b| b.get("kind"))
                        .and_then(Value::as_str),
                    Some("pool_unavailable" | "pool_conflict" | "no_agent" | "no_picker")
                )
            {
                wobj.insert("blocked".into(), Value::Null);
            }
        }
    }
    let mut actions = Vec::new();
    advance_and_pump(
        &mut ctx.task,
        &wf,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "setAutoPool", "taskId": task_id, "status": status }),
        actions,
    )
}

/// Allows a review step to share the same model as the step it reviews and resumes blocked work.
pub fn allow_shared_review(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        allow_shared_review_plan(profile, raw, task_id, step_id, now_ms, true)
    })
}

pub(self) fn allow_shared_review_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if step_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let mut ctx = LoadedTask::open_mode(profile, Some(raw), task_id, commit)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    if step_of(&wf, step_id).is_none() {
        return Err("not_found");
    }
    let allowed = ctx
        .task
        .entry("allowSharedReviewSteps".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(arr) = allowed.as_array_mut()
        && !arr.iter().any(|v| v.as_str() == Some(step_id))
    {
        arr.push(Value::String(step_id.to_owned()));
    }
    if let Some(waiting) = ctx.task.get_mut("waiting").and_then(Value::as_array_mut) {
        for entry in waiting.iter_mut() {
            if let Some(wobj) = entry.as_object_mut()
                && wobj.get("stepId").and_then(Value::as_str) == Some(step_id)
            {
                wobj.insert("blocked".into(), Value::Null);
            }
        }
    }
    let mut actions = Vec::new();
    advance_and_pump(
        &mut ctx.task,
        &wf,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "allowSharedReview", "taskId": task_id, "stepId": step_id, "status": status }),
        actions,
    )
}

/// Overrides a step to run locally and immediately schedules it.
pub fn run_local(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        run_local_plan(profile, raw, task_id, step_id, now_ms, true)
    })
}

pub(self) fn run_local_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if step_id.trim().is_empty() {
        return Err("invalid_request");
    }
    let mut ctx = LoadedTask::open_mode_with(profile, Some(raw), task_id, commit, true, false)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime_with(profile, true)?;
    if step_of(&wf, step_id).is_none() {
        return Err("not_found");
    }

    let existing = ctx
        .task
        .get("pins")
        .and_then(|p| p.get(step_id))
        .and_then(StepPick::from_stored_json)
        .or_else(|| wf_pins.get(step_id).cloned());
    let fallback = ctx
        .task
        .get("origin")
        .and_then(StepPick::from_stored_json)
        .unwrap_or_else(|| first_pick_from_task(&ctx.task));
    let local_pin = StepPick {
        agent_id: existing
            .as_ref()
            .map_or_else(|| fallback.agent_id.clone(), |p| p.agent_id.clone()),
        model: existing
            .as_ref()
            .and_then(|p| p.model.clone())
            .or(fallback.model),
        effort: existing
            .as_ref()
            .and_then(|p| p.effort.clone())
            .or(fallback.effort),
        fast: existing.as_ref().and_then(|p| p.fast),
        service_tier: existing.as_ref().and_then(|p| p.service_tier.clone()),
        host: Some(None),
        project: Some(None),
        permission_mode: existing.as_ref().and_then(|p| p.permission_mode.clone()),
    };
    let pins_obj = ctx
        .task
        .entry("pins".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(map) = pins_obj.as_object_mut() {
        map.insert(step_id.to_owned(), local_pin.to_json());
    }

    let mut actions = Vec::new();
    let stuck_info = find_last_round_matching(&ctx.task, step_id, |r| round_state(r) == "stuck")
        .and_then(|r| {
            let rid = r.get("id").and_then(Value::as_str)?.to_owned();
            let lane = r
                .get("lane")
                .and_then(Value::as_str)
                .unwrap_or(MAIN_LANE)
                .to_owned();
            let sent_back = r.get("sentBack").cloned().unwrap_or(Value::Null);
            let retry_note = r.get("retryNote").cloned().unwrap_or(Value::Null);
            Some((rid, lane, sent_back, retry_note))
        });
    if let Some((rid, lane, sent_back, retry_note)) = stuck_info {
        if let Some(robj) = find_round_mut(&mut ctx.task, &rid) {
            stop_round(task_id, robj, now_ms, &mut actions);
        }
        let waiting = ctx
            .task
            .entry("waiting".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(arr) = waiting.as_array_mut() {
            arr.push(json!({
                "stepId": step_id,
                "since": now_ms,
                "arrivals": [lane],
                "sentBack": sent_back,
                "retryNote": retry_note,
                "blocked": Value::Null,
                "picker": Value::Null,
            }));
        }
    }
    if let Some(waiting) = ctx.task.get_mut("waiting").and_then(Value::as_array_mut) {
        for entry in waiting.iter_mut() {
            if let Some(wobj) = entry.as_object_mut()
                && wobj.get("stepId").and_then(Value::as_str) == Some(step_id)
            {
                wobj.insert("blocked".into(), Value::Null);
            }
        }
    }

    advance_and_pump(
        &mut ctx.task,
        &wf,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "runLocal", "taskId": task_id, "stepId": step_id, "status": status }),
        actions,
    )
}

/// Marks a task to ignore local plan limits and wakes any limit-paused rounds
/// or waiting steps.
pub fn ignore_plan_limits(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: Option<&str>,
    note: Option<&str>,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        ignore_plan_limits_plan(profile, raw, task_id, step_id, note, now_ms, true)
    })
}

pub(self) fn ignore_plan_limits_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: Option<&str>,
    note: Option<&str>,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    let clean_note = sanitize_optional_note(note)?;
    let mut ctx = LoadedTask::open_mode_with(profile, Some(raw), task_id, commit, false, true)?;
    if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
    if let Some(sid) = step_id
        && step_of(&wf, sid).is_none()
    {
        return Err("not_found");
    }

    ctx.task
        .insert("ignorePlanLimits".into(), Value::Bool(true));

    let mut actions = Vec::new();
    if let Some(rounds) = ctx.task.get_mut("rounds").and_then(Value::as_array_mut) {
        for r in rounds.iter_mut() {
            let Some(robj) = r.as_object_mut() else {
                continue;
            };
            if !matches!(round_state(robj), "starting" | "working" | "picking")
                || robj.get("limited").is_none_or(Value::is_null)
            {
                continue;
            }
            let r_step_id = robj
                .get("stepId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let step_note = if step_id.is_none() || step_id == Some(r_step_id.as_str()) {
                clean_note.as_deref()
            } else {
                None
            };
            robj.insert("limited".into(), Value::Null);
            robj.remove("awaitingUser");
            if let Some(sn) = step_note {
                robj.insert("retryNote".into(), Value::String(sn.to_owned()));
            }
            if let (Some(rid), Some(sid)) = (
                robj.get("id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                robj.get("sessionId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
            ) {
                let interactive = step_of(&wf, &r_step_id).is_some_and(|s| s.interactive);
                let carry_on = build_carry_on_prompt(interactive);
                let text = match step_note {
                    Some(sn) => format!("{sn}\n\n{carry_on}"),
                    None => carry_on,
                };
                actions.push(ExecutionAction::SendMessage {
                    task_id: task_id.to_owned(),
                    round_id: rid,
                    session_id: sid,
                    text,
                });
            }
        }
    }

    if let Some(waiting) = ctx.task.get_mut("waiting").and_then(Value::as_array_mut) {
        for entry in waiting.iter_mut() {
            let Some(wobj) = entry.as_object_mut() else {
                continue;
            };
            let blocked_by_limit =
                wobj.get("blocked")
                    .and_then(Value::as_object)
                    .is_some_and(|b| {
                        let kind = b.get("kind").and_then(Value::as_str);
                        kind == Some("limit")
                            || (kind == Some("pool_unavailable")
                                && b.get("issues")
                                    .and_then(Value::as_array)
                                    .is_some_and(|arr| {
                                        arr.iter().any(|issue| {
                                            issue.get("why").and_then(Value::as_str)
                                                == Some("limit")
                                        })
                                    }))
                    });
            if !blocked_by_limit {
                continue;
            }
            wobj.insert("blocked".into(), Value::Null);
            if let Some(ref sn) = clean_note
                && (step_id.is_none() || step_id == wobj.get("stepId").and_then(Value::as_str))
            {
                wobj.insert("retryNote".into(), Value::String(sn.clone()));
            }
        }
    }

    advance_and_pump(
        &mut ctx.task,
        &wf,
        &wf_pins,
        &local_roles,
        now_ms,
        &mut actions,
    )?;
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "ignorePlanLimits", "taskId": task_id, "status": status }),
        actions,
    )
}

#[allow(clippy::too_many_arguments)]
pub(self) fn overview_step_plan(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    step_id: &str,
    mode: &str,
    round_id: Option<&str>,
    text: &str,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    if step_id.trim().is_empty() {
        return Err("invalid_request");
    }
    if has_forbidden_multiline(text) {
        return Err("invalid_request");
    }
    let clean_text = text.trim();
    if clean_text.is_empty() {
        return Err("empty_text");
    }
    if utf16_len(clean_text) > TASK_TEXT_CHARS {
        return Err("text_too_long");
    }

    let ctx = LoadedTask::open_mode(profile, Some(raw), task_id, false)?;
    if ctx.task.get("archivedAt").is_some_and(|v| !v.is_null()) {
        return Err("not_found");
    }
    if task_status(&ctx.task) == "cancelled" || is_breaker_tripped(&ctx.task) {
        return Err("conflict");
    }
    let (wf, _, _) = ctx.load_runtime(profile)?;
    if step_of(&wf, step_id).is_none() {
        return Err("not_found");
    }
    let latest = latest_step_round(&ctx.task, step_id);
    let latest_id = latest.and_then(|r| r.get("id").and_then(Value::as_str));
    if latest_id != round_id {
        return Err("conflict");
    }
    let (_, archived_sessions) = load_known_session_ids(profile)?;
    let latest_session = latest
        .and_then(|r| r.get("sessionId").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let can_queue = task_status(&ctx.task) == "running"
        && latest.is_some_and(|r| {
            matches!(round_state(r), "starting" | "working" | "picking")
                && r.get("hostId")
                    .and_then(Value::as_str)
                    .is_none_or(str::is_empty)
                && latest_session.is_some_and(|sid| !archived_sessions.contains(sid))
        });

    match mode {
        "queue" => {
            if !can_queue {
                return Err("conflict");
            }
            let rid = latest_id.ok_or("conflict")?.to_owned();
            let sid = latest_session.ok_or("conflict")?.to_owned();
            let mut out = noop_outcome(
                &ctx.task,
                json!({
                    "action": "overviewStep",
                    "taskId": task_id,
                    "stepId": step_id,
                    "mode": "queue",
                }),
            );
            out.actions.push(ExecutionAction::SendMessage {
                task_id: task_id.to_owned(),
                round_id: rid,
                session_id: sid,
                text: clean_text.to_owned(),
            });
            Ok(out)
        }
        "retrigger" => {
            if can_queue {
                return Err("conflict");
            }
            drop(ctx);
            let mut out = retrigger_step_plan(
                profile,
                raw,
                task_id,
                step_id,
                Some(round_id),
                Some(clean_text),
                None,
                None,
                None,
                now_ms,
                commit,
            )?;
            out.reply = json!({
                "action": "overviewStep",
                "taskId": task_id,
                "stepId": step_id,
                "mode": "retrigger",
            });
            Ok(out)
        }
        _ => Err("invalid_request"),
    }
}

/// Returns the strictest non-unrestricted mode for unattended execution when
/// a step has no explicit mode and no task permission policy.
pub fn default_safe_step_mode(agent_id: &str) -> Option<&'static str> {
    match harness_of(agent_id) {
        "codex" | "deepseek" => Some("read-only"),
        "claude-code" | "codebuddy" | "antigravity" | "grok" | "pi" | "omp" => Some("default"),
        "droid" => Some("normal"),
        _ => None,
    }
}

/// Checks whether a step document project path is authorized in the profile.
pub fn verify_project_authorized(
    profile: &Path,
    projects: &[(String, String)],
    project: &str,
) -> Result<(), &'static str> {
    resolve_authorized_project(profile, Some(projects), project).map(|_| ())
}

/// Resolves a persisted task session reference for resuming an existing step session.
pub fn session_source(
    profile: &Path,
    task_id: &str,
    step_id: &str,
    session_id: &str,
) -> Result<Option<Value>, &'static str> {
    let sources = store::session_sources(profile)?;
    let Some(source) = sources.get(session_id) else {
        return Ok(None);
    };
    if source["taskId"] != task_id || source["stepId"] != step_id {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(Some(source.clone()))
}

/// Appends a user note to a task and emits `SendMessage` actions for live working sessions.
pub fn add_note(
    profile: &Path,
    task_id: &str,
    text: &str,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        add_note_plan(profile, None, task_id, text, false, now_ms, true)
    })
}

pub(self) fn add_note_plan(
    profile: &Path,
    raw: Option<&Value>,
    task_id: &str,
    text: &str,
    require_running: bool,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    let clean = sanitize_optional_note(Some(text))?.ok_or("empty_text")?;
    let mut ctx = LoadedTask::open_mode(profile, raw, task_id, commit)?;
    if require_running && task_status(&ctx.task) != "running" {
        return Err("conflict");
    }
    drop_unread_mark(&mut ctx.task);
    append_task_note(&mut ctx.task, &clean, now_ms);

    let mut actions = Vec::new();
    if let Some(rounds) = ctx.task.get("rounds").and_then(Value::as_array) {
        for r in rounds {
            if matches!(
                r.get("state").and_then(Value::as_str).unwrap_or(""),
                "starting" | "working" | "picking"
            ) && let (Some(rid), Some(sid)) = (
                r.get("id").and_then(Value::as_str),
                r.get("sessionId").and_then(Value::as_str),
            ) {
                actions.push(ExecutionAction::SendMessage {
                    task_id: task_id.to_owned(),
                    round_id: rid.to_owned(),
                    session_id: sid.to_owned(),
                    text: format!("Note from the user for this task:\n\n{clean}"),
                });
            }
        }
    }
    let status = task_status(&ctx.task).to_owned();
    ctx.commit(
        now_ms,
        json!({ "action": "note", "taskId": task_id, "status": status }),
        actions,
    )
}

/// Cancels a running task, stopping live rounds and emitting `CancelSession` actions.
/// Idempotent when called on an already `cancelled` / `done` / `dropped` task.
pub fn cancel(
    profile: &Path,
    task_id: &str,
    now_ms: i64,
) -> Result<ExecutionOutcome, &'static str> {
    with_profile_write_lock(profile, || {
        cancel_plan(profile, None, task_id, false, now_ms, true)
    })
}

pub(self) fn cancel_plan(
    profile: &Path,
    raw: Option<&Value>,
    task_id: &str,
    reject_ended: bool,
    now_ms: i64,
    commit: bool,
) -> Result<ExecutionOutcome, &'static str> {
    let mut ctx = LoadedTask::open_mode(profile, raw, task_id, commit)?;
    let current_status = task_status(&ctx.task).to_owned();
    if current_status != "running" {
        if reject_ended {
            return Err("conflict");
        }
        return Ok(noop_outcome(
            &ctx.task,
            json!({ "action": "cancel", "taskId": task_id, "status": current_status, "idempotent": true }),
        ));
    }
    let mut actions = Vec::new();
    if let Some(rounds) = ctx.task.get_mut("rounds").and_then(Value::as_array_mut) {
        for r in rounds.iter_mut() {
            let Some(robj) = r.as_object_mut() else {
                continue;
            };
            robj.remove("pausedByCircuitBreaker");
            if is_live_round_state(round_state(robj)) {
                stop_round(task_id, robj, now_ms, &mut actions);
            }
        }
    }
    ctx.task.insert("waiting".into(), Value::Array(Vec::new()));
    ctx.task.insert("ending".into(), Value::Null);
    settle_tripped_breaker_pause(&mut ctx.task, now_ms);
    if let Some(lanes) = ctx.task.get_mut("lanes").and_then(Value::as_array_mut) {
        for lane in lanes.iter_mut() {
            if let Some(lobj) = lane.as_object_mut()
                && lobj.get("id").and_then(Value::as_str) != Some(MAIN_LANE)
                && lobj.get("state").and_then(Value::as_str) == Some("open")
            {
                lobj.insert("state".into(), Value::String("abandoned".to_owned()));
            }
        }
    }
    ctx.task
        .insert("status".into(), Value::String("cancelled".to_owned()));
    ctx.task.insert("endedAt".into(), json!(now_ms));
    ctx.commit(
        now_ms,
        json!({ "action": "cancel", "taskId": task_id, "status": "cancelled" }),
        actions,
    )
}

/// Validate every owner before allowing any local restart side effects.
pub struct RestartTask {
    pub id: String,
    pub sessions: BTreeMap<String, RestartStep>,
}

pub struct RestartStep {
    pub round: String,
    pub source: Value,
    pub mcp: Vec<String>,
    pub skills: Vec<String>,
}

pub fn restart_tasks(profile: &Path) -> Result<Vec<RestartTask>, &'static str> {
    let Some(conn) = open_threads_ro(profile)? else {
        return Ok(vec![]);
    };
    let state = load_workflows_file(profile)?;
    let roles = load_local_roles(profile)?;
    let index = store::session_sources(profile)?;
    let mut tasks = Vec::new();
    for task in load_running_tasks(&conn)? {
        ensure_task_supported_locally(&task)?;
        let pins = state
            .pins
            .get(task_workflow_id(&task))
            .cloned()
            .unwrap_or_default();
        ensure_wf_pins_supported_locally(&task, &pins)?;
        let id = task["id"].as_str().ok_or(REQUEST_FAILED)?.to_owned();
        let wf = workflow_from_task_json(&task)?;
        let mut sessions = BTreeMap::new();
        for round in task["rounds"].as_array().ok_or(REQUEST_FAILED)? {
            let Some(sid) = round["sessionId"].as_str() else {
                continue;
            };
            if !round["hostId"].is_null() {
                return Err(OPERATION_RESTRICTED);
            }
            let Some(source) = index.get(sid) else {
                continue;
            };
            if source["taskId"] != id || source["stepId"] != round["stepId"] {
                return Err("conflict");
            }
            let step = step_of(&wf, round["stepId"].as_str().ok_or(REQUEST_FAILED)?)
                .ok_or(REQUEST_FAILED)?;
            let mut mcp = step.tools.mcp.clone();
            let mut skills = step.tools.skills.clone();
            if let Some(role) = step.role.as_deref() {
                let role = store::find_local_role(role, &roles).ok_or("not_found")?;
                mcp.extend(role.mcp.iter().cloned());
                skills.extend(role.skills.iter().cloned());
            }
            sessions.insert(
                sid.to_owned(),
                RestartStep {
                    round: round["id"].as_str().ok_or(REQUEST_FAILED)?.to_owned(),
                    source: source.clone(),
                    mcp,
                    skills,
                },
            );
        }
        tasks.push(RestartTask { id, sessions });
    }
    Ok(tasks)
}

/// Reconciles persisted `running` local workflow tasks on process startup / restart.
pub fn recover_on_restart(
    profile: &Path,
    raw: &Value,
    options: RecoveryOptions,
    now_ms: i64,
) -> Result<RecoveryReport, &'static str> {
    with_profile_write_lock(profile, || {
        recover_on_restart_inner(profile, raw, options, now_ms)
    })
}

fn recover_on_restart_inner(
    profile: &Path,
    raw: &Value,
    options: RecoveryOptions,
    now_ms: i64,
) -> Result<RecoveryReport, &'static str> {
    validate_raw_settings(raw, false)?;
    if !check_profile_ready(profile)? {
        return Ok(RecoveryReport::default());
    }
    let Some(ro) = open_threads_ro(profile)? else {
        return Ok(RecoveryReport::default());
    };
    let running = load_running_tasks(&ro)?;
    drop(ro);
    if running.is_empty() {
        return Ok(RecoveryReport::default());
    }

    let (disk_active, disk_archived) = if options.live_sessions.is_none() {
        load_known_session_ids(profile)?
    } else {
        (HashSet::new(), HashSet::new())
    };
    let session_alive = |sid: &str| -> (bool, bool) {
        if let Some(ref live) = options.live_sessions {
            (live.contains(sid), false)
        } else {
            (disk_active.contains(sid), disk_archived.contains(sid))
        }
    };

    let wf_state = load_workflows_file(profile)?;
    let local_roles = load_local_roles(profile)?;
    let mut conn = open_threads_rw(profile)?;
    let mut report = RecoveryReport::default();

    for mut task in running {
        let task_id = task
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if ensure_task_supported_locally(&task).is_err() {
            report.skipped_remote += 1;
            continue;
        }
        let Ok(wf) = workflow_from_task_json(&task) else {
            continue;
        };
        let wf_pins = wf_state
            .pins
            .get(task_workflow_id(&task))
            .cloned()
            .unwrap_or_default();
        if ensure_wf_pins_supported_locally(&task, &wf_pins).is_err() {
            report.skipped_remote += 1;
            continue;
        }

        let mut changed = false;
        let mut task_actions = Vec::new();
        if check_duration_breaker(&mut task, now_ms, &mut task_actions) {
            changed = true;
        }

        let breaker_tripped = is_breaker_tripped(&task);
        let mut resume_messages = Vec::new();
        if let Some(rounds) = task.get_mut("rounds").and_then(Value::as_array_mut) {
            for r in rounds.iter_mut() {
                let Some(robj) = r.as_object_mut() else {
                    continue;
                };
                if robj.get("asking").and_then(Value::as_bool) == Some(true) {
                    robj.insert("asking".into(), Value::Bool(false));
                    changed = true;
                }
                if breaker_tripped
                    || robj.get("pausedByCircuitBreaker").and_then(Value::as_bool) == Some(true)
                {
                    continue;
                }
                if robj
                    .get("hostId")
                    .and_then(Value::as_str)
                    .is_some_and(|h| !h.is_empty())
                {
                    report.skipped_remote += 1;
                    continue;
                }

                let state = round_state(robj).to_owned();
                if options.hold {
                    let held_reason = match state.as_str() {
                        "queued" | "starting" => Some("start_failed"),
                        "picking" if !round_waits_for_user_or_limit(robj) => Some("no_pick"),
                        "working" if !round_waits_for_user_or_limit(robj) => Some("no_report"),
                        _ => None,
                    };
                    if let Some(reason) = held_reason {
                        stick_round(
                            robj,
                            reason,
                            Some("Held on restart; retry to continue."),
                            now_ms,
                        );
                        changed = true;
                    }
                    continue;
                }

                if state == "starting" {
                    robj.insert("state".into(), Value::String("queued".to_owned()));
                    changed = true;
                } else if state == "working" || state == "picking" {
                    if robj.get("limited").is_some_and(|v| !v.is_null()) {
                        continue;
                    }
                    let Some(session_id) = robj
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                    else {
                        stick_round(
                            robj,
                            "start_failed",
                            Some("Interrupted by a restart before the step session was recorded."),
                            now_ms,
                        );
                        changed = true;
                        continue;
                    };
                    let (alive, archived) = session_alive(&session_id);
                    if archived {
                        stick_round(
                            robj,
                            "session_gone",
                            Some("Step session was archived."),
                            now_ms,
                        );
                        changed = true;
                        continue;
                    }
                    if !alive {
                        robj.insert("sessionId".into(), Value::Null);
                        stick_round(robj, "session_gone", None, now_ms);
                        changed = true;
                        continue;
                    }
                    let step_id = robj.get("stepId").and_then(Value::as_str).unwrap_or("");
                    let interactive = state == "working"
                        && step_of(&wf, step_id)
                            .is_some_and(|s| s.mode == "collab" || s.interactive);
                    let waiting_on_user = robj.get("question").is_some_and(|v| !v.is_null())
                        || (interactive
                            && robj.get("awaitingUser").and_then(Value::as_bool) == Some(true));
                    if waiting_on_user {
                        continue;
                    }
                    robj.insert("reminded".into(), Value::Bool(false));
                    changed = true;
                    if let Some(rid) = robj.get("id").and_then(Value::as_str) {
                        resume_messages.push((rid.to_owned(), session_id, interactive));
                    }
                }
            }
        }

        for (rid, sid, interactive) in resume_messages {
            task_actions.push(ExecutionAction::SendMessage {
                task_id: task_id.clone(),
                round_id: rid,
                session_id: sid,
                text: build_resume_prompt(interactive),
            });
        }
        if !options.hold && !is_breaker_tripped(&task) {
            let before = task_actions.len();
            pump_dispatches(
                &mut task,
                &wf,
                &wf_pins,
                &local_roles,
                now_ms,
                &mut task_actions,
            )?;
            if task_actions.len() > before {
                changed = true;
            }
        }
        if changed {
            task.insert("updatedAt".into(), json!(now_ms));
            update_needing_flag(&mut task);
            save_task(&mut conn, &task)?;
            report.recovered_tasks.push(task_id);
        }
        report.actions.extend(task_actions);
    }

    Ok(report)
}

/// Pumps any queued rounds of `task_id` into `starting` and returns their dispatch actions.
pub fn plan_pending_dispatches(
    profile: &Path,
    raw: &Value,
    task_id: &str,
    now_ms: i64,
) -> Result<Vec<ExecutionAction>, &'static str> {
    with_profile_write_lock(profile, || {
        let mut ctx = LoadedTask::open_with_settings(profile, raw, task_id)?;
        if task_status(&ctx.task) != "running" || is_breaker_tripped(&ctx.task) {
            return Ok(Vec::new());
        }
        let (wf, wf_pins, local_roles) = ctx.load_runtime(profile)?;
        let mut actions = Vec::new();
        pump_dispatches(
            &mut ctx.task,
            &wf,
            &wf_pins,
            &local_roles,
            now_ms,
            &mut actions,
        )?;
        if !actions.is_empty() {
            ctx.task.insert("updatedAt".into(), json!(now_ms));
            if let Some(ref mut conn) = ctx.conn {
                save_task(conn, &ctx.task)?;
            }
        }
        Ok(actions)
    })
}

// ---------------------------------------------------------------------------
// Request parameter parsers (matching live-workflows.ts)
// ---------------------------------------------------------------------------

fn first_line(text: &str) -> &str {
    text.trim().lines().next().map_or("", str::trim)
}

fn listed_agents(profile: &Path, raw: &Value) -> Result<Vec<(String, String)>, &'static str> {
    let frame = crate::desktop::agents::agents(profile, raw)?;
    let mut out = Vec::new();
    if let Some(arr) = frame.get("agents").and_then(Value::as_array) {
        for item in arr {
            let state = item
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("unavailable");
            if matches!(state, "missing" | "unavailable") {
                continue;
            }
            if let (Some(id), Some(name)) = (
                item.get("id").and_then(Value::as_str),
                item.get("name").and_then(Value::as_str),
            ) {
                out.push((id.to_owned(), name.to_owned()));
            }
        }
    }
    Ok(out)
}

enum OptionalCap {
    Omitted,
    Clear,
    Set(i64),
}

fn parse_optional_cap_value(val: Option<&Value>, max: i64) -> Result<OptionalCap, &'static str> {
    let Some(v) = val else {
        return Ok(OptionalCap::Omitted);
    };
    validate_optional_cap(v, max)?;
    if v.is_null() {
        Ok(OptionalCap::Clear)
    } else {
        Ok(OptionalCap::Set(v.as_i64().ok_or("invalid_request")?))
    }
}

fn parse_optional_bool(val: Option<&Value>) -> Result<Option<bool>, &'static str> {
    match val {
        None => Ok(None),
        Some(v) => Ok(Some(v.as_bool().ok_or("invalid_request")?)),
    }
}

fn parse_permission_mode_field(val: Option<&Value>) -> Result<Option<String>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    let s = v.as_str().ok_or("invalid_request")?;
    if s == "inherit" || is_workflow_permission_mode(s) {
        Ok(Some(s.to_owned()))
    } else {
        Err("invalid_request")
    }
}

enum StepModelPolicy {
    Follow {
        pick: Option<StepPick>,
    },
    Auto {
        // None = omitted (inherit settings), Some(None) = explicit null (unrestricted), Some(Some(v)) = override pool
        pool: Option<Option<Vec<AutoModelCandidate>>>,
    },
    Locked {
        pick: StepPick,
    },
}

impl StepModelPolicy {
    fn to_json(&self, origin: Option<&StepPick>) -> Value {
        match self {
            Self::Follow { pick } => {
                let mut m = Map::new();
                m.insert("mode".into(), Value::String("follow".to_owned()));
                if let Some(p) = pick.as_ref().or(origin) {
                    m.insert("pick".into(), p.to_json());
                }
                Value::Object(m)
            }
            Self::Auto { pool } => {
                let mut m = Map::new();
                m.insert("mode".into(), Value::String("auto".to_owned()));
                match pool {
                    Some(Some(list)) => {
                        m.insert(
                            "pool".into(),
                            Value::Array(list.iter().map(AutoModelCandidate::to_json).collect()),
                        );
                        m.insert("poolSource".into(), Value::String("override".to_owned()));
                    }
                    Some(None) => {
                        m.insert("pool".into(), Value::Null);
                        m.insert("poolSource".into(), Value::String("override".to_owned()));
                    }
                    None => {
                        m.insert("pool".into(), Value::Null);
                    }
                }
                Value::Object(m)
            }
            Self::Locked { pick } => json!({ "mode": "locked", "pick": pick.to_json() }),
        }
    }
}

fn parse_step_model_policy(val: Option<&Value>) -> Result<Option<StepModelPolicy>, &'static str> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let obj = v.as_object().ok_or("invalid_request")?;
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    match mode {
        "follow" => {
            assert_allowed_keys(obj, &["mode", "pick"])?;
            let pick = match obj.get("pick") {
                None | Some(Value::Null) => None,
                Some(pv) => parse_pin_pick(Some(pv))?,
            };
            Ok(Some(StepModelPolicy::Follow { pick }))
        }
        "auto" => {
            assert_allowed_keys(obj, &["mode", "pool", "poolSource"])?;
            let pool = match obj.get("pool") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(arr_v) => {
                    let arr = arr_v.as_array().ok_or("invalid_request")?;
                    if arr.len() > MAX_AUTO_MODEL_POOL {
                        return Err("invalid_request");
                    }
                    let mut items = Vec::with_capacity(arr.len());
                    for item in arr {
                        let iobj = item.as_object().ok_or("invalid_request")?;
                        assert_allowed_keys(iobj, &["agentId", "model"])?;
                        let aid = parse_workflow_agent_id(iobj.get("agentId"))?;
                        let model = parse_optional_bounded_string(
                            iobj.get("model"),
                            AUTO_MODEL_ID_CHARS,
                            false,
                        )?
                        .ok_or("invalid_request")?;
                        items.push(AutoModelCandidate {
                            agent_id: aid,
                            model,
                        });
                    }
                    Some(Some(items))
                }
            };
            Ok(Some(StepModelPolicy::Auto { pool }))
        }
        "locked" => {
            assert_allowed_keys(obj, &["mode", "pick"])?;
            let pick = parse_pin_pick(obj.get("pick"))?.ok_or("invalid_request")?;
            Ok(Some(StepModelPolicy::Locked { pick }))
        }
        _ => Err("invalid_request"),
    }
}

fn parse_config_options(val: Option<&Value>) -> Result<Map<String, Value>, &'static str> {
    let Some(v) = val else {
        return Ok(Map::new());
    };
    let obj = v.as_object().ok_or("invalid_request")?;
    if obj.len() > MAX_CONFIG_OPTIONS {
        return Err("invalid_request");
    }
    let mut out = Map::new();
    for (k, v) in obj {
        if k.is_empty() || utf16_len(k) > MAX_OPTION_KEY_CHARS || has_forbidden_control(k) {
            return Err("invalid_request");
        }
        match v {
            Value::Bool(b) => {
                out.insert(k.clone(), Value::Bool(*b));
            }
            Value::String(s) => {
                if utf16_len(s) > MAX_OPTION_VALUE_CHARS || has_forbidden_control(s) {
                    return Err("invalid_request");
                }
                out.insert(k.clone(), Value::String(s.clone()));
            }
            _ => return Err("invalid_request"),
        }
    }
    Ok(out)
}

fn parse_step_picks_map(val: Option<&Value>) -> Result<BTreeMap<String, StepPick>, &'static str> {
    let mut out = BTreeMap::new();
    let Some(v) = val else {
        return Ok(out);
    };
    let obj = v.as_object().ok_or("invalid_request")?;
    if obj.len() > MAX_WORKFLOW_STEPS {
        return Err("invalid_request");
    }
    for (k, raw_pick) in obj {
        let step_id = parse_step_id(Some(&Value::String(k.clone())))?;
        if let Some(pick) = parse_pin_pick(Some(raw_pick))? {
            out.insert(step_id, pick);
        }
    }
    Ok(out)
}

fn parse_step_roles_map(
    val: Option<&Value>,
) -> Result<BTreeMap<String, Option<String>>, &'static str> {
    let mut out = BTreeMap::new();
    let Some(v) = val else {
        return Ok(out);
    };
    let obj = v.as_object().ok_or("invalid_request")?;
    if obj.len() > MAX_WORKFLOW_STEPS {
        return Err("invalid_request");
    }
    for (k, rv) in obj {
        let step_id = parse_step_id(Some(&Value::String(k.clone())))?;
        if rv.is_null() {
            out.insert(step_id, None);
        } else {
            let s = rv.as_str().ok_or("invalid_request")?;
            if !is_valid_tool_name(s) {
                return Err("invalid_request");
            }
            out.insert(step_id, Some(s.to_owned()));
        }
    }
    Ok(out)
}

fn apply_step_roles(wf: &mut Workflow, overrides: &BTreeMap<String, Option<String>>) {
    if overrides.is_empty() {
        return;
    }
    for step in &mut wf.steps {
        if step.by != "agent" {
            continue;
        }
        if let Some(override_role) = overrides.get(&step.id) {
            step.role = override_role.clone();
        }
    }
}

fn sanitize_optional_note(note: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(raw) = note else {
        return Ok(None);
    };
    if has_forbidden_multiline(raw) {
        return Err("invalid_request");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if utf16_len(trimmed) > TASK_NOTE_CHARS {
        return Err("text_too_long");
    }
    Ok(Some(trimmed.to_owned()))
}
