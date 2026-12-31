//! Local Rust implementation of the desktop `routines` service.
//!
//! Strictly compatible with `<profile>/state/routines.json` (`version: 1`),
//! `<profile>/state/threads.db` (`routine_runs` table), `<profile>/state/projects.json`,
//! `<profile>/state/sessions.json`, `native/desktop/preview/live-routines.ts`,
//! and `src/agent-host/routines/manager.ts`.
//!
//! Agent-executing operations (`runNow`, `cancelRun`, `answerChange`) and complex
//! session cleanup (`delete` with existing run sessions, `update` trimming existing
//! run sessions) fail closed with `Err("needs_host")` so Node executes them safely.

use crate::desktop::agents::catalog::{harness_of, is_agent_id as is_valid_agent_id};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::plan_limits::{LimitPause, ModelOptionInfo, pause_view, resolve_routine_model};
use super::storage::{
    MAX_JSON_BYTES, MAX_SMALL_JSON_BYTES, NEEDS_HOST, SessionsIndex, check_allowed_keys, cut_text,
    decode_entry_json, has_control_chars, json_finite_i64, json_safe_nonneg_i64, new_routine_id,
    open_threads_readonly, open_threads_readwrite, read_safe_json, safe_one_line,
    sqlite_column_exists, sqlite_table_exists, trim_js, utf16_len, write_json_atomic,
};
use super::time_calc::{
    ParsedSchedule, TzResolver, detect_host_time_zone, next_run_after, parse_request_schedule,
    parse_stored_schedule, schedule_to_value, validate_schedule,
};

const ROUTINES_VERSION: i64 = 1;
const PROJECTS_VERSION: i64 = 1;
const MAX_DISPLAY_CHARS: usize = 160;
const MAX_SUMMARY_CHARS: usize = 240;
const MAX_ID_CHARS: usize = 128;
const MAX_ENTRY_ID_CHARS: usize = 256;
const ROUTINE_NAME_CHARS: usize = 120;
const ROUTINE_NAME_FROM_PROMPT: usize = 60;
const PROMPT_CHARS: usize = 100_000;
const ROUTINE_OPTION_LIMIT: usize = 20;
const ROUTINE_OPTION_CHARS: usize = 200;
const ROUTINE_READ_ROOTS_LIMIT: usize = 20;
const ROUTINE_PATH_CHARS: usize = 4096;
const RUNS_PAGE_LIMIT: i64 = 50;
const MARKDOWN_HEAD_CHARS: usize = 4_000;

const TIME_LIMITS: &[i64] = &[15, 30, 60, 120, 240];
const KEPT_RUN_SESSIONS: &[i64] = &[10, 25, 50, 100, 200];
const DEFAULT_KEPT_RUN_SESSIONS: i64 = 100;

const LIST_KEYS: &[&str] = &["action"];
const RUNS_KEYS: &[&str] = &["action", "routineId", "before"];
const CREATE_KEYS: &[&str] = &["action", "draft"];
const UPDATE_KEYS: &[&str] = &["action", "routineId", "changes"];
const TOGGLE_KEYS: &[&str] = &["action", "routineId", "enabled"];
const DELETE_KEYS: &[&str] = &["action", "routineId", "confirmed"];
const RUN_NOW_KEYS: &[&str] = &["action", "routineId", "confirmed"];
const CANCEL_RUN_KEYS: &[&str] = &["action", "routineId", "runId"];
const MARK_SEEN_KEYS: &[&str] = &["action", "routineId"];
const MARK_ALL_SEEN_KEYS: &[&str] = &["action", "routineIds"];
const READ_RUN_SESSION_KEYS: &[&str] = &["action", "routineId", "sessionId"];
const ANSWER_CHANGE_KEYS: &[&str] = &["action", "sessionId", "entryId", "decision"];

const DRAFT_KEYS: &[&str] = &[
    "name",
    "prompt",
    "agentId",
    "projectPath",
    "readRoots",
    "botId",
    "inheritBotAgent",
    "schedule",
    "scope",
    "permissionMode",
    "allowSubsessions",
    "reportPolicy",
    "timeLimitMinutes",
    "keptRunSessions",
    "options",
];

const CHANGE_KEYS: &[&str] = &[
    "name",
    "prompt",
    "agentId",
    "projectPath",
    "readRoots",
    "botId",
    "inheritBotAgent",
    "schedule",
    "scope",
    "permissionMode",
    "allowSubsessions",
    "reportPolicy",
    "timeLimitMinutes",
    "keptRunSessions",
    "options",
    "enabled",
];

const SCOPE_KEYS: &[&str] = &["level", "web"];
const OPTION_KEYS: &[&str] = &["id", "value"];

// ---------------------------------------------------------------------------
// Public entrypoint
// ---------------------------------------------------------------------------

pub(crate) fn handle(
    profile: &Path,
    data: &Value,
    _sessions: &[(String, String)],
    now: i64,
) -> Result<(Value, Vec<Value>), &'static str> {
    handle_with_tz(profile, data, now, &TzResolver::local())
}

pub(crate) fn handle_with_tz(
    profile: &Path,
    data: &Value,
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    let Some(obj) = data.as_object() else {
        return Err("invalid_request");
    };
    let Some(action) = obj.get("action").and_then(Value::as_str) else {
        return Err("invalid_request");
    };
    match action {
        "list" => handle_list(profile, obj, now, tz),
        "runs" => handle_runs(profile, obj),
        "create" => handle_create(profile, obj, now, tz),
        "update" => handle_update(profile, obj, now, tz),
        "toggle" => handle_toggle(profile, obj, now, tz),
        "delete" => handle_delete(profile, obj, now, tz),
        "runNow" => handle_run_now(profile, obj),
        "cancelRun" => handle_cancel_run(profile, obj),
        "markSeen" => handle_mark_seen(profile, obj, now, tz),
        "markAllSeen" => handle_mark_all_seen(profile, obj, now, tz),
        "readRunSession" => handle_read_run_session(profile, obj),
        "answerChange" => handle_answer_change(obj),
        _ => Err("unsupported_op"),
    }
}

// ---------------------------------------------------------------------------
// Internal model structs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(super) struct WireProject {
    pub(super) path: String,
    pub(super) name: String,
    pub(super) missing: bool,
}

impl WireProject {
    pub(super) fn to_value(&self) -> Value {
        json!({
            "path": self.path,
            "name": self.name,
            "missing": self.missing,
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct WireAgent {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) harness_id: String,
    pub(super) state: String,
}

impl WireAgent {
    pub(super) fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "harnessId": self.harness_id,
            "state": self.state,
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct Scope {
    pub(super) level: String,
    pub(super) web: bool,
}

impl Scope {
    pub(super) fn to_value(&self) -> Value {
        json!({
            "level": self.level,
            "web": self.web,
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct RoutineOption {
    pub(super) id: String,
    pub(super) value: Value,
}

impl RoutineOption {
    pub(super) fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "value": self.value,
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct StoredRoutine {
    pub(super) raw: Map<String, Value>,
    pub(super) id: String,
    pub(super) name: String,
    pub(super) prompt: String,
    pub(super) agent_id: String,
    pub(super) project_path: Option<String>,
    pub(super) read_roots: Vec<String>,
    pub(super) bot_id: Option<String>,
    pub(super) inherit_bot_agent: bool,
    pub(super) options_count: usize,
    pub(super) schedule: ParsedSchedule,
    pub(super) scope: Scope,
    pub(super) permission_mode: Option<String>,
    pub(super) allow_subsessions: bool,
    pub(super) report_policy: String,
    pub(super) time_limit_minutes: i64,
    pub(super) kept_run_sessions: i64,
    pub(super) keep_all_run_sessions: bool,
    pub(super) enabled: bool,
    pub(super) created_at: i64,
    pub(super) updated_at: i64,
    pub(super) checked_through: i64,
    pub(super) waiting: Option<(String, i64)>,
}

#[derive(Default)]
pub(super) struct RunStats {
    pub(super) runs: i64,
    pub(super) sessions: i64,
    pub(super) unseen_failed: i64,
    pub(super) unseen_ended: i64,
    pub(super) last: Option<Value>,
    pub(super) active: Option<Value>,
}

pub(super) struct SnapshotData {
    pub(super) routines: Vec<Value>,
    pub(super) time_zone: String,
    pub(super) agents: Vec<Value>,
    pub(super) projects: Vec<Value>,
}

pub(super) struct SnapshotOpts<'a> {
    pub(super) allow_active_runs: bool,
    pub(super) pauses: Option<&'a HashMap<(String, Option<String>), LimitPause>>,
    pub(super) model_options: Option<&'a HashMap<String, ModelOptionInfo>>,
}

impl<'a> SnapshotOpts<'a> {
    pub(super) fn offline() -> Self {
        Self {
            allow_active_runs: false,
            pauses: None,
            model_options: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Action handlers
// ---------------------------------------------------------------------------

pub(super) fn handle_list_opts(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, LIST_KEYS)?;
    let routines = load_routines_file(profile)?;
    let snap = build_snapshot_opts(profile, &routines, now, tz, opts)?;
    Ok((
        json!({
            "action": "list",
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        Vec::new(),
    ))
}

fn handle_list(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    handle_list_opts(profile, obj, now, tz, &SnapshotOpts::offline())
}

pub(super) fn handle_runs(
    profile: &Path,
    obj: &Map<String, Value>,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, RUNS_KEYS)?;
    let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
    let before = match obj.get("before") {
        None => None,
        Some(v) => Some(json_safe_nonneg_i64(Some(v)).ok_or("invalid_request")?),
    };

    let routines = load_routines_file(profile)?;
    if !routines.iter().any(|r| r.id == routine_id) {
        return Err("not_found");
    }

    let sessions = SessionsIndex::load(profile)?;
    let (runs, older) = read_runs_page(profile, &routine_id, before, &sessions)?;

    Ok((
        json!({
            "action": "runs",
            "routineId": routine_id,
            "runs": runs,
            "older": older,
        }),
        Vec::new(),
    ))
}

fn handle_create(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    handle_create_opts(profile, obj, now, tz, &SnapshotOpts::offline())
}

pub(super) fn handle_create_opts(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, CREATE_KEYS)?;
    let draft = obj
        .get("draft")
        .and_then(Value::as_object)
        .ok_or("invalid_request")?;
    check_allowed_keys(draft, DRAFT_KEYS)?;

    let raw_name = match draft.get("name") {
        None => String::new(),
        Some(v) => parse_routine_name_field(v)?,
    };
    let prompt = parse_prompt_field(draft.get("prompt").ok_or("invalid_request")?)?;
    let agent_id = parse_agent_id_field(draft.get("agentId").ok_or("invalid_request")?)?;

    let projects = load_projects(profile)?;
    let project_path = parse_project_path_field(
        draft.get("projectPath").ok_or("invalid_request")?,
        &projects,
    )?;
    let read_roots = match draft.get("readRoots") {
        None => Vec::new(),
        Some(v) => parse_read_roots_field(v)?,
    };
    let bot_id = match draft.get("botId") {
        None => None,
        Some(v) => parse_bot_id_field(v)?,
    };
    let inherit_bot_agent = match draft.get("inheritBotAgent") {
        None => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err("invalid_request"),
    };
    let schedule = parse_request_schedule(draft.get("schedule").ok_or("invalid_request")?)?;
    let scope = parse_scope_field(draft.get("scope").ok_or("invalid_request")?)?;
    let permission_mode = match draft.get("permissionMode") {
        None => None,
        Some(v) => parse_permission_mode_field(v)?,
    };
    let allow_subsessions = match draft.get("allowSubsessions") {
        None => false,
        Some(Value::Bool(b)) => *b,
        _ => return Err("invalid_request"),
    };
    let report_policy = match draft.get("reportPolicy") {
        None => "always".to_owned(),
        Some(v) => parse_report_policy_field(v)?,
    };
    let time_limit_minutes =
        parse_time_limit_field(draft.get("timeLimitMinutes").ok_or("invalid_request")?)?;
    let kept_run_sessions =
        parse_kept_run_sessions_field(draft.get("keptRunSessions").ok_or("invalid_request")?)?;
    let options = parse_options_field(draft.get("options"))?;

    validate_schedule(&schedule, now, tz)?;

    let agents = load_routine_agents(profile)?;
    if !agents.iter().any(|a| a.id == agent_id) {
        return Err("agent_unavailable");
    }

    let mut routines = load_routines_file(profile)?;
    let existing_ids: HashSet<&str> = routines.iter().map(|r| r.id.as_str()).collect();
    let mut id = new_routine_id()?;
    let mut attempts = 0usize;
    while existing_ids.contains(id.as_str()) {
        attempts += 1;
        if attempts > 16 {
            return Err("request_failed");
        }
        id = new_routine_id()?;
    }

    let final_name = derive_routine_name(&raw_name, &prompt);
    let mut raw = Map::new();
    raw.insert("id".into(), Value::String(id.clone()));
    raw.insert("name".into(), Value::String(final_name.clone()));
    raw.insert("prompt".into(), Value::String(prompt.clone()));
    raw.insert("agentId".into(), Value::String(agent_id.clone()));
    raw.insert(
        "projectPath".into(),
        project_path
            .as_ref()
            .map_or(Value::Null, |p| Value::String(p.clone())),
    );
    if !read_roots.is_empty() {
        raw.insert(
            "readRoots".into(),
            Value::Array(read_roots.iter().cloned().map(Value::String).collect()),
        );
    }
    if let Some(ref bid) = bot_id {
        raw.insert("botId".into(), Value::String(bid.clone()));
        if inherit_bot_agent {
            raw.insert("inheritBotAgent".into(), Value::Bool(true));
        }
    }
    raw.insert(
        "options".into(),
        Value::Array(options.iter().map(RoutineOption::to_value).collect()),
    );
    raw.insert(
        "trigger".into(),
        json!({ "kind": "schedule", "schedule": schedule_to_value(&schedule) }),
    );
    raw.insert("scope".into(), scope.to_value());
    if let Some(ref pm) = permission_mode {
        raw.insert("permissionMode".into(), Value::String(pm.clone()));
    }
    if allow_subsessions {
        raw.insert("allowSubsessions".into(), Value::Bool(true));
    }
    if report_policy != "always" {
        raw.insert("reportPolicy".into(), Value::String(report_policy.clone()));
    }
    raw.insert("timeLimitMinutes".into(), json!(time_limit_minutes));
    raw.insert("keptRunSessions".into(), json!(kept_run_sessions));
    raw.insert("enabled".into(), Value::Bool(true));
    raw.insert("createdAt".into(), json!(now));
    raw.insert("updatedAt".into(), json!(now));
    raw.insert("checkedThrough".into(), json!(now));

    let stored = StoredRoutine {
        raw,
        id: id.clone(),
        name: final_name,
        prompt,
        agent_id,
        project_path,
        read_roots,
        bot_id: bot_id.clone(),
        inherit_bot_agent: inherit_bot_agent && bot_id.is_some(),
        options_count: options.len(),
        schedule,
        scope,
        permission_mode,
        allow_subsessions,
        report_policy,
        time_limit_minutes,
        kept_run_sessions,
        keep_all_run_sessions: false,
        enabled: true,
        created_at: now,
        updated_at: now,
        checked_through: now,
        waiting: None,
    };

    routines.push(stored);

    // Pre-build the response snapshot before writing routines.json so any `needs_host`
    // condition (host timezone, active runs, SQLite errors) fails closed with zero writes.
    let snap =
        build_snapshot_with_loaded_opts(profile, &routines, &agents, &projects, now, tz, opts)?;
    let projected = snap
        .routines
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(id.as_str()))
        .cloned()
        .ok_or("request_failed")?;

    save_routines_file(profile, &routines)?;

    Ok((
        json!({
            "action": "create",
            "routine": projected,
            "refreshed": true,
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        vec![json!({
            "event": "changed",
            "routine": projected,
        })],
    ))
}

fn handle_update(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    handle_update_opts(profile, obj, now, tz, &SnapshotOpts::offline(), false)
        .map(|(r, e, _)| (r, e))
}

pub(super) fn handle_update_opts(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
    allow_trim_return: bool,
) -> Result<(Value, Vec<Value>, Option<usize>), &'static str> {
    check_allowed_keys(obj, UPDATE_KEYS)?;
    let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
    let changes = obj
        .get("changes")
        .and_then(Value::as_object)
        .ok_or("invalid_request")?;
    check_allowed_keys(changes, CHANGE_KEYS)?;
    if changes.is_empty() {
        return Err("invalid_request");
    }

    apply_routine_changes_opts(
        profile,
        "update",
        &routine_id,
        changes,
        now,
        tz,
        opts,
        allow_trim_return,
    )
}

fn handle_toggle(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    handle_toggle_opts(profile, obj, now, tz, &SnapshotOpts::offline())
}

pub(super) fn handle_toggle_opts(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, TOGGLE_KEYS)?;
    let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
    let enabled = obj
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or("invalid_request")?;
    let mut changes = Map::new();
    changes.insert("enabled".into(), Value::Bool(enabled));
    apply_routine_changes_opts(
        profile,
        "toggle",
        &routine_id,
        &changes,
        now,
        tz,
        opts,
        false,
    )
    .map(|(r, e, _)| (r, e))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_routine_changes_opts(
    profile: &Path,
    action_name: &'static str,
    routine_id: &str,
    changes: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
    allow_trim_return: bool,
) -> Result<(Value, Vec<Value>, Option<usize>), &'static str> {
    let mut routines = load_routines_file(profile)?;
    let Some(idx) = routines.iter().position(|r| r.id == routine_id) else {
        return Err("not_found");
    };

    let projects = load_projects(profile)?;
    let agents = load_routine_agents(profile)?;

    // Validate all change fields before mutating anything.
    let new_name = match changes.get("name") {
        None => None,
        Some(v) => Some(parse_routine_name_field(v)?),
    };
    let new_prompt = match changes.get("prompt") {
        None => None,
        Some(v) => Some(parse_prompt_field(v)?),
    };
    let new_agent_id = match changes.get("agentId") {
        None => None,
        Some(v) => {
            let aid = parse_agent_id_field(v)?;
            if !agents.iter().any(|a| a.id == aid) {
                return Err("agent_unavailable");
            }
            Some(aid)
        }
    };
    let new_project_path = match changes.get("projectPath") {
        None => None,
        Some(v) => Some(parse_project_path_field(v, &projects)?),
    };
    let new_read_roots = match changes.get("readRoots") {
        None => None,
        Some(v) => Some(parse_read_roots_field(v)?),
    };
    let new_bot_id = match changes.get("botId") {
        None => None,
        Some(v) => Some(parse_bot_id_field(v)?),
    };
    let new_inherit_bot = match changes.get("inheritBotAgent") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        _ => return Err("invalid_request"),
    };
    let new_schedule = match changes.get("schedule") {
        None => None,
        Some(v) => {
            let sched = parse_request_schedule(v)?;
            validate_schedule(&sched, now, tz)?;
            Some(sched)
        }
    };
    let new_scope = match changes.get("scope") {
        None => None,
        Some(v) => Some(parse_scope_field(v)?),
    };
    let new_perm_mode = match changes.get("permissionMode") {
        None => None,
        Some(v) => Some(parse_permission_mode_field(v)?),
    };
    let new_allow_sub = match changes.get("allowSubsessions") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        _ => return Err("invalid_request"),
    };
    let new_report_policy = match changes.get("reportPolicy") {
        None => None,
        Some(v) => Some(parse_report_policy_field(v)?),
    };
    let new_time_limit = match changes.get("timeLimitMinutes") {
        None => None,
        Some(v) => Some(parse_time_limit_field(v)?),
    };
    let new_kept_sessions = match changes.get("keptRunSessions") {
        None => None,
        Some(v) => Some(parse_kept_run_sessions_field(v)?),
    };
    let new_options = match changes.get("options") {
        None => None,
        Some(v) => Some(parse_options_field(Some(v))?),
    };
    let new_enabled = match changes.get("enabled") {
        None => None,
        Some(Value::Bool(b)) => Some(*b),
        _ => return Err("invalid_request"),
    };

    let prev = &routines[idx];
    let effective_enabled = new_enabled.unwrap_or(prev.enabled);
    let turned_on = new_enabled == Some(true) && !prev.enabled;
    let effective_schedule = new_schedule.as_ref().unwrap_or(&prev.schedule);
    if turned_on && matches!(effective_schedule, ParsedSchedule::Once { .. }) {
        validate_schedule(effective_schedule, now, tz)?;
    }

    // If lowering keptRunSessions would require deleting existing run sessions, delegate to Node
    // in offline mode, or report the new kept target to the connected-host caller for trimming.
    let mut trim_kept_target: Option<usize> = None;
    if let Some(new_kept) = new_kept_sessions {
        let keeps_fewer = prev.keep_all_run_sessions || new_kept < prev.kept_run_sessions;
        if keeps_fewer {
            if allow_trim_return {
                trim_kept_target = Some(new_kept.max(0) as usize);
            } else if count_existing_run_sessions(profile, routine_id)? > new_kept as usize {
                return Err(NEEDS_HOST);
            }
        }
    }

    // Apply edits onto a clone of the routine's raw JSON so untouched fields stay intact.
    let mut next = prev.clone();
    let owner_saved = changes.keys().any(|k| k != "enabled");
    if owner_saved {
        next.raw.remove("hold");
        next.raw.remove("startedOutside");
    }

    if let Some(ref p) = new_prompt {
        next.prompt = p.clone();
        next.raw.insert("prompt".into(), Value::String(p.clone()));
    }
    if let Some(ref n) = new_name {
        let derived = derive_routine_name(n, &next.prompt);
        next.name = derived.clone();
        next.raw.insert("name".into(), Value::String(derived));
    }
    if let Some(ref aid) = new_agent_id {
        next.agent_id = aid.clone();
        next.raw
            .insert("agentId".into(), Value::String(aid.clone()));
    }
    if let Some(ref pp) = new_project_path {
        next.project_path = pp.clone();
        next.raw.insert(
            "projectPath".into(),
            pp.as_ref()
                .map_or(Value::Null, |p| Value::String(p.clone())),
        );
    }
    if let Some(ref roots) = new_read_roots {
        next.read_roots = roots.clone();
        if roots.is_empty() {
            next.raw.remove("readRoots");
        } else {
            next.raw.insert(
                "readRoots".into(),
                Value::Array(roots.iter().cloned().map(Value::String).collect()),
            );
        }
    }
    if let Some(ref bid_opt) = new_bot_id {
        let prev_bot = next.bot_id.clone();
        match bid_opt {
            None => {
                next.bot_id = None;
                next.inherit_bot_agent = false;
                next.raw.remove("botId");
                next.raw.remove("inheritBotAgent");
            }
            Some(bid) => {
                next.bot_id = Some(bid.clone());
                next.raw.insert("botId".into(), Value::String(bid.clone()));
            }
        }
        if next.bot_id != prev_bot {
            next.raw.remove("deliverTo");
        }
    }
    if let Some(inherit) = new_inherit_bot {
        if inherit && next.bot_id.is_some() {
            next.inherit_bot_agent = true;
            next.raw.insert("inheritBotAgent".into(), Value::Bool(true));
        } else {
            next.inherit_bot_agent = false;
            next.raw.remove("inheritBotAgent");
        }
    }
    if let Some(ref opts) = new_options {
        next.options_count = opts.len();
        next.raw.insert(
            "options".into(),
            Value::Array(opts.iter().map(RoutineOption::to_value).collect()),
        );
    }
    if let Some(ref sched) = new_schedule {
        next.schedule = sched.clone();
        next.raw.insert(
            "trigger".into(),
            json!({ "kind": "schedule", "schedule": schedule_to_value(sched) }),
        );
    }
    if let Some(ref sc) = new_scope {
        next.scope = sc.clone();
        next.raw.insert("scope".into(), sc.to_value());
    }
    if let Some(ref pm_opt) = new_perm_mode {
        next.permission_mode = pm_opt.clone();
        match pm_opt {
            None => {
                next.raw.remove("permissionMode");
            }
            Some(pm) => {
                next.raw
                    .insert("permissionMode".into(), Value::String(pm.clone()));
            }
        }
    }
    if let Some(allow) = new_allow_sub {
        next.allow_subsessions = allow;
        if allow {
            next.raw
                .insert("allowSubsessions".into(), Value::Bool(true));
        } else {
            next.raw.remove("allowSubsessions");
        }
    }
    if let Some(ref policy) = new_report_policy {
        next.report_policy = policy.clone();
        if policy == "always" {
            next.raw.remove("reportPolicy");
        } else {
            next.raw
                .insert("reportPolicy".into(), Value::String(policy.clone()));
        }
    }
    if let Some(tl) = new_time_limit {
        next.time_limit_minutes = tl;
        next.raw.insert("timeLimitMinutes".into(), json!(tl));
    }
    if let Some(kept) = new_kept_sessions {
        next.kept_run_sessions = kept;
        next.keep_all_run_sessions = false;
        next.raw.insert("keptRunSessions".into(), json!(kept));
        next.raw.remove("keepAllRunSessions");
        next.raw.remove("waitingKeptRunSessions");
    }
    if let Some(en) = new_enabled {
        next.enabled = en;
        next.raw.insert("enabled".into(), Value::Bool(en));
    }

    if turned_on || new_schedule.is_some() {
        next.checked_through = now;
        next.raw.insert("checkedThrough".into(), json!(now));
    }
    if new_schedule.is_some() || !effective_enabled {
        next.raw.remove("waiting");
        next.waiting = None;
    }
    let revised = now.max(prev.updated_at.saturating_add(1));
    next.updated_at = revised;
    next.raw.insert("updatedAt".into(), json!(revised));

    routines[idx] = next;

    // Pre-build the response snapshot before writing routines.json so any `needs_host`
    // condition fails closed without mutating disk.
    let snap =
        build_snapshot_with_loaded_opts(profile, &routines, &agents, &projects, now, tz, opts)?;
    let projected = snap
        .routines
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(routine_id))
        .cloned()
        .ok_or("request_failed")?;

    save_routines_file(profile, &routines)?;

    Ok((
        json!({
            "action": action_name,
            "routine": projected,
            "refreshed": true,
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        vec![json!({
            "event": "changed",
            "routine": projected,
        })],
        trim_kept_target,
    ))
}

fn handle_delete(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, DELETE_KEYS)?;
    let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
    if obj.get("confirmed") != Some(&Value::Bool(true)) {
        return Err("invalid_request");
    }

    let mut routines = load_routines_file(profile)?;
    let Some(idx) = routines.iter().position(|r| r.id == routine_id) else {
        return Err("not_found");
    };

    // Delegate to Node if there is any active run or any existing run session to clean up.
    if has_active_runs_in_db(profile, Some(&routine_id))?
        || count_existing_run_sessions(profile, &routine_id)? > 0
    {
        return Err(NEEDS_HOST);
    }

    // Pre-build the post-delete snapshot before committing any SQLite or file writes so
    // any `needs_host` condition (host timezone, active runs on other routines, corrupt
    // state) fails closed with zero side effects.
    routines.remove(idx);
    let snap = build_snapshot(profile, &routines, now, tz)?;

    delete_routine_and_save(profile, &routine_id, &routines)?;
    Ok((
        json!({
            "action": "delete",
            "routineId": routine_id,
            "refreshed": true,
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        vec![json!({
            "event": "removed",
            "routineId": routine_id,
        })],
    ))
}

fn handle_run_now(
    profile: &Path,
    obj: &Map<String, Value>,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, RUN_NOW_KEYS)?;
    let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
    if let Some(c) = obj.get("confirmed")
        && c != &Value::Bool(true)
    {
        return Err("invalid_request");
    }
    let routines = load_routines_file(profile)?;
    if !routines.iter().any(|r| r.id == routine_id) {
        return Err("not_found");
    }
    // Starting an agent run requires the live Node host.
    Err(NEEDS_HOST)
}

fn handle_cancel_run(
    profile: &Path,
    obj: &Map<String, Value>,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, CANCEL_RUN_KEYS)?;
    let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
    let _run_id = parse_entry_id(obj.get("runId").ok_or("invalid_request")?)?;
    let routines = load_routines_file(profile)?;
    if !routines.iter().any(|r| r.id == routine_id) {
        return Err("not_found");
    }
    Err(NEEDS_HOST)
}

fn handle_mark_seen(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    handle_mark_seen_opts(profile, obj, now, tz, &SnapshotOpts::offline())
}

pub(super) fn handle_mark_seen_opts(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, MARK_SEEN_KEYS)?;
    let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
    let routines = load_routines_file(profile)?;
    if !routines.iter().any(|r| r.id == routine_id) {
        return Err("not_found");
    }

    let snap = mark_runs_seen_and_snapshot_opts(
        profile,
        &routines,
        &[routine_id.as_str()],
        now,
        tz,
        opts,
    )?;
    let notifications: Vec<Value> = snap
        .routines
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(routine_id.as_str()))
        .map(|r| vec![json!({ "event": "changed", "routine": r })])
        .unwrap_or_default();

    Ok((
        json!({
            "action": "markSeen",
            "routineId": routine_id,
            "refreshed": true,
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        notifications,
    ))
}

fn handle_mark_all_seen(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
) -> Result<(Value, Vec<Value>), &'static str> {
    handle_mark_all_seen_opts(profile, obj, now, tz, &SnapshotOpts::offline())
}

pub(super) fn handle_mark_all_seen_opts(
    profile: &Path,
    obj: &Map<String, Value>,
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, MARK_ALL_SEEN_KEYS)?;
    let arr = obj
        .get("routineIds")
        .and_then(Value::as_array)
        .ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > 200 {
        return Err("invalid_request");
    }
    let mut seen = HashSet::new();
    let mut routine_ids = Vec::with_capacity(arr.len());
    for item in arr {
        let id = parse_routine_id(item)?;
        if seen.insert(id.clone()) {
            routine_ids.push(id);
        }
    }

    let routines = load_routines_file(profile)?;
    let existing: HashSet<&str> = routines.iter().map(|r| r.id.as_str()).collect();
    for rid in &routine_ids {
        if !existing.contains(rid.as_str()) {
            return Err("not_found");
        }
    }

    let id_refs: Vec<&str> = routine_ids.iter().map(String::as_str).collect();
    let snap = mark_runs_seen_and_snapshot_opts(profile, &routines, &id_refs, now, tz, opts)?;
    let id_set: HashSet<&str> = routine_ids.iter().map(String::as_str).collect();
    let notifications: Vec<Value> = snap
        .routines
        .iter()
        .filter(|r| {
            r.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id_set.contains(id))
        })
        .map(|r| json!({ "event": "changed", "routine": r }))
        .collect();

    Ok((
        json!({
            "action": "markAllSeen",
            "routineIds": routine_ids,
            "refreshed": true,
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        notifications,
    ))
}

pub(super) fn handle_read_run_session(
    profile: &Path,
    obj: &Map<String, Value>,
) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, READ_RUN_SESSION_KEYS)?;
    let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
    let session_id = parse_safe_identifier(obj.get("sessionId").ok_or("invalid_request")?)?;

    let routines = load_routines_file(profile)?;
    if !routines.iter().any(|r| r.id == routine_id) {
        return Err("not_found");
    }

    let Some(conn) = open_threads_readonly(profile)? else {
        return Err("not_found");
    };
    if !sqlite_table_exists(&conn, "routine_runs")? {
        return Err("not_found");
    }
    let owns_session: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM routine_runs WHERE routine_id = ?1 AND session_id = ?2 LIMIT 1",
            params![routine_id, session_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| NEEDS_HOST)?;
    if owns_session.is_none() {
        return Err("not_found");
    }

    let sessions = SessionsIndex::load(profile)?;
    let rec = sessions.by_id.get(&session_id);
    let title = rec
        .and_then(|r| r.title.as_deref())
        .and_then(|t| safe_one_line(t, MAX_DISPLAY_CHARS))
        .unwrap_or_default();
    let archived = rec.is_some_and(|r| r.archived);

    let (total_entries, entries) = read_run_session_entries(&conn, &session_id, rec)?;

    Ok((
        json!({
            "action": "readRunSession",
            "routineId": routine_id,
            "sessionId": session_id,
            "title": title,
            "status": "ready",
            "archived": archived,
            "totalEntries": total_entries,
            "entries": entries,
        }),
        Vec::new(),
    ))
}

fn handle_answer_change(obj: &Map<String, Value>) -> Result<(Value, Vec<Value>), &'static str> {
    check_allowed_keys(obj, ANSWER_CHANGE_KEYS)?;
    let _session_id = parse_safe_identifier(obj.get("sessionId").ok_or("invalid_request")?)?;
    let _entry_id = parse_entry_id(obj.get("entryId").ok_or("invalid_request")?)?;
    let decision = obj
        .get("decision")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if decision != "confirm" && decision != "decline" {
        return Err("invalid_request");
    }
    Err(NEEDS_HOST)
}

// ---------------------------------------------------------------------------
// Snapshot & projection builders
// ---------------------------------------------------------------------------

pub(super) fn post_commit_err(err: &'static str) -> &'static str {
    // Once a write has committed locally, never return `needs_host` or the broker
    // would start the sidecar and replay the mutation a second time.
    if err == NEEDS_HOST {
        "request_failed"
    } else {
        err
    }
}

fn build_snapshot(
    profile: &Path,
    routines: &[StoredRoutine],
    now: i64,
    tz: &TzResolver,
) -> Result<SnapshotData, &'static str> {
    build_snapshot_opts(profile, routines, now, tz, &SnapshotOpts::offline())
}

pub(super) fn build_snapshot_opts(
    profile: &Path,
    routines: &[StoredRoutine],
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
) -> Result<SnapshotData, &'static str> {
    let agents = load_routine_agents(profile)?;
    let projects = load_projects(profile)?;
    build_snapshot_with_loaded_opts(profile, routines, &agents, &projects, now, tz, opts)
}

pub(super) fn build_snapshot_with_loaded_opts(
    profile: &Path,
    routines: &[StoredRoutine],
    agents: &[WireAgent],
    projects: &[WireProject],
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
) -> Result<SnapshotData, &'static str> {
    let _ = detect_host_time_zone(tz)?;
    let threads = open_threads_readonly(profile)?;
    build_snapshot_from_conn_opts(threads.as_ref(), routines, agents, projects, now, tz, opts)
}

pub(super) fn build_snapshot_from_conn_opts(
    threads: Option<&Connection>,
    routines: &[StoredRoutine],
    agents: &[WireAgent],
    projects: &[WireProject],
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
) -> Result<SnapshotData, &'static str> {
    let time_zone = detect_host_time_zone(tz)?;
    let has_runs_table = match threads {
        Some(conn) => sqlite_table_exists(conn, "routine_runs")?,
        None => false,
    };
    // In offline mode, active routine runs require Node reconciliation; fail closed.
    if !opts.allow_active_runs
        && let Some(conn) = threads
        && has_runs_table
        && has_active_runs_in_conn(conn, None)?
    {
        return Err(NEEDS_HOST);
    }

    let project_names: HashMap<&str, &str> = projects
        .iter()
        .map(|p| (p.path.as_str(), p.name.as_str()))
        .collect();

    let mut ordered: Vec<&StoredRoutine> = routines.iter().collect();
    ordered.sort_by_key(|r| r.created_at);

    let mut projected = Vec::with_capacity(ordered.len());
    for routine in ordered {
        let stats = if let Some(conn) = threads
            && has_runs_table
        {
            query_run_stats(conn, &routine.id)?
        } else {
            RunStats::default()
        };
        let pause = if routine.enabled {
            opts.pauses.and_then(|pauses| {
                let model_opt = opts.model_options.and_then(|m| m.get(&routine.agent_id));
                let raw_opts = routine
                    .raw
                    .get("options")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice);
                let model = resolve_routine_model(raw_opts, model_opt);
                pauses.get(&(routine.agent_id.clone(), model))
            })
        } else {
            None
        };
        projected.push(project_routine_with_pause(
            routine,
            &stats,
            &project_names,
            pause,
            now,
            tz,
        )?);
    }

    Ok(SnapshotData {
        routines: projected,
        time_zone,
        agents: agents.iter().map(WireAgent::to_value).collect(),
        projects: projects.iter().map(WireProject::to_value).collect(),
    })
}

pub(super) fn project_routine_with_pause(
    r: &StoredRoutine,
    stats: &RunStats,
    project_names: &HashMap<&str, &str>,
    pause: Option<&LimitPause>,
    now: i64,
    tz: &TzResolver,
) -> Result<Value, &'static str> {
    let last_run = stats
        .last
        .as_ref()
        .and_then(|raw| project_run(raw, None))
        .filter(|run| run.get("routineId").and_then(Value::as_str) == Some(r.id.as_str()));
    let active_run = stats
        .active
        .as_ref()
        .and_then(|raw| project_run(raw, None))
        .filter(|run| run.get("routineId").and_then(Value::as_str) == Some(r.id.as_str()));

    let active_pause = if r.enabled { pause } else { None };
    let next_run_at = if r.enabled && active_pause.is_none() {
        next_run_after(&r.schedule, r.checked_through.max(now), tz)?
    } else {
        None
    };

    let state = if !r.enabled {
        let done = matches!(r.schedule, ParsedSchedule::Once { .. })
            && last_run
                .as_ref()
                .and_then(|run| run.get("endedAt"))
                .is_some_and(|v| !v.is_null())
            && next_run_after(&r.schedule, r.checked_through, tz)?.is_none();
        if done { "done" } else { "off" }
    } else if active_pause.is_some() {
        "paused"
    } else {
        "on"
    };

    let project_name = r.project_path.as_deref().map(|p| {
        project_names
            .get(p)
            .copied()
            .map(str::to_owned)
            .or_else(|| {
                Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| safe_one_line(n, MAX_DISPLAY_CHARS))
            })
            .unwrap_or_else(|| "Project".to_owned())
    });

    let safe_name = safe_one_line(&r.name, ROUTINE_NAME_CHARS).unwrap_or_default();
    let safe_prompt = if r.prompt.contains('\0') {
        String::new()
    } else {
        cut_text(&r.prompt, PROMPT_CHARS)
    };
    let safe_roots: Vec<String> = r
        .read_roots
        .iter()
        .filter(|item| !has_control_chars(item))
        .map(|item| item.trim())
        .filter(|item| !item.is_empty() && utf16_len(item) <= ROUTINE_PATH_CHARS)
        .take(ROUTINE_READ_ROOTS_LIMIT)
        .map(str::to_owned)
        .collect();

    Ok(json!({
        "id": r.id,
        "name": safe_name,
        "prompt": safe_prompt,
        "agentId": r.agent_id,
        "projectPath": r.project_path,
        "projectName": project_name,
        "enabled": r.enabled,
        "state": state,
        "schedule": schedule_to_value(&r.schedule),
        "scope": r.scope.to_value(),
        "allowSubsessions": r.allow_subsessions,
        "reportPolicy": r.report_policy,
        "timeLimitMinutes": r.time_limit_minutes,
        "keptRunSessions": r.kept_run_sessions,
        "nextRunAt": next_run_at,
        "pause": active_pause.map_or(Value::Null, pause_view),
        "activeRun": active_run,
        "lastRun": last_run,
        "unseen": {
            "failed": stats.unseen_failed.max(0),
            "ended": stats.unseen_ended.max(0),
        },
        "runs": stats.runs.max(0),
        "sessions": stats.sessions.max(0),
        "createdAt": r.created_at,
        "updatedAt": r.updated_at,
        "botId": r.bot_id,
        "inheritBotAgent": r.inherit_bot_agent && r.bot_id.is_some(),
        "readRoots": safe_roots,
        "readRootsCount": safe_roots.len(),
        "permissionMode": r.permission_mode,
        "optionsCount": r.options_count,
    }))
}

pub(super) fn project_run(raw: &Value, sessions: Option<&SessionsIndex>) -> Option<Value> {
    let obj = raw.as_object()?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && utf16_len(s) <= MAX_ID_CHARS && !has_control_chars(s))?;
    let routine_id = obj
        .get("routineId")
        .and_then(Value::as_str)
        .filter(|s| is_routine_id(s))?;
    let trigger = obj.get("trigger").and_then(Value::as_str)?;
    if !matches!(trigger, "schedule" | "catch-up" | "manual") {
        return None;
    }
    let status = obj.get("status").and_then(Value::as_str)?;
    if !matches!(
        status,
        "queued"
            | "starting"
            | "running"
            | "waiting"
            | "succeeded"
            | "failed"
            | "timed_out"
            | "cancelled"
            | "interrupted"
            | "skipped"
    ) {
        return None;
    }

    let reason = obj.get("reason").and_then(Value::as_str).filter(|r| {
        matches!(
            *r,
            "overlap" | "plan_limit" | "bot_limit" | "bot_unavailable"
        )
    });
    let session_id = obj
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && utf16_len(s) <= MAX_ID_CHARS && !has_control_chars(s));
    let (session_title, session_archived) = match (session_id, sessions) {
        (Some(sid), Some(idx)) => match idx.by_id.get(sid) {
            Some(rec) => (
                rec.title
                    .as_deref()
                    .and_then(|t| safe_one_line(t, MAX_DISPLAY_CHARS)),
                rec.archived,
            ),
            None => (None, false),
        },
        _ => (None, false),
    };
    let stop_reason = obj.get("stopReason").and_then(Value::as_str).filter(|r| {
        matches!(
            *r,
            "end_turn" | "max_tokens" | "max_turn_requests" | "refusal" | "cancelled" | "error"
        )
    });
    let summary = obj
        .get("output")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(markdown_first_line)
        .and_then(|line| safe_one_line(&line, MAX_SUMMARY_CHARS));
    let count = json_safe_nonneg_i64(obj.get("count")).unwrap_or(0).max(1);
    let working_ms = json_safe_nonneg_i64(obj.get("workingMs")).unwrap_or(0);
    let changed_files_count = obj
        .get("changedFiles")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let has_error = obj.get("error").is_some_and(|v| !v.is_null());
    let seen = obj.get("seen").and_then(Value::as_bool) == Some(true);

    Some(json!({
        "id": id,
        "routineId": routine_id,
        "trigger": trigger,
        "scheduledFor": json_safe_nonneg_i64(obj.get("scheduledFor")),
        "count": count,
        "status": status,
        "reason": reason,
        "sessionId": session_id,
        "sessionTitle": session_title,
        "sessionArchived": session_archived,
        "startedAt": json_safe_nonneg_i64(obj.get("startedAt")),
        "endedAt": json_safe_nonneg_i64(obj.get("endedAt")),
        "workingMs": working_ms,
        "stopReason": stop_reason,
        "hasError": has_error,
        "summary": summary,
        "changedFilesCount": changed_files_count,
        "seen": seen,
    }))
}

// ---------------------------------------------------------------------------
// Storage loaders & SQLite queries
// ---------------------------------------------------------------------------

pub(super) fn load_routines_file(profile: &Path) -> Result<Vec<StoredRoutine>, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "routines.json"], MAX_JSON_BYTES)? else {
        return Ok(Vec::new());
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(NEEDS_HOST)?;
    if !(1..=ROUTINES_VERSION).contains(&version) {
        return Err(NEEDS_HOST);
    }
    let arr = obj
        .get("routines")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;

    let mut out = Vec::with_capacity(arr.len());
    for raw_item in arr {
        out.push(parse_stored_routine(raw_item).ok_or(NEEDS_HOST)?);
    }
    Ok(out)
}

pub(super) fn save_routines_file(
    profile: &Path,
    routines: &[StoredRoutine],
) -> Result<(), &'static str> {
    let payload = json!({
        "version": ROUTINES_VERSION,
        "routines": routines
            .iter()
            .map(|r| Value::Object(r.raw.clone()))
            .collect::<Vec<_>>(),
    });
    write_json_atomic(profile, &["state", "routines.json"], &payload)
}

fn parse_stored_routine(raw_val: &Value) -> Option<StoredRoutine> {
    let raw = raw_val.as_object()?;
    let id = raw.get("id").and_then(Value::as_str)?.to_owned();
    if !is_routine_id(&id) {
        return None;
    }
    let name = raw.get("name").and_then(Value::as_str)?.to_owned();
    if utf16_len(&name) > ROUTINE_NAME_CHARS {
        return None;
    }
    let prompt = raw.get("prompt").and_then(Value::as_str)?.to_owned();
    if prompt.is_empty() || utf16_len(&prompt) > PROMPT_CHARS {
        return None;
    }
    let agent_id = raw.get("agentId").and_then(Value::as_str)?.to_owned();
    if !is_valid_agent_id(&agent_id) {
        return None;
    }
    let project_path = match raw.get("projectPath") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return None,
    };
    let options = raw.get("options").and_then(Value::as_array)?;
    if options.len() > ROUTINE_OPTION_LIMIT {
        return None;
    }
    for opt in options {
        let opt_obj = opt.as_object()?;
        let oid = opt_obj.get("id").and_then(Value::as_str)?;
        if oid.is_empty() || utf16_len(oid) > ROUTINE_OPTION_CHARS {
            return None;
        }
        match opt_obj.get("value") {
            Some(Value::Bool(_)) => {}
            Some(Value::String(s)) if utf16_len(s) <= ROUTINE_OPTION_CHARS => {}
            _ => return None,
        }
    }

    let trigger = raw.get("trigger").and_then(Value::as_object)?;
    if trigger.get("kind").and_then(Value::as_str) != Some("schedule") {
        return None;
    }
    let schedule = parse_stored_schedule(trigger.get("schedule")?).ok()?;
    let scope = parse_scope_field(raw.get("scope")?).ok()?;

    let time_limit_minutes = raw.get("timeLimitMinutes").and_then(Value::as_i64)?;
    if !TIME_LIMITS.contains(&time_limit_minutes) {
        return None;
    }
    let kept_run_sessions = match raw.get("keptRunSessions") {
        None => DEFAULT_KEPT_RUN_SESSIONS,
        Some(v) => v.as_i64().filter(|n| KEPT_RUN_SESSIONS.contains(n))?,
    };
    let keep_all_run_sessions = raw.get("keepAllRunSessions") == Some(&Value::Bool(true));

    let permission_mode = match raw.get("permissionMode") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if is_workflow_permission_mode(s) => Some(s.clone()),
        _ => return None,
    };
    let allow_subsessions = match raw.get("allowSubsessions") {
        None => false,
        Some(Value::Bool(b)) => *b,
        _ => return None,
    };
    let report_policy = match raw.get("reportPolicy") {
        None => "always".to_owned(),
        Some(Value::String(s)) if matches!(s.as_str(), "always" | "on_error" | "never") => {
            s.clone()
        }
        _ => return None,
    };

    let read_roots = match raw.get("readRoots") {
        None => Vec::new(),
        Some(Value::Array(arr)) => {
            if arr.len() > ROUTINE_READ_ROOTS_LIMIT {
                return None;
            }
            let mut roots = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str()?;
                if s.is_empty() || utf16_len(s) > ROUTINE_PATH_CHARS || s.contains('\0') {
                    return None;
                }
                roots.push(s.to_owned());
            }
            roots
        }
        _ => return None,
    };

    let bot_id = raw
        .get("botId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let inherit_bot_agent = match raw.get("inheritBotAgent") {
        None => false,
        Some(Value::Bool(b)) => *b && bot_id.is_some(),
        _ => return None,
    };

    let enabled = raw.get("enabled").and_then(Value::as_bool)?;
    let created_at = json_finite_i64(raw.get("createdAt")).filter(|&t| t >= 0)?;
    let updated_at = json_finite_i64(raw.get("updatedAt")).filter(|&t| t >= 0)?;
    let checked_through = json_finite_i64(raw.get("checkedThrough")).filter(|&t| t >= 0)?;
    let waiting = raw.get("waiting").and_then(Value::as_object).and_then(|w| {
        let reason = w.get("for").and_then(Value::as_str)?;
        if !matches!(
            reason,
            "plan_limit" | "overlap" | "bot_slots" | "bot_daily" | "storage"
        ) {
            return None;
        }
        let at = json_finite_i64(w.get("at")).filter(|&t| t >= 0)?;
        Some((reason.to_owned(), at))
    });

    Some(StoredRoutine {
        raw: raw.clone(),
        id,
        name,
        prompt,
        agent_id,
        project_path,
        read_roots,
        bot_id,
        inherit_bot_agent,
        options_count: options.len(),
        schedule,
        scope,
        permission_mode,
        allow_subsessions,
        report_policy,
        time_limit_minutes,
        kept_run_sessions,
        keep_all_run_sessions,
        enabled,
        created_at,
        updated_at,
        checked_through,
        waiting,
    })
}

pub(super) fn load_projects(profile: &Path) -> Result<Vec<WireProject>, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "projects.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(Vec::new());
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(NEEDS_HOST)?;
    if !(1..=PROJECTS_VERSION).contains(&version) {
        return Err(NEEDS_HOST);
    }
    let arr = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(rec) = item.as_object() else {
            return Err(NEEDS_HOST);
        };
        if rec.get("archivedAt").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(p) = rec.get("path").and_then(Value::as_str) else {
            return Err(NEEDS_HOST);
        };
        if p.is_empty() || has_control_chars(p) {
            return Err(NEEDS_HOST);
        }
        let name = rec
            .get("name")
            .and_then(Value::as_str)
            .and_then(|s| safe_one_line(s, MAX_DISPLAY_CHARS))
            .or_else(|| {
                Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|s| safe_one_line(s, MAX_DISPLAY_CHARS))
            })
            .unwrap_or_else(|| "Project".to_owned());
        let missing = !fs::metadata(p).is_ok_and(|m| m.is_dir());
        out.push(WireProject {
            path: p.to_owned(),
            name,
            missing,
        });
    }
    Ok(out)
}

pub(super) fn load_routine_agents(profile: &Path) -> Result<Vec<WireAgent>, &'static str> {
    let (raw, settings) = crate::desktop::settings::load_settings(profile, false, None)?;
    let mut input = raw.clone();
    if !input.get("agents").is_some_and(Value::is_object) {
        let mut entries = json!({"codex":{"enabled":true},"antigravity":{"enabled":true}});
        if let Some(ids) = input.get("detected").and_then(Value::as_array) {
            for id in ids.iter().filter_map(Value::as_str) {
                entries[id] = json!({"enabled":true});
            }
        }
        if let Some(overrides) = input.get("agentOverrides").and_then(Value::as_object) {
            for (id, entry) in overrides {
                if let Some(fields) = entry.as_object() {
                    for (key, value) in fields {
                        entries[id][key] = value.clone();
                    }
                }
            }
        }
        if let Some(binaries) = input.get("agentBinaries").and_then(Value::as_object) {
            for (id, path) in binaries {
                entries[id]["binaryPath"] = path.clone();
            }
        }
        input["agents"] = entries;
    }
    if let Some(general) = settings.get("general") {
        input["general"] = general.clone();
    }

    let frame = crate::desktop::agents::agents(profile, &input)?;
    let Some(arr) = frame.get("agents").and_then(Value::as_array) else {
        return Err(NEEDS_HOST);
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_agent_id(id) {
            continue;
        }
        let harness = harness_of(id);
        if harness == "external" || harness == "fake-agent" {
            continue;
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .and_then(|s| safe_one_line(s, MAX_DISPLAY_CHARS))
            .unwrap_or_else(|| id.to_owned());
        let state = match obj.get("state").and_then(Value::as_str) {
            Some("ready" | "available") => "available",
            Some("unchecked") => "unchecked",
            Some("not_installed" | "missing") => "missing",
            Some("auth_required") => "auth_required",
            _ => "unavailable",
        };
        out.push(WireAgent {
            id: id.to_owned(),
            name,
            harness_id: harness.to_owned(),
            state: state.to_owned(),
        });
    }
    Ok(out)
}

pub(super) fn has_active_runs_in_conn(
    conn: &Connection,
    routine_id: Option<&str>,
) -> Result<bool, &'static str> {
    if !sqlite_table_exists(conn, "routine_runs")? {
        return Ok(false);
    }
    let found = match routine_id {
        Some(rid) => {
            let mut stmt = conn
                .prepare(
                    "SELECT 1 FROM routine_runs \
                     WHERE routine_id = ?1 AND status IN ('queued', 'starting', 'running', 'waiting') LIMIT 1",
                )
                .map_err(|_| NEEDS_HOST)?;
            stmt.exists([rid]).map_err(|_| NEEDS_HOST)?
        }
        None => {
            let mut stmt = conn
                .prepare(
                    "SELECT 1 FROM routine_runs \
                     WHERE status IN ('queued', 'starting', 'running', 'waiting') LIMIT 1",
                )
                .map_err(|_| NEEDS_HOST)?;
            stmt.exists([]).map_err(|_| NEEDS_HOST)?
        }
    };
    Ok(found)
}

fn has_active_runs_in_db(profile: &Path, routine_id: Option<&str>) -> Result<bool, &'static str> {
    let Some(conn) = open_threads_readonly(profile)? else {
        return Ok(false);
    };
    has_active_runs_in_conn(&conn, routine_id)
}

fn count_existing_run_sessions(profile: &Path, routine_id: &str) -> Result<usize, &'static str> {
    let Some(conn) = open_threads_readonly(profile)? else {
        return Ok(0);
    };
    if !sqlite_table_exists(&conn, "routine_runs")? {
        return Ok(0);
    }
    let sessions = SessionsIndex::load(profile)?;
    let mut stmt = conn
        .prepare(
            "SELECT session_id FROM routine_runs WHERE routine_id = ?1 AND session_id IS NOT NULL",
        )
        .map_err(|_| NEEDS_HOST)?;
    let rows = stmt
        .query_map([routine_id], |row| row.get::<_, String>(0))
        .map_err(|_| NEEDS_HOST)?;
    let mut count = 0usize;
    for row in rows {
        let sid = row.map_err(|_| NEEDS_HOST)?;
        if !sessions.file_exists || sessions.by_id.contains_key(&sid) {
            count += 1;
        }
    }
    Ok(count)
}

pub(super) fn query_run_stats(
    conn: &Connection,
    routine_id: &str,
) -> Result<RunStats, &'static str> {
    let runs: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM routine_runs WHERE routine_id = ?1",
            [routine_id],
            |row| row.get(0),
        )
        .map_err(|_| NEEDS_HOST)?;
    let sessions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM routine_runs WHERE routine_id = ?1 AND session_id IS NOT NULL",
            [routine_id],
            |row| row.get(0),
        )
        .map_err(|_| NEEDS_HOST)?;
    let unseen_failed: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM routine_runs \
             WHERE routine_id = ?1 AND status IN ('failed', 'timed_out') AND json_extract(json, '$.seen') = 0",
            [routine_id],
            |row| row.get(0),
        )
        .map_err(|_| NEEDS_HOST)?;
    let unseen_ended: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM routine_runs \
             WHERE routine_id = ?1 AND status IN ('succeeded', 'failed', 'timed_out', 'cancelled', 'interrupted') \
             AND json_extract(json, '$.seen') = 0",
            [routine_id],
            |row| row.get(0),
        )
        .map_err(|_| NEEDS_HOST)?;
    let last: Option<String> = conn
        .query_row(
            "SELECT json FROM routine_runs WHERE routine_id = ?1 ORDER BY seq DESC LIMIT 1",
            [routine_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| NEEDS_HOST)?;
    let active: Option<String> = conn
        .query_row(
            "SELECT json FROM routine_runs \
             WHERE routine_id = ?1 AND status IN ('queued', 'starting', 'running', 'waiting') \
             ORDER BY seq DESC LIMIT 1",
            [routine_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| NEEDS_HOST)?;

    Ok(RunStats {
        runs,
        sessions,
        unseen_failed,
        unseen_ended,
        last: last.and_then(|s| serde_json::from_str(&s).ok()),
        active: active.and_then(|s| serde_json::from_str(&s).ok()),
    })
}

fn read_runs_page(
    profile: &Path,
    routine_id: &str,
    before: Option<i64>,
    sessions: &SessionsIndex,
) -> Result<(Vec<Value>, Option<i64>), &'static str> {
    let Some(conn) = open_threads_readonly(profile)? else {
        return Ok((Vec::new(), None));
    };
    if !sqlite_table_exists(&conn, "routine_runs")? {
        return Ok((Vec::new(), None));
    }
    let upper = before.unwrap_or(i64::MAX);
    let mut stmt = conn
        .prepare(
            "SELECT seq, json FROM routine_runs \
             WHERE routine_id = ?1 AND seq < ?2 ORDER BY seq DESC LIMIT ?3",
        )
        .map_err(|_| NEEDS_HOST)?;
    let rows = stmt
        .query_map(params![routine_id, upper, RUNS_PAGE_LIMIT + 1], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| NEEDS_HOST)?;

    let mut collected = Vec::new();
    for row in rows {
        collected.push(row.map_err(|_| NEEDS_HOST)?);
    }

    let has_more = collected.len() > RUNS_PAGE_LIMIT as usize;
    let shown = if has_more {
        &collected[..RUNS_PAGE_LIMIT as usize]
    } else {
        &collected[..]
    };
    let older = if has_more {
        shown.last().map(|(seq, _)| *seq)
    } else {
        None
    };

    let mut runs = Vec::with_capacity(shown.len());
    for (_, json_str) in shown {
        let Ok(parsed) = serde_json::from_str::<Value>(json_str) else {
            continue;
        };
        if let Some(projected) = project_run(&parsed, Some(sessions))
            && projected.get("routineId").and_then(Value::as_str) == Some(routine_id)
        {
            runs.push(projected);
        }
    }
    Ok((runs, older))
}

pub(super) fn mark_runs_seen_and_snapshot_opts(
    profile: &Path,
    routines: &[StoredRoutine],
    routine_ids: &[&str],
    now: i64,
    tz: &TzResolver,
    opts: &SnapshotOpts<'_>,
) -> Result<SnapshotData, &'static str> {
    // Validate all read-only prerequisites before opening threads.db read-write.
    let agents = load_routine_agents(profile)?;
    let projects = load_projects(profile)?;
    let _ = detect_host_time_zone(tz)?;

    let Some(mut conn) = open_threads_readwrite(profile)? else {
        return build_snapshot_from_conn_opts(None, routines, &agents, &projects, now, tz, opts);
    };
    if !sqlite_table_exists(&conn, "routine_runs")? {
        return build_snapshot_from_conn_opts(
            Some(&conn),
            routines,
            &agents,
            &projects,
            now,
            tz,
            opts,
        );
    }

    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| NEEDS_HOST)?;
    if !opts.allow_active_runs && has_active_runs_in_conn(&tx, None)? {
        return Err(NEEDS_HOST);
    }

    let mut to_update: Vec<(String, String)> = Vec::new();
    {
        let mut select_stmt = tx
            .prepare(
                "SELECT run_id, json FROM routine_runs \
                 WHERE routine_id = ?1 AND json_extract(json, '$.seen') = 0 \
                 AND status IN ('succeeded', 'failed', 'timed_out', 'cancelled', 'interrupted')",
            )
            .map_err(|_| NEEDS_HOST)?;
        for &rid in routine_ids {
            let rows = select_stmt
                .query_map([rid], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| NEEDS_HOST)?;
            for row in rows {
                let (run_id, raw_json) = row.map_err(|_| NEEDS_HOST)?;
                let Ok(mut val) = serde_json::from_str::<Value>(&raw_json) else {
                    continue;
                };
                if let Some(obj) = val.as_object_mut()
                    && obj.get("seen") != Some(&Value::Bool(true))
                {
                    obj.insert("seen".into(), Value::Bool(true));
                    let updated = serde_json::to_string(&val).map_err(|_| "request_failed")?;
                    to_update.push((run_id, updated));
                }
            }
        }
    }

    let updated_any = !to_update.is_empty();
    if updated_any {
        let mut update_stmt = tx
            .prepare("UPDATE routine_runs SET json = ?1 WHERE run_id = ?2")
            .map_err(|_| NEEDS_HOST)?;
        for (run_id, updated) in to_update {
            update_stmt
                .execute(params![updated, run_id])
                .map_err(|_| "request_failed")?;
        }
    }

    // Build the post-update snapshot inside the transaction before committing so any
    // `needs_host` error rolls back SQLite writes cleanly with zero side effects.
    let snap =
        build_snapshot_from_conn_opts(Some(&tx), routines, &agents, &projects, now, tz, opts)?;
    if updated_any {
        tx.commit().map_err(|_| post_commit_err(NEEDS_HOST))?;
    }
    Ok(snap)
}

pub(super) fn delete_routine_and_save(
    profile: &Path,
    routine_id: &str,
    routines: &[StoredRoutine],
) -> Result<(), &'static str> {
    let Some(mut conn) = open_threads_readwrite(profile)? else {
        return save_routines_file(profile, routines);
    };
    if !sqlite_table_exists(&conn, "routine_runs")? {
        return save_routines_file(profile, routines);
    }
    let has_rows: bool = conn
        .prepare("SELECT 1 FROM routine_runs WHERE routine_id = ?1 LIMIT 1")
        .map_err(|_| NEEDS_HOST)?
        .exists([routine_id])
        .map_err(|_| NEEDS_HOST)?;
    if !has_rows {
        return save_routines_file(profile, routines);
    }

    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| NEEDS_HOST)?;
    if has_active_runs_in_conn(&tx, None)? {
        return Err(NEEDS_HOST);
    }
    tx.execute(
        "DELETE FROM routine_runs WHERE routine_id = ?1",
        [routine_id],
    )
    .map_err(|_| "request_failed")?;
    // Persist routines.json before committing the SQLite transaction so any pre-write
    // error (including `needs_host`) rolls back SQLite cleanly.
    save_routines_file(profile, routines)?;
    // Once routines.json is persisted on disk, never return `needs_host`.
    tx.commit().map_err(|_| post_commit_err(NEEDS_HOST))?;
    Ok(())
}

fn read_run_session_entries(
    conn: &Connection,
    session_id: &str,
    rec: Option<&super::storage::SessionRecordInfo>,
) -> Result<(usize, Vec<Value>), &'static str> {
    if !sqlite_table_exists(conn, "threads")? || !sqlite_table_exists(conn, "entries")? {
        return Ok((0, Vec::new()));
    }
    let head: Option<(String, String)> = conn
        .query_row(
            "SELECT agent_id, acp_session_id FROM threads WHERE session_id = ?1",
            [session_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|_| NEEDS_HOST)?;
    let Some((agent_id, acp_session_id)) = head else {
        return Ok((0, Vec::new()));
    };
    if let Some(info) = rec
        && (info.agent_id.as_deref() != Some(agent_id.as_str())
            || info.acp_session_id.as_deref() != Some(acp_session_id.as_str()))
    {
        return Err(NEEDS_HOST);
    }

    let total: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entries WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .map_err(|_| NEEDS_HOST)?;

    let has_zstd = sqlite_column_exists(conn, "entries", "json_zstd")?;
    let sql = if has_zstd {
        "SELECT json, json_zstd FROM entries WHERE session_id = ?1 ORDER BY pos DESC LIMIT 60"
    } else {
        "SELECT json FROM entries WHERE session_id = ?1 ORDER BY pos DESC LIMIT 60"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| NEEDS_HOST)?;
    let mut rows = stmt.query([session_id]).map_err(|_| NEEDS_HOST)?;
    let mut raw_entries = Vec::new();
    while let Some(row) = rows.next().map_err(|_| NEEDS_HOST)? {
        let raw = super::super::entries::read_column(row, 0, has_zstd)?;
        if let Some(parsed) = decode_entry_json(&raw)? {
            raw_entries.push(parsed);
        }
    }
    raw_entries.reverse();

    let mut projected = Vec::with_capacity(raw_entries.len());
    for item in raw_entries {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
            continue;
        };
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && utf16_len(s) <= MAX_ID_CHARS && !has_control_chars(s))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("e-{}", projected.len()));
        let at = json_safe_nonneg_i64(obj.get("at"));

        match kind {
            "user" => {
                if let Some(content) = obj.get("content").and_then(Value::as_array) {
                    let mut parts = Vec::new();
                    for part in content {
                        if let Some(pobj) = part.as_object()
                            && pobj.get("type").and_then(Value::as_str) == Some("text")
                            && let Some(t) = pobj.get("text").and_then(Value::as_str)
                        {
                            let stripped = t.replace('\0', "");
                            let cleaned = trim_js(&stripped);
                            let cut = cut_text(cleaned, 2_000);
                            if !cut.is_empty() {
                                parts.push(cut);
                            }
                        }
                    }
                    let text = parts.join("\n");
                    let trimmed = trim_js(&text);
                    if !trimmed.is_empty() {
                        let role = if obj.get("kettu") == Some(&Value::Bool(true)) {
                            "kettu"
                        } else {
                            "user"
                        };
                        projected
                            .push(json!({ "id": id, "role": role, "text": trimmed, "at": at }));
                    }
                }
            }
            "agent" => {
                if let Some(md) = obj.get("markdown").and_then(Value::as_str) {
                    let stripped = md.replace('\0', "");
                    let cleaned = trim_js(&stripped);
                    let text = cut_text(cleaned, 2_000);
                    if !text.is_empty() {
                        projected
                            .push(json!({ "id": id, "role": "assistant", "text": text, "at": at }));
                    }
                }
            }
            "thought" => {
                if let Some(md) = obj.get("markdown").and_then(Value::as_str) {
                    let stripped = md.replace('\0', "");
                    let cleaned = trim_js(&stripped);
                    let text = cut_text(cleaned, 600);
                    if !text.is_empty() {
                        projected
                            .push(json!({ "id": id, "role": "thought", "text": text, "at": at }));
                    }
                }
            }
            "tool" => {
                let name = obj
                    .get("title")
                    .and_then(Value::as_str)
                    .and_then(|s| safe_one_line(s, 120))
                    .or_else(|| {
                        obj.get("name")
                            .and_then(Value::as_str)
                            .and_then(|s| safe_one_line(s, 120))
                    })
                    .or_else(|| {
                        obj.get("toolName")
                            .and_then(Value::as_str)
                            .and_then(|s| safe_one_line(s, 120))
                    })
                    .unwrap_or_else(|| "Tool".to_owned());
                let st = obj
                    .get("status")
                    .and_then(Value::as_str)
                    .and_then(|s| safe_one_line(s, 32));
                let text = match st {
                    Some(status) => format!("{name} ({status})"),
                    None => name,
                };
                projected.push(json!({ "id": id, "role": "tool", "text": text, "at": at }));
            }
            "notice" => {
                let n_title = obj
                    .get("title")
                    .and_then(Value::as_str)
                    .and_then(|s| safe_one_line(s, 160))
                    .unwrap_or_default();
                let n_desc = obj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| cut_text(trim_js(&s.replace('\0', "")), 400))
                    .unwrap_or_default();
                let text = match (n_title.is_empty(), n_desc.is_empty()) {
                    (false, false) => format!("{n_title}\n{n_desc}"),
                    (false, true) => n_title,
                    (true, false) => n_desc,
                    (true, true) => String::new(),
                };
                if !text.is_empty() {
                    projected.push(json!({ "id": id, "role": "notice", "text": text, "at": at }));
                }
            }
            _ => {}
        }
    }

    Ok((total.max(0) as usize, projected))
}

// ---------------------------------------------------------------------------
// Field validators & text helpers
// ---------------------------------------------------------------------------

fn is_routine_id(s: &str) -> bool {
    s.len() == 14
        && s.starts_with("r-")
        && s.as_bytes()[2..]
            .iter()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(super) fn parse_routine_id(v: &Value) -> Result<String, &'static str> {
    let s = v.as_str().ok_or("invalid_request")?;
    if !is_routine_id(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

pub(super) fn parse_entry_id(v: &Value) -> Result<String, &'static str> {
    let s = v.as_str().ok_or("invalid_request")?;
    let trimmed = trim_js(s);
    if trimmed.is_empty() || utf16_len(trimmed) > MAX_ENTRY_ID_CHARS || has_control_chars(trimmed) {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

pub(super) fn parse_safe_identifier(v: &Value) -> Result<String, &'static str> {
    let s = v.as_str().ok_or("invalid_request")?;
    if s.is_empty() || utf16_len(s) > MAX_ID_CHARS || has_control_chars(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_agent_id_field(v: &Value) -> Result<String, &'static str> {
    let s = v.as_str().ok_or("invalid_request")?;
    if !is_valid_agent_id(s) {
        return Err("invalid_request");
    }
    let harness = harness_of(s);
    if harness == "external" || harness == "fake-agent" {
        return Err("agent_unavailable");
    }
    Ok(s.to_owned())
}

fn parse_routine_name_field(v: &Value) -> Result<String, &'static str> {
    let s = v.as_str().ok_or("invalid_request")?;
    if utf16_len(s) > ROUTINE_NAME_CHARS || has_control_chars(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_prompt_field(v: &Value) -> Result<String, &'static str> {
    let s = v.as_str().ok_or("invalid_request")?;
    if s.trim().is_empty() || utf16_len(s) > PROMPT_CHARS || s.contains('\0') {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn normalize_path_key(p: &str) -> String {
    #[cfg(windows)]
    {
        let mut s = p.replace('/', "\\").to_ascii_lowercase();
        while s.len() > 3 && s.ends_with('\\') {
            s.pop();
        }
        s
    }
    #[cfg(not(windows))]
    {
        let mut s = p.to_owned();
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
        s
    }
}

fn is_absolute_path_str(p: &str) -> bool {
    let path = Path::new(p);
    if path.is_absolute() {
        return true;
    }
    // Also recognize POSIX absolute paths on Windows tests and vice versa if needed.
    p.starts_with('/')
        || (p.len() >= 3
            && p.as_bytes()[0].is_ascii_alphabetic()
            && p.as_bytes()[1] == b':'
            && matches!(p.as_bytes()[2], b'\\' | b'/'))
}

fn parse_project_path_field(
    v: &Value,
    projects: &[WireProject],
) -> Result<Option<String>, &'static str> {
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or("invalid_path")?;
    let trimmed = s.trim();
    if trimmed.is_empty() || has_control_chars(trimmed) {
        return Err("invalid_path");
    }
    let needle = normalize_path_key(trimmed);
    let Some(matched) = projects
        .iter()
        .find(|p| normalize_path_key(&p.path) == needle)
    else {
        return Err("project_unavailable");
    };
    if matched.missing {
        return Err("project_unavailable");
    }
    Ok(Some(matched.path.clone()))
}

fn parse_read_roots_field(v: &Value) -> Result<Vec<String>, &'static str> {
    let arr = v.as_array().ok_or("invalid_request")?;
    if arr.len() > ROUTINE_READ_ROOTS_LIMIT {
        return Err("invalid_request");
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or("invalid_request")?;
        let trimmed = s.trim();
        if trimmed.is_empty()
            || utf16_len(s) > ROUTINE_PATH_CHARS
            || has_control_chars(s)
            || !is_absolute_path_str(trimmed)
        {
            return Err("invalid_request");
        }
        if !fs::metadata(trimmed).is_ok_and(|m| m.is_dir()) {
            return Err("invalid_path");
        }
        let key = normalize_path_key(trimmed);
        if seen.insert(key) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

fn parse_bot_id_field(v: &Value) -> Result<Option<String>, &'static str> {
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or("invalid_request")?;
    if s.is_empty() {
        return Ok(None);
    }
    if utf16_len(s) > MAX_ID_CHARS || has_control_chars(s) {
        return Err("invalid_request");
    }
    Ok(Some(s.to_owned()))
}

fn parse_scope_field(v: &Value) -> Result<Scope, &'static str> {
    let obj = v.as_object().ok_or("invalid_request")?;
    check_allowed_keys(obj, SCOPE_KEYS)?;
    let level = obj
        .get("level")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !matches!(level, "read" | "edit" | "commands") {
        return Err("invalid_request");
    }
    let web = obj
        .get("web")
        .and_then(Value::as_bool)
        .ok_or("invalid_request")?;
    Ok(Scope {
        level: level.to_owned(),
        web,
    })
}

fn is_workflow_permission_mode(s: &str) -> bool {
    matches!(s, "ask" | "accept-edits" | "auto" | "full-access")
}

fn parse_permission_mode_field(v: &Value) -> Result<Option<String>, &'static str> {
    if v.is_null() {
        return Ok(None);
    }
    let s = v.as_str().ok_or("invalid_request")?;
    if !is_workflow_permission_mode(s) {
        return Err("invalid_request");
    }
    Ok(Some(s.to_owned()))
}

fn parse_report_policy_field(v: &Value) -> Result<String, &'static str> {
    let s = v.as_str().ok_or("invalid_request")?;
    if !matches!(s, "always" | "on_error" | "never") {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn parse_time_limit_field(v: &Value) -> Result<i64, &'static str> {
    let n = v.as_i64().ok_or("invalid_request")?;
    if !TIME_LIMITS.contains(&n) {
        return Err("invalid_request");
    }
    Ok(n)
}

pub(super) fn parse_kept_run_sessions_field(v: &Value) -> Result<i64, &'static str> {
    let n = v.as_i64().ok_or("invalid_request")?;
    if !KEPT_RUN_SESSIONS.contains(&n) {
        return Err("invalid_request");
    }
    Ok(n)
}

fn parse_options_field(v: Option<&Value>) -> Result<Vec<RoutineOption>, &'static str> {
    let Some(val) = v else {
        return Ok(Vec::new());
    };
    let arr = val.as_array().ok_or("invalid_request")?;
    if arr.len() > ROUTINE_OPTION_LIMIT {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let obj = item.as_object().ok_or("invalid_request")?;
        check_allowed_keys(obj, OPTION_KEYS)?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        if id.is_empty() || utf16_len(id) > ROUTINE_OPTION_CHARS || has_control_chars(id) {
            return Err("invalid_request");
        }
        let val = obj.get("value").ok_or("invalid_request")?;
        match val {
            Value::Bool(_) => {}
            Value::String(s) if utf16_len(s) <= ROUTINE_OPTION_CHARS && !has_control_chars(s) => {}
            _ => return Err("invalid_request"),
        }
        out.push(RoutineOption {
            id: id.to_owned(),
            value: val.clone(),
        });
    }
    Ok(out)
}

fn derive_routine_name(name: &str, prompt: &str) -> String {
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        return trimmed.chars().take(ROUTINE_NAME_CHARS).collect();
    }
    let line = prompt
        .split('\n')
        .map(str::trim)
        .find(|part| !part.is_empty())
        .unwrap_or("");
    let chars: Vec<char> = line.chars().collect();
    if chars.len() > ROUTINE_NAME_FROM_PROMPT {
        chars[..ROUTINE_NAME_FROM_PROMPT]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_owned()
    } else {
        line.to_owned()
    }
}

/// Plain-text first line of a Markdown answer, stripping common heading, quote,
/// list, code-fence, emphasis, and link/image markers.
fn markdown_first_line(text: &str) -> String {
    let head = cut_text(text, MARKDOWN_HEAD_CHARS);
    for raw_line in head.lines() {
        let mut s = raw_line.trim();
        if s.is_empty() {
            continue;
        }
        // Skip code fence delimiters (```lang or ~~~lang).
        if s.starts_with("```") || s.starts_with("~~~") {
            continue;
        }
        // Strip leading blockquote, heading, list, and task markers.
        loop {
            let before = s;
            s = s.trim_start();
            if let Some(rest) = s.strip_prefix('>') {
                s = rest.trim_start();
            } else if s.starts_with('#') {
                let hashes = s.bytes().take_while(|&b| b == b'#').count();
                if hashes <= 6 && s[hashes..].starts_with(char::is_whitespace) {
                    s = s[hashes..].trim_start();
                }
            } else if let Some(rest) = s
                .strip_prefix("- ")
                .or_else(|| s.strip_prefix("* "))
                .or_else(|| s.strip_prefix("+ "))
            {
                s = rest.trim_start();
            } else {
                let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
                if digits > 0 && s[digits..].starts_with(". ") && digits <= 9 {
                    s = s[digits + 2..].trim_start();
                }
            }
            if let Some(rest) = s
                .strip_prefix("[ ] ")
                .or_else(|| s.strip_prefix("[x] "))
                .or_else(|| s.strip_prefix("[X] "))
            {
                s = rest.trim_start();
            }
            if s == before {
                break;
            }
        }
        let cleaned = strip_inline_markdown(s);
        let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            return collapsed;
        }
    }
    String::new()
}

fn strip_inline_markdown(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && i + 1 < chars.len() {
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if (ch == '!' && i + 1 < chars.len() && chars[i + 1] == '[') || ch == '[' {
            let label_start = if ch == '!' { i + 2 } else { i + 1 };
            if let Some(close_bracket) = chars[label_start..].iter().position(|&c| c == ']') {
                let after_bracket = label_start + close_bracket + 1;
                if after_bracket < chars.len()
                    && chars[after_bracket] == '('
                    && let Some(close_paren) =
                        chars[after_bracket + 1..].iter().position(|&c| c == ')')
                {
                    let label: String = chars[label_start..label_start + close_bracket]
                        .iter()
                        .collect();
                    out.push_str(&strip_inline_markdown(&label));
                    i = after_bracket + 1 + close_paren + 1;
                    continue;
                }
            }
        }
        if matches!(ch, '*' | '_' | '`' | '~') {
            i += 1;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::TimeZone;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    // 2026-06-15T12:00:00Z (Monday)
    const NOW: i64 = 1_781_524_800_000;

    struct TempProfile {
        dir: PathBuf,
    }

    impl TempProfile {
        fn new(label: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-routines-test-{}-{}-{}",
                std::process::id(),
                label,
                n
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp profile dir");
            Self { dir }
        }

        fn path(&self) -> &Path {
            &self.dir
        }

        fn write_json(&self, rel: &str, val: &Value) {
            let path = self.dir.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent dirs");
            }
            fs::write(path, serde_json::to_string_pretty(val).unwrap()).expect("write json");
        }

        fn read_json(&self, rel: &str) -> Value {
            let raw = fs::read_to_string(self.dir.join(rel)).expect("read json");
            serde_json::from_str(&raw).expect("parse json")
        }
    }

    impl Drop for TempProfile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn fixed_plus8_tz() -> TzResolver {
        TzResolver::from_zone(TimeZone::fixed(jiff::tz::offset(8)))
    }

    fn create_threads_db(p: &TempProfile, user_version: i64) -> Connection {
        fs::create_dir_all(p.path().join("state")).unwrap();
        let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
        conn.execute_batch(&format!(
            "PRAGMA user_version = {user_version};
             CREATE TABLE routine_runs (
               routine_id TEXT NOT NULL,
               seq INTEGER NOT NULL,
               run_id TEXT NOT NULL,
               session_id TEXT,
               status TEXT NOT NULL,
               json TEXT NOT NULL,
               PRIMARY KEY (routine_id, seq)
             ) STRICT, WITHOUT ROWID;
             CREATE UNIQUE INDEX routine_runs_by_id ON routine_runs (run_id);"
        ))
        .unwrap();
        conn
    }

    fn stored_routine_json(id: &str, name: &str, created_at: i64) -> Value {
        json!({
            "id": id,
            "name": name,
            "prompt": "Run checks",
            "agentId": "codex",
            "projectPath": null,
            "options": [],
            "trigger": {
                "kind": "schedule",
                "schedule": { "kind": "every", "minutes": 15, "from": created_at }
            },
            "scope": { "level": "read", "web": false },
            "timeLimitMinutes": 60,
            "keptRunSessions": 50,
            "enabled": true,
            "createdAt": created_at,
            "updatedAt": created_at,
            "checkedThrough": NOW
        })
    }

    fn insert_run(conn: &Connection, rid: &str, seq: i64, run_id: &str, status: &str, seen: bool) {
        let ended_at = if matches!(status, "queued" | "starting" | "running" | "waiting") {
            Value::Null
        } else {
            json!(NOW - 3000)
        };
        let payload = json!({
            "id": run_id,
            "routineId": rid,
            "trigger": "schedule",
            "scheduledFor": NOW - 5000,
            "count": 1,
            "status": status,
            "reason": null,
            "sessionId": null,
            "startedAt": NOW - 4000,
            "endedAt": ended_at,
            "workingMs": 1000,
            "stopReason": null,
            "error": null,
            "output": "Done",
            "usage": null,
            "changedFiles": [],
            "seen": seen
        });
        conn.execute(
            "INSERT INTO routine_runs VALUES (?1, ?2, ?3, NULL, ?4, ?5)",
            params![rid, seq, run_id, status, payload.to_string()],
        )
        .unwrap();
    }

    fn run_count_and_seen(p: &TempProfile, run_id: &str) -> (i64, Option<bool>) {
        let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM routine_runs", [], |row| row.get(0))
            .unwrap();
        let seen: Option<bool> = conn
            .query_row(
                "SELECT json FROM routine_runs WHERE run_id = ?1",
                [run_id],
                |row| {
                    let raw: String = row.get(0)?;
                    let val: Value = serde_json::from_str(&raw).unwrap();
                    Ok(val.get("seen").and_then(Value::as_bool).unwrap_or(false))
                },
            )
            .optional()
            .unwrap();
        (count, seen)
    }

    #[test]
    fn post_commit_err_never_returns_needs_host() {
        assert_eq!(post_commit_err(NEEDS_HOST), "request_failed");
        assert_eq!(post_commit_err("request_failed"), "request_failed");
        assert_eq!(post_commit_err("not_found"), "not_found");
    }

    #[test]
    fn unnamed_host_timezone_fails_before_any_write_or_delete() {
        // 1. create (both `every` and explicit-timeZone `once`) must not create routines.json.
        let p_create = TempProfile::new("unnamed-tz-create");
        let fixed_tz = fixed_plus8_tz();

        assert_eq!(
            handle_with_tz(
                p_create.path(),
                &json!({
                    "action": "create",
                    "draft": {
                        "name": "Every15",
                        "prompt": "Ping",
                        "agentId": "codex",
                        "projectPath": null,
                        "schedule": { "kind": "every", "minutes": 15, "from": NOW },
                        "scope": { "level": "read", "web": false },
                        "timeLimitMinutes": 15,
                        "keptRunSessions": 10,
                        "options": []
                    }
                }),
                NOW,
                &fixed_tz
            ),
            Err(NEEDS_HOST)
        );
        assert!(!p_create.path().join("state/routines.json").exists());

        assert_eq!(
            handle_with_tz(
                p_create.path(),
                &json!({
                    "action": "create",
                    "draft": {
                        "name": "OnceUtc",
                        "prompt": "Ping",
                        "agentId": "codex",
                        "projectPath": null,
                        "schedule": { "kind": "once", "at": "2026-06-15T13:00", "timeZone": "UTC" },
                        "scope": { "level": "read", "web": false },
                        "timeLimitMinutes": 15,
                        "keptRunSessions": 10,
                        "options": []
                    }
                }),
                NOW,
                &fixed_tz
            ),
            Err(NEEDS_HOST)
        );
        assert!(!p_create.path().join("state/routines.json").exists());

        // 2. update, toggle, markSeen, markAllSeen, and delete must leave routines.json
        // and threads.db completely untouched when host timezone has no IANA name.
        let p = TempProfile::new("unnamed-tz-mutate");
        let rid = "r-111111111111";
        let initial_routines = json!({
            "version": 1,
            "routines": [stored_routine_json(rid, "Initial", NOW - 10_000)]
        });
        p.write_json("state/routines.json", &initial_routines);
        let conn = create_threads_db(&p, 20);
        insert_run(&conn, rid, 1, "run-1", "failed", false);
        drop(conn);

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({
                    "action": "update",
                    "routineId": rid,
                    "changes": { "name": "Renamed" }
                }),
                NOW,
                &fixed_tz
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(p.read_json("state/routines.json"), initial_routines);

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({
                    "action": "toggle",
                    "routineId": rid,
                    "enabled": false
                }),
                NOW,
                &fixed_tz
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(p.read_json("state/routines.json"), initial_routines);

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({ "action": "markSeen", "routineId": rid }),
                NOW,
                &fixed_tz
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(run_count_and_seen(&p, "run-1"), (1, Some(false)));

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({ "action": "markAllSeen", "routineIds": [rid] }),
                NOW,
                &fixed_tz
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(run_count_and_seen(&p, "run-1"), (1, Some(false)));

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({
                    "action": "delete",
                    "routineId": rid,
                    "confirmed": true
                }),
                NOW,
                &fixed_tz
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(p.read_json("state/routines.json"), initial_routines);
        assert_eq!(run_count_and_seen(&p, "run-1"), (1, Some(false)));
    }

    #[test]
    fn active_run_on_another_routine_blocks_writes_before_commit() {
        let p = TempProfile::new("other-active-run");
        let rid_a = "r-aaaaaaaaaaaa";
        let rid_b = "r-bbbbbbbbbbbb";
        let initial_routines = json!({
            "version": 1,
            "routines": [
                stored_routine_json(rid_a, "Routine A", NOW - 20_000),
                stored_routine_json(rid_b, "Routine B", NOW - 10_000)
            ]
        });
        p.write_json("state/routines.json", &initial_routines);

        let conn = create_threads_db(&p, 20);
        insert_run(&conn, rid_a, 1, "run-a1", "failed", false);
        insert_run(&conn, rid_b, 1, "run-b1", "running", false);
        drop(conn);

        let utc = TzResolver::utc();

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({
                    "action": "create",
                    "draft": {
                        "name": "Routine C",
                        "prompt": "Ping",
                        "agentId": "codex",
                        "projectPath": null,
                        "schedule": { "kind": "every", "minutes": 15, "from": NOW },
                        "scope": { "level": "read", "web": false },
                        "timeLimitMinutes": 15,
                        "keptRunSessions": 10,
                        "options": []
                    }
                }),
                NOW,
                &utc
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(p.read_json("state/routines.json"), initial_routines);

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({
                    "action": "update",
                    "routineId": rid_a,
                    "changes": { "name": "Mutated A" }
                }),
                NOW,
                &utc
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(p.read_json("state/routines.json"), initial_routines);

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({
                    "action": "toggle",
                    "routineId": rid_a,
                    "enabled": false
                }),
                NOW,
                &utc
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(p.read_json("state/routines.json"), initial_routines);

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({ "action": "markSeen", "routineId": rid_a }),
                NOW,
                &utc
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(run_count_and_seen(&p, "run-a1"), (2, Some(false)));

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({ "action": "markAllSeen", "routineIds": [rid_a] }),
                NOW,
                &utc
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(run_count_and_seen(&p, "run-a1"), (2, Some(false)));

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({
                    "action": "delete",
                    "routineId": rid_a,
                    "confirmed": true
                }),
                NOW,
                &utc
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(p.read_json("state/routines.json"), initial_routines);
        assert_eq!(run_count_and_seen(&p, "run-a1"), (2, Some(false)));
    }

    #[test]
    fn old_threads_db_schema_version_fails_before_any_delete_or_mark_seen() {
        let p = TempProfile::new("old-db-schema");
        let rid = "r-222222222222";
        let initial_routines = json!({
            "version": 1,
            "routines": [stored_routine_json(rid, "Schema19", NOW - 10_000)]
        });
        p.write_json("state/routines.json", &initial_routines);

        // user_version 19 is accepted by readonly open but rejected by readwrite open.
        let conn = create_threads_db(&p, 19);
        insert_run(&conn, rid, 1, "run-s19", "failed", false);
        drop(conn);

        let utc = TzResolver::utc();

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({ "action": "markSeen", "routineId": rid }),
                NOW,
                &utc
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(run_count_and_seen(&p, "run-s19"), (1, Some(false)));

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({ "action": "markAllSeen", "routineIds": [rid] }),
                NOW,
                &utc
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(run_count_and_seen(&p, "run-s19"), (1, Some(false)));

        assert_eq!(
            handle_with_tz(
                p.path(),
                &json!({
                    "action": "delete",
                    "routineId": rid,
                    "confirmed": true
                }),
                NOW,
                &utc
            ),
            Err(NEEDS_HOST)
        );
        assert_eq!(p.read_json("state/routines.json"), initial_routines);
        assert_eq!(run_count_and_seen(&p, "run-s19"), (1, Some(false)));
    }

    #[test]
    fn valid_mutations_commit_and_return_consistent_snapshots() {
        let p = TempProfile::new("valid-mutations");
        let utc = TzResolver::utc();

        let (created, create_evs) = handle_with_tz(
            p.path(),
            &json!({
                "action": "create",
                "draft": {
                    "name": "Nightly",
                    "prompt": "Check status",
                    "agentId": "codex",
                    "projectPath": null,
                    "schedule": { "kind": "every", "minutes": 15, "from": NOW },
                    "scope": { "level": "read", "web": false },
                    "timeLimitMinutes": 15,
                    "keptRunSessions": 10,
                    "options": []
                }
            }),
            NOW,
            &utc,
        )
        .unwrap();
        let rid = created["routine"]["id"].as_str().unwrap().to_owned();
        assert_eq!(created["timeZone"], "UTC");
        assert_eq!(created["routines"].as_array().unwrap().len(), 1);
        assert_eq!(create_evs.len(), 1);

        let (updated, _) = handle_with_tz(
            p.path(),
            &json!({
                "action": "update",
                "routineId": rid,
                "changes": { "name": "Nightly v2" }
            }),
            NOW + 1000,
            &utc,
        )
        .unwrap();
        assert_eq!(updated["routine"]["name"], "Nightly v2");

        let (toggled, _) = handle_with_tz(
            p.path(),
            &json!({
                "action": "toggle",
                "routineId": rid,
                "enabled": false
            }),
            NOW + 2000,
            &utc,
        )
        .unwrap();
        assert_eq!(toggled["routine"]["enabled"], false);

        // Seed an unseen failed run (session_id = NULL) and verify markSeen commits and
        // reflects seen=true in the returned snapshot.
        let conn = create_threads_db(&p, 20);
        insert_run(&conn, &rid, 1, "run-ok-1", "failed", false);
        drop(conn);

        let (seen_res, seen_evs) = handle_with_tz(
            p.path(),
            &json!({ "action": "markSeen", "routineId": rid }),
            NOW + 3000,
            &utc,
        )
        .unwrap();
        assert_eq!(seen_res["routines"][0]["unseen"]["failed"], 0);
        assert_eq!(seen_res["routines"][0]["unseen"]["ended"], 0);
        assert_eq!(seen_res["routines"][0]["lastRun"]["seen"], true);
        assert_eq!(seen_evs.len(), 1);
        assert_eq!(run_count_and_seen(&p, "run-ok-1"), (1, Some(true)));

        // Delete removes both routine_runs rows in SQLite and the routine in routines.json.
        let (del_res, del_evs) = handle_with_tz(
            p.path(),
            &json!({
                "action": "delete",
                "routineId": rid,
                "confirmed": true
            }),
            NOW + 4000,
            &utc,
        )
        .unwrap();
        assert_eq!(del_res["routines"], json!([]));
        assert_eq!(
            del_evs,
            vec![json!({ "event": "removed", "routineId": rid })]
        );
        assert_eq!(
            p.read_json("state/routines.json")["routines"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(run_count_and_seen(&p, "run-ok-1"), (0, None));
    }
}
