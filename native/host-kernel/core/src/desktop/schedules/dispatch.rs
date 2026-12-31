//! Native routine scheduling, once-only host execution dispatch, cancellation, approval,
//! plan-limit pause/resume, missed-task catch-up, and persisted run lifecycle management.
//!
//! Native owns scheduling, persistence (`state/routines.json`, `state/threads.db`),
//! plan-limit pauses, one-time waits, and old-run cleanup planning. Only actual agent
//! execution, live session cancellation/deletion, and live session approval cards are
//! returned directly as typed `HostCommand` / `RoutineExecutionDispatch` values for the
//! connected host—with zero hidden queues and strict once-only dispatch guarantees.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::delivery::Destination;
use super::plan_limits::{
    CachedLimitsContext, LimitPause, PauseChange, PauseEvent, PlanLimit, bypasses_official_limits,
    hold_until, limits_stale, longest_hold, pause_from_limit, resolve_routine_model,
    same_pause_window, unattended_limits,
};
use super::routines::{
    SnapshotData, SnapshotOpts, StoredRoutine, build_snapshot_from_conn_opts, build_snapshot_opts,
    handle_create_opts, handle_list_opts, handle_mark_all_seen_opts, handle_mark_seen_opts,
    handle_read_run_session, handle_runs, handle_toggle_opts, handle_update_opts, load_projects,
    load_routine_agents, load_routines_file, parse_entry_id, parse_kept_run_sessions_field,
    parse_routine_id, parse_safe_identifier, post_commit_err, project_routine_with_pause,
    project_run, query_run_stats, save_routines_file,
};
use super::runs_db::{
    OldRunCleanupPlan, PersistedRun, WORKING_RUNS, clear_session_in_conn, cut_run_output,
    delete_runs_for_routine, deliver_in_conn, get_active_runs, get_latest_run, get_run_by_id,
    plan_old_run_cleanup, put_run, reconcile_active_runs_in_conn, remaining_limit_ms,
};
use super::storage::{
    NEEDS_HOST, SessionsIndex, canonical_profile_key, check_allowed_keys, new_run_id,
    open_threads_for_runs_write, open_threads_readonly, open_threads_readwrite,
    sqlite_table_exists,
};
use super::time_calc::{
    MINUTE_MS, ParsedSchedule, TzResolver, detect_host_time_zone, next_run_after,
    occurrences_between, schedule_to_value,
};

const COUNT_REMOVED_KEYS: &[&str] = &["action", "routineId", "keptRunSessions"];
const RUN_NOW_KEYS: &[&str] = &["action", "routineId", "confirmed"];
const CANCEL_RUN_KEYS: &[&str] = &["action", "routineId", "runId"];
const DELETE_KEYS: &[&str] = &["action", "routineId", "confirmed"];
const ANSWER_CHANGE_KEYS: &[&str] = &["action", "sessionId", "entryId", "decision"];

/// Concrete execution request dispatched ONCE to the connected host to start an agent run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineExecutionDispatch {
    pub run_id: String,
    pub routine_id: String,
    pub routine_name: String,
    pub trigger: String,
    pub scheduled_for: Option<i64>,
    pub count: i64,
    pub agent_id: String,
    pub project_path: Option<String>,
    pub read_roots: Vec<String>,
    pub bot_id: Option<String>,
    pub inherit_bot_agent: bool,
    pub prompt: String,
    pub options: Value,
    pub scope: Value,
    pub permission_mode: Option<String>,
    pub allow_subsessions: bool,
    pub report_policy: String,
    pub time_limit_minutes: i64,
    pub hold: Option<Value>,
    pub started_outside: bool,
    #[serde(default)]
    pub requires_delivery: bool,
    pub run: Value,
}

/// Direct host command returned when connected-host action is required.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HostCommand {
    /// Start actual agent session & turn execution for a persisted `starting` run (dispatched once).
    StartRun(RoutineExecutionDispatch),
    /// Cancel an active live agent session on the connected host (`intent`: `"cancelled"` or `"timed_out"`).
    CancelSession {
        run_id: String,
        routine_id: String,
        session_id: String,
        intent: String,
    },
    /// Delete existing run sessions on the connected host (for routine deletion or old-run trimming).
    DeleteSessions {
        routine_id: String,
        session_ids: Vec<String>,
        delete_routine_after: bool,
    },
    /// Forward a validated routine-change approval decision to the connected host's live session card.
    AnswerRoutineChange {
        session_id: String,
        entry_id: String,
        decision: String,
    },
    /// Request a fresh plan-limit reading from the connected host for `agent_id`.
    RefreshAgentLimits { agent_id: String },
}

/// Only identifiers cross the private pipe. The new owner reads the original
/// routine and run from its own profile under the writer lock.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineClaim {
    pub run_id: String,
    pub routine_id: String,
}

/// Result of a scheduling tick, power-resume evaluation, limit update, or run completion.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DispatchTickResult {
    pub claims: Vec<RoutineClaim>,
    pub dispatches: Vec<RoutineExecutionDispatch>,
    pub host_commands: Vec<HostCommand>,
    pub pause_events: Vec<PauseEvent>,
    pub notifications: Vec<Value>,
    pub next_wake_at: Option<i64>,
}

/// Result of a connected-host routine service action (`runNow`, `cancelRun`, `answerChange`,
/// `delete`, `update`, `toggle`, `create`, `list`, `runs`, `markSeen`, `markAllSeen`,
/// `readRunSession`, `countRemoved`).
#[derive(Clone, Debug, PartialEq)]
pub struct RoutineActionResult {
    pub response: Value,
    pub notifications: Vec<Value>,
    pub host_commands: Vec<HostCommand>,
}

/// Result of startup active-run reconciliation and completed one-time routine settlement.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReconcileReport {
    pub interrupted_runs: Vec<PersistedRun>,
    pub settled_routine_ids: Vec<String>,
    pub notifications: Vec<Value>,
}

/// Terminal outcome reported by the connected host when an agent run ends.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunCompletion {
    pub channel_unavailable: bool,
    pub status: String,
    pub reason: Option<String>,
    pub bot_wait_reason: Option<String>,
    pub stop_reason: Option<String>,
    pub error: Option<Value>,
    pub output: Option<String>,
    pub usage: Option<Value>,
    pub changed_files: Vec<String>,
    pub seen: bool,
}

/// Native record for an active routine-change approval card (`routine_change` entry).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRoutineApproval {
    pub session_id: String,
    pub entry_id: String,
    pub action: String,
    pub routine_id: Option<String>,
    pub routine_name: String,
    pub expires_at: i64,
    pub outcome: Option<String>,
}

#[derive(Clone)]
struct ActiveRunMeta {
    destination: Option<Destination>,
    schedule: ParsedSchedule,
    took_owed: bool,
    bot_time_limit_minutes: Option<i64>,
}

struct RuntimeState {
    pauses: HashMap<(String, Option<String>), LimitPause>,
    live_limits: HashMap<String, Vec<PlanLimit>>,
    limits_read_at: HashMap<String, i64>,
    dispatched_run_ids: HashSet<String>,
    working_since: HashMap<String, i64>,
    cancel_intents: HashMap<String, String>,
    run_meta: HashMap<String, ActiveRunMeta>,
    pending_approvals: HashMap<(String, String), PendingRoutineApproval>,
    deleting: HashSet<String>,
    gapped: bool,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            pauses: HashMap::new(),
            live_limits: HashMap::new(),
            limits_read_at: HashMap::new(),
            dispatched_run_ids: HashSet::new(),
            working_since: HashMap::new(),
            cancel_intents: HashMap::new(),
            run_meta: HashMap::new(),
            pending_approvals: HashMap::new(),
            deleting: HashSet::new(),
            gapped: true,
        }
    }
}

static RUNTIME: OnceLock<Mutex<HashMap<PathBuf, RuntimeState>>> = OnceLock::new();

fn runtime_map() -> &'static Mutex<HashMap<PathBuf, RuntimeState>> {
    RUNTIME.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_runtime<R>(profile: &Path, f: impl FnOnce(&mut RuntimeState) -> R) -> R {
    let key = canonical_profile_key(profile);
    let mut guard = runtime_map().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.entry(key).or_default();
    f(entry)
}

pub fn clear_runtime_state(profile: &Path) {
    let key = canonical_profile_key(profile);
    if let Ok(mut guard) = runtime_map().lock() {
        guard.remove(&key);
    }
}

// ---------------------------------------------------------------------------
// Startup reconciliation & power suspend/resume
// ---------------------------------------------------------------------------

/// Reconciles leftover active runs in `state/threads.db` to `"interrupted"` (`seen: false`),
/// settles any enabled `once` routine whose scheduled instant is already accounted for without
/// a pending wait, and arms the catch-up gap flag so the next tick catches up missed runs.
pub fn reconcile_startup(profile: &Path, now: i64) -> Result<ReconcileReport, &'static str> {
    reconcile_startup_with_tz(profile, now, &TzResolver::local())
}

pub(crate) fn reconcile_startup_with_tz(
    profile: &Path,
    now: i64,
    tz: &TzResolver,
) -> Result<ReconcileReport, &'static str> {
    let mut routines = load_routines_file(profile)?;
    let mut report = ReconcileReport::default();

    if let Some(mut conn) = open_threads_readwrite(profile)?
        && sqlite_table_exists(&conn, "routine_runs")?
    {
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| NEEDS_HOST)?;
        let interrupted = reconcile_active_runs_in_conn(&tx, now)?;
        if !interrupted.is_empty() {
            tx.commit().map_err(|_| post_commit_err(NEEDS_HOST))?;
        }
        for run in interrupted {
            if let Some(proj) = project_run(&run.to_value(), None) {
                report
                    .notifications
                    .push(json!({ "event": "run", "run": proj }));
            }
            report.interrupted_runs.push(run);
        }
    }

    let mut settled_any = false;
    for routine in &mut routines {
        if !routine.enabled
            || !matches!(routine.schedule, ParsedSchedule::Once { .. })
            || routine.waiting.is_some()
        {
            continue;
        }
        if next_run_after(&routine.schedule, routine.checked_through, tz)?.is_none() {
            routine.enabled = false;
            routine.raw.insert("enabled".into(), Value::Bool(false));
            report.settled_routine_ids.push(routine.id.clone());
            settled_any = true;
        }
    }
    if settled_any {
        save_routines_file(profile, &routines)?;
    }

    with_runtime(profile, |rt| {
        rt.dispatched_run_ids.clear();
        rt.working_since.clear();
        rt.cancel_intents.clear();
        rt.run_meta.clear();
        rt.deleting.clear();
        rt.gapped = true;
    });

    if !report.interrupted_runs.is_empty() || settled_any {
        let affected: HashSet<&str> = report
            .interrupted_runs
            .iter()
            .map(|r| r.routine_id.as_str())
            .chain(report.settled_routine_ids.iter().map(String::as_str))
            .collect();
        if let Ok(snap) = snapshot_with_runtime(profile, &routines, now, tz) {
            for r in snap.routines {
                if r.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| affected.contains(id))
                {
                    report
                        .notifications
                        .push(json!({ "event": "changed", "routine": r }));
                }
            }
        }
    }

    Ok(report)
}

/// Handles OS power suspend/resume events, matching `RoutinesManager::power`.
/// - `resumed = false` (suspend): sets the catch-up gap flag and returns idle.
/// - `resumed = true` (resume): sets the catch-up gap flag and immediately evaluates missed
///   tasks, expired pauses, and active run wall-clock time limits.
pub fn on_power_event(
    profile: &Path,
    resumed: bool,
    now: i64,
) -> Result<DispatchTickResult, &'static str> {
    on_power_event_with_tz(profile, resumed, now, &TzResolver::local())
}

pub(crate) fn on_power_event_with_tz(
    profile: &Path,
    resumed: bool,
    now: i64,
    tz: &TzResolver,
) -> Result<DispatchTickResult, &'static str> {
    with_runtime(profile, |rt| {
        rt.gapped = true;
    });
    if !resumed {
        let next_wake_at = next_routine_deadline_with_tz(profile, now, tz)?;
        return Ok(DispatchTickResult {
            next_wake_at,
            ..DispatchTickResult::default()
        });
    }
    dispatch_due_routines_with_tz(profile, now, tz)
}

// ---------------------------------------------------------------------------
// Native scheduling tick & once-only execution dispatch
// ---------------------------------------------------------------------------

/// Evaluates all enabled routines, expired plan-limit pauses, persisted one-time waits,
/// queued run promotions, active run wall-clock time limits, and pending approval expiries
/// at `now`.
///
/// Only release a run to the executor once its cursor and database changes are durable.
pub fn dispatch_due_routines(profile: &Path, now: i64) -> Result<DispatchTickResult, &'static str> {
    dispatch_due_routines_with_tz(profile, now, &TzResolver::local())
}

/// The desktop profile owner can also bootstrap the thread database on first use.
pub fn dispatch_broker_routines(
    profile: &Path,
    now: i64,
) -> Result<DispatchTickResult, &'static str> {
    dispatch_tick(profile, now, &TzResolver::local(), true)
}

pub(crate) fn dispatch_due_routines_with_tz(
    profile: &Path,
    now: i64,
    tz: &TzResolver,
) -> Result<DispatchTickResult, &'static str> {
    dispatch_tick(profile, now, tz, false)
}

fn dispatch_tick(
    profile: &Path,
    now: i64,
    tz: &TzResolver,
    can_initialize: bool,
) -> Result<DispatchTickResult, &'static str> {
    let mut routines = load_routines_file(profile)?;
    let cached_limits = CachedLimitsContext::load(profile)?;
    let mut out = DispatchTickResult::default();
    let mut affected_routines: HashSet<String> = HashSet::new();
    let mut routines_dirty = false;

    // 1. Expire timed-out pending routine approval cards.
    with_runtime(profile, |rt| {
        for approval in rt.pending_approvals.values_mut() {
            if approval.outcome.is_none() && approval.expires_at <= now {
                approval.outcome = Some("expired".to_owned());
            }
        }
    });

    // Quick read-only check: if nothing is due, paused, waiting, or active, avoid opening
    // threads.db read-write so clean profiles without threads.db stay completely zero-write.
    let active_snapshot = match open_threads_readonly(profile)? {
        Some(conn) => get_active_runs(&conn)?,
        None => Vec::new(),
    };
    let (has_expired_pauses, gap_flag) = with_runtime(profile, |rt| {
        (rt.pauses.values().any(|p| p.until <= now), rt.gapped)
    });
    let any_due_or_waiting = routines.iter().any(|r| {
        if !r.enabled {
            return false;
        }
        if r.waiting.is_some() {
            return true;
        }
        occurrences_between(&r.schedule, r.checked_through, now, tz)
            .ok()
            .flatten()
            .is_some()
    });

    if !has_expired_pauses && active_snapshot.is_empty() && !any_due_or_waiting {
        with_runtime(profile, |rt| {
            rt.gapped = false;
        });
        out.next_wake_at = compute_next_deadline(
            profile,
            &routines,
            &active_snapshot,
            now,
            tz,
            &cached_limits,
        )?;
        return Ok(out);
    }

    // Initialize only after a scheduled write is due and all input was validated.
    if can_initialize {
        crate::desktop::threads::create_if_missing(profile)?;
    }
    let mut db = open_threads_for_runs_write(profile)?;
    let conn = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let mut active_runs = get_active_runs(&conn)?;

    // 2. Enforce wall-clock time limits on active runs (`starting | running | waiting`).
    enforce_active_time_limits(
        profile,
        &conn,
        &mut routines,
        &mut active_runs,
        &mut routines_dirty,
        &mut affected_routines,
        &mut out,
        now,
        tz,
    )?;

    // 3. Account for paused spans ending before `now`, then end/renew expired pauses.
    process_expired_pauses(
        profile,
        &conn,
        &mut routines,
        &mut active_runs,
        &cached_limits,
        &mut routines_dirty,
        &mut affected_routines,
        &mut out,
        now,
        tz,
    )?;

    // Clear the one-shot startup/power-resume gap flag after capturing it for this pass.
    with_runtime(profile, |rt| {
        rt.gapped = false;
    });

    // 4. Evaluate scheduled / missed occurrences for every enabled routine.
    let deleting_set = with_runtime(profile, |rt| rt.deleting.clone());
    for idx in 0..routines.len() {
        if !routines[idx].enabled || deleting_set.contains(&routines[idx].id) {
            continue;
        }
        let span = match occurrences_between(
            &routines[idx].schedule,
            routines[idx].checked_through,
            now,
            tz,
        )? {
            Some(s) => s,
            None => continue,
        };
        let missed = gap_flag || span.count > 1;
        let trigger = if missed { "catch-up" } else { "schedule" };

        // Advance `checkedThrough` to `span.last.at` before any dispatch.
        if span.last.at > routines[idx].checked_through {
            routines[idx].checked_through = span.last.at;
            routines[idx]
                .raw
                .insert("checkedThrough".into(), json!(span.last.at));
            routines_dirty = true;
        }

        let rid = routines[idx].id.clone();
        let has_active = active_runs.iter().any(|r| r.routine_id == rid);
        let skip_reason = if has_active {
            Some("overlap")
        } else if check_or_begin_plan_pause(
            profile,
            &mut routines,
            idx,
            &cached_limits,
            &conn,
            &mut active_runs,
            &mut routines_dirty,
            &mut affected_routines,
            &mut out,
            now,
            tz,
        )? {
            Some("plan_limit")
        } else {
            None
        };

        if let Some(reason) = skip_reason {
            record_skipped_run(
                &conn,
                &mut routines[idx],
                span.first.at,
                span.count as i64,
                reason,
                &mut routines_dirty,
                &mut affected_routines,
                &mut out,
                now,
            )?;
            continue;
        }

        // Persist updated routines.json before returning any execution dispatch so a crash
        // never re-runs the same occurrence.
        if routines_dirty {
            save_routines_file(profile, &routines)?;
            routines_dirty = false;
        }
        launch_run(
            profile,
            &conn,
            &mut routines[idx],
            &mut active_runs,
            trigger,
            Some(span.first.at),
            span.count as i64,
            false,
            &mut routines_dirty,
            &mut affected_routines,
            &mut out,
            now,
        )?;
    }

    // 5. Review persisted one-time waits (`waiting: { for, at }`), earliest first.
    review_one_time_waits(
        profile,
        &conn,
        &mut routines,
        &mut active_runs,
        &cached_limits,
        &deleting_set,
        &mut routines_dirty,
        &mut affected_routines,
        &mut out,
        now,
        tz,
    )?;

    // 6. Promote queued runs up to `WORKING_RUNS` concurrency cap.
    promote_queued_runs(
        profile,
        &conn,
        &mut routines,
        &mut active_runs,
        &cached_limits,
        &deleting_set,
        &mut routines_dirty,
        &mut affected_routines,
        &mut out,
        now,
        tz,
    )?;

    if routines_dirty {
        save_routines_file(profile, &routines).map_err(post_commit_err)?;
    }
    conn.commit().map_err(|_| "request_failed")?;

    emit_affected_routine_views(
        profile,
        Some(&db),
        &routines,
        &affected_routines,
        now,
        tz,
        &mut out.notifications,
    );
    out.next_wake_at =
        compute_next_deadline(profile, &routines, &active_runs, now, tz, &cached_limits)
            .map_err(post_commit_err)?;
    Ok(out)
}

/// Read-only computation of the earliest upcoming routine wake deadline (epoch ms):
/// earliest of enabled schedules, persisted one-time waits, active plan-limit pause `until`s,
/// active run wall-clock timeouts, and pending approval expiries.
pub fn next_routine_deadline(profile: &Path, now: i64) -> Result<Option<i64>, &'static str> {
    next_routine_deadline_with_tz(profile, now, &TzResolver::local())
}

/// A run that never acquired a session may still be waiting behind a start
/// deferred to the worker. Read the final queue after all promotions settle.
pub fn queued_claims(profile: &Path) -> Result<Vec<RoutineClaim>, &'static str> {
    let Some(conn) = open_threads_readonly(profile)? else {
        return Ok(Vec::new());
    };
    Ok(get_active_runs(&conn)?
        .into_iter()
        .filter(|run| run.status == "queued" && run.session_id.is_none())
        .map(|run| RoutineClaim {
            run_id: run.id,
            routine_id: run.routine_id,
        })
        .collect())
}

pub(crate) fn next_routine_deadline_with_tz(
    profile: &Path,
    now: i64,
    tz: &TzResolver,
) -> Result<Option<i64>, &'static str> {
    let routines = load_routines_file(profile)?;
    let cached_limits = CachedLimitsContext::load(profile)?;
    let active_runs = match open_threads_readonly(profile)? {
        Some(conn) => get_active_runs(&conn)?,
        None => Vec::new(),
    };
    compute_next_deadline(profile, &routines, &active_runs, now, tz, &cached_limits)
}

// ---------------------------------------------------------------------------
// Direct routine actions: runNow, cancelRun, answerChange, delete, pause/resume,
// countRemoved, and connected-host unified service router
// ---------------------------------------------------------------------------

/// Connected-host service router for `"routines"` and `"reminders"`.
///
/// Unlike offline `schedules::service`, this router handles the full routine lifecycle
/// natively (including `runNow`, `cancelRun`, `answerChange`, `delete` with live sessions,
/// `update` trimming excess sessions, `countRemoved`, and live pause/active-run snapshots),
/// returning concrete `HostCommand`s only when the connected host must execute/cancel/delete
/// an agent session or settle a live approval card.
pub fn service_with_host(
    profile: &Path,
    service: &str,
    data: &Value,
    sessions: &[(String, String)],
    now: i64,
) -> Result<RoutineActionResult, &'static str> {
    service_with_host_tz(profile, service, data, sessions, now, &TzResolver::local())
}

pub(crate) fn service_with_host_tz(
    profile: &Path,
    service: &str,
    data: &Value,
    sessions: &[(String, String)],
    now: i64,
    tz: &TzResolver,
) -> Result<RoutineActionResult, &'static str> {
    match service {
        "reminders" => {
            let (response, notifications) =
                super::reminders::handle_with_tz(profile, data, sessions, now, tz)?;
            Ok(RoutineActionResult {
                response,
                notifications,
                host_commands: Vec::new(),
            })
        }
        "routines" => handle_routine_with_host(profile, data, now, tz),
        _ => Err(NEEDS_HOST),
    }
}

fn handle_routine_with_host(
    profile: &Path,
    data: &Value,
    now: i64,
    tz: &TzResolver,
) -> Result<RoutineActionResult, &'static str> {
    let Some(obj) = data.as_object() else {
        return Err("invalid_request");
    };
    let Some(action) = obj.get("action").and_then(Value::as_str) else {
        return Err("invalid_request");
    };
    let cached = CachedLimitsContext::load(profile)?;
    let pauses = with_runtime(profile, |rt| rt.pauses.clone());
    let opts = SnapshotOpts {
        allow_active_runs: true,
        pauses: Some(&pauses),
        model_options: Some(&cached.model_options),
    };

    match action {
        "list" => {
            let (response, notifications) = handle_list_opts(profile, obj, now, tz, &opts)?;
            Ok(RoutineActionResult {
                response,
                notifications,
                host_commands: Vec::new(),
            })
        }
        "runs" => {
            let (response, notifications) = handle_runs(profile, obj)?;
            Ok(RoutineActionResult {
                response,
                notifications,
                host_commands: Vec::new(),
            })
        }
        "readRunSession" => {
            let (response, notifications) = handle_read_run_session(profile, obj)?;
            Ok(RoutineActionResult {
                response,
                notifications,
                host_commands: Vec::new(),
            })
        }
        "create" => {
            let (response, notifications) = handle_create_opts(profile, obj, now, tz, &opts)?;
            Ok(RoutineActionResult {
                response,
                notifications,
                host_commands: Vec::new(),
            })
        }
        "toggle" => {
            if let Some(rid) = obj.get("routineId").and_then(Value::as_str)
                && with_runtime(profile, |rt| rt.deleting.contains(rid))
            {
                return Err("not_found");
            }
            let (response, notifications) = handle_toggle_opts(profile, obj, now, tz, &opts)?;
            Ok(RoutineActionResult {
                response,
                notifications,
                host_commands: Vec::new(),
            })
        }
        "update" => {
            let routine_id = obj
                .get("routineId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(ref rid) = routine_id
                && with_runtime(profile, |rt| rt.deleting.contains(rid))
            {
                return Err("not_found");
            }
            let (response, mut notifications, trim_target) =
                handle_update_opts(profile, obj, now, tz, &opts, true)?;
            let mut host_commands = Vec::new();
            if let (Some(rid), Some(kept)) = (routine_id, trim_target) {
                let plan = apply_stale_cleanup_and_plan(profile, &rid, Some(kept))?;
                if !plan.sessions_to_delete.is_empty() {
                    host_commands.push(HostCommand::DeleteSessions {
                        routine_id: rid.clone(),
                        session_ids: plan.sessions_to_delete,
                        delete_routine_after: false,
                    });
                }
                if !plan.stale_missing_session_ids.is_empty() {
                    let routines = load_routines_file(profile)?;
                    let affected = HashSet::from([rid]);
                    emit_affected_routine_views(
                        profile,
                        None,
                        &routines,
                        &affected,
                        now,
                        tz,
                        &mut notifications,
                    );
                }
            }
            Ok(RoutineActionResult {
                response,
                notifications,
                host_commands,
            })
        }
        "delete" => {
            check_allowed_keys(obj, DELETE_KEYS)?;
            let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
            if obj.get("confirmed") != Some(&Value::Bool(true)) {
                return Err("invalid_request");
            }
            delete_routine_with_host_tz(profile, &routine_id, now, tz)
        }
        "runNow" => {
            let routine_id = run_now_id(obj)?;
            run_now_with_tz(profile, &routine_id, now, tz)
        }
        "cancelRun" => {
            check_allowed_keys(obj, CANCEL_RUN_KEYS)?;
            let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
            let run_id = parse_entry_id(obj.get("runId").ok_or("invalid_request")?)?;
            cancel_run_with_tz(profile, &routine_id, &run_id, now, tz)
        }
        "markSeen" => {
            let (response, notifications) = handle_mark_seen_opts(profile, obj, now, tz, &opts)?;
            Ok(RoutineActionResult {
                response,
                notifications,
                host_commands: Vec::new(),
            })
        }
        "markAllSeen" => {
            let (response, notifications) =
                handle_mark_all_seen_opts(profile, obj, now, tz, &opts)?;
            Ok(RoutineActionResult {
                response,
                notifications,
                host_commands: Vec::new(),
            })
        }
        "answerChange" => {
            check_allowed_keys(obj, ANSWER_CHANGE_KEYS)?;
            let session_id = parse_safe_identifier(obj.get("sessionId").ok_or("invalid_request")?)?;
            let entry_id = parse_entry_id(obj.get("entryId").ok_or("invalid_request")?)?;
            let decision = obj
                .get("decision")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            answer_routine_change_with_tz(profile, &session_id, &entry_id, decision, now, tz)
        }
        "countRemoved" => {
            check_allowed_keys(obj, COUNT_REMOVED_KEYS)?;
            let routine_id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
            let kept = parse_kept_run_sessions_field(
                obj.get("keptRunSessions").ok_or("invalid_request")?,
            )?;
            let count = count_removed_run_sessions(profile, &routine_id, kept)?;
            Ok(RoutineActionResult {
                response: json!({
                    "action": "countRemoved",
                    "routineId": routine_id,
                    "count": count,
                }),
                notifications: Vec::new(),
                host_commands: Vec::new(),
            })
        }
        _ => Err("unsupported_op"),
    }
}

/// Starts a manual `"runNow"` run for `routine_id`, bypassing plan-limit pauses (matching
/// `RoutinesManager::runNow`), persisting the `starting` (or `queued` if at concurrency cap)
/// run in `threads.db`, and returning a single `HostCommand::StartRun` when ready to run.
pub fn run_now(
    profile: &Path,
    routine_id: &str,
    now: i64,
) -> Result<RoutineActionResult, &'static str> {
    run_now_with_tz(profile, routine_id, now, &TzResolver::local())
}

fn run_now_id(obj: &serde_json::Map<String, Value>) -> Result<String, &'static str> {
    check_allowed_keys(obj, RUN_NOW_KEYS)?;
    let id = parse_routine_id(obj.get("routineId").ok_or("invalid_request")?)?;
    if obj
        .get("confirmed")
        .is_some_and(|c| c != &Value::Bool(true))
    {
        return Err("invalid_request");
    }
    Ok(id)
}

/// Reject manual starts before taking a queued one-time run or issuing a
/// starting snapshot. Scheduled dispatches are settled durably below.
pub fn check_standalone_delivery(profile: &Path, data: &Value) -> Result<(), &'static str> {
    if data["action"] != "runNow" {
        return Ok(());
    }
    let id = run_now_id(data.as_object().ok_or("invalid_request")?)?;
    let routines = load_routines_file(profile)?;
    let routine = routines.iter().find(|r| r.id == id).ok_or("not_found")?;
    if routine.raw.get("deliverTo").is_some_and(|v| !v.is_null()) {
        return Err(if Destination::read(routine).is_some() {
            "unsupported_op"
        } else {
            "operation_restricted"
        });
    }
    Ok(())
}

pub(crate) fn run_now_with_tz(
    profile: &Path,
    routine_id: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<RoutineActionResult, &'static str> {
    let mut routines = load_routines_file(profile)?;
    let Some(idx) = routines.iter().position(|r| r.id == routine_id) else {
        return Err("not_found");
    };
    if with_runtime(profile, |rt| rt.deleting.contains(routine_id)) {
        return Err("not_found");
    }

    // Fail closed BEFORE any write if host timezone, metadata, or threads.db cannot be handled.
    let _ = detect_host_time_zone(tz)?;
    let _ = load_routine_agents(profile)?;
    let _ = load_projects(profile)?;
    let _ = CachedLimitsContext::load(profile)?;
    crate::desktop::threads::create_if_missing(profile)?;
    let mut db = open_threads_for_runs_write(profile)?;
    let conn = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let mut active_runs = get_active_runs(&conn)?;
    if active_runs.iter().any(|r| r.routine_id == routine_id) {
        return Err("busy");
    }

    // Claim any owed one-time wait on disk BEFORE persisting the starting run or emitting StartRun.
    let working = active_runs.iter().filter(|r| r.is_working()).count();
    let mut took_owed = false;
    if working < WORKING_RUNS && routines[idx].waiting.is_some() {
        let saved_wait = routines[idx].waiting.clone();
        routines[idx].waiting = None;
        routines[idx].raw.remove("waiting");
        if let Err(err) = save_routines_file(profile, &routines) {
            if let Some((reason, at)) = saved_wait {
                routines[idx].waiting = Some((reason.clone(), at));
                routines[idx]
                    .raw
                    .insert("waiting".into(), json!({ "for": reason, "at": at }));
            }
            return Err(err);
        }
        took_owed = true;
    }

    let mut tick = DispatchTickResult::default();
    let mut routines_dirty = false;
    let mut affected = HashSet::new();
    let run = launch_run(
        profile,
        &conn,
        &mut routines[idx],
        &mut active_runs,
        "manual",
        None,
        1,
        false,
        &mut routines_dirty,
        &mut affected,
        &mut tick,
        now,
    )?;

    if took_owed {
        with_runtime(profile, |rt| {
            if let Some(meta) = rt.run_meta.get_mut(&run.id) {
                meta.took_owed = true;
            }
        });
    }

    if routines_dirty {
        save_routines_file(profile, &routines).map_err(post_commit_err)?;
    }

    conn.commit().map_err(|_| "request_failed")?;
    let snap = snapshot_with_conn_and_runtime(profile, &db, &routines, now, tz)
        .map_err(post_commit_err)?;
    let projected_run = project_run(&run.to_value(), None).ok_or("request_failed")?;
    let mut notifications = tick.notifications;
    if let Some(view) = snap
        .routines
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(routine_id))
    {
        notifications.push(json!({ "event": "changed", "routine": view }));
    }

    Ok(RoutineActionResult {
        response: json!({
            "action": "runNow",
            "routineId": routine_id,
            "run": projected_run,
            "refreshed": true,
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        notifications,
        host_commands: tick.host_commands,
    })
}

/// Cancels an active routine run, matching `RoutinesManager::cancelRun`:
/// - `queued` or pre-session `starting` runs are cancelled natively in `threads.db` and the
///   next queued run is promoted immediately.
/// - `starting | running | waiting` runs with a live `session_id` record cancel intent and
///   return `HostCommand::CancelSession` so the connected host stops the active turn.
pub fn cancel_run(
    profile: &Path,
    routine_id: &str,
    run_id: &str,
    now: i64,
) -> Result<RoutineActionResult, &'static str> {
    cancel_run_with_tz(profile, routine_id, run_id, now, &TzResolver::local())
}

pub(crate) fn cancel_run_with_tz(
    profile: &Path,
    routine_id: &str,
    run_id: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<RoutineActionResult, &'static str> {
    let mut routines = load_routines_file(profile)?;
    if !routines.iter().any(|r| r.id == routine_id) {
        return Err("not_found");
    }

    // Fail closed BEFORE any write if host timezone, metadata, or threads.db cannot be handled.
    let _ = detect_host_time_zone(tz)?;
    let _ = load_routine_agents(profile)?;
    let _ = load_projects(profile)?;
    let cached = CachedLimitsContext::load(profile)?;
    let conn = open_threads_for_runs_write(profile)?;
    let Some(mut run) = get_run_by_id(&conn, run_id)? else {
        return Err("not_found");
    };
    if run.routine_id != routine_id || !run.is_active() {
        return Err("not_found");
    }

    let mut tick = DispatchTickResult::default();
    let mut routines_dirty = false;
    let mut affected = HashSet::from([routine_id.to_owned()]);

    if run.status == "queued" || (run.status == "starting" && run.session_id.is_none()) {
        pause_working_clock(profile, &mut run, now);
        run.status = "cancelled".to_owned();
        run.ended_at = Some(now);
        put_run(&conn, &run)?;
        clear_active_run_memory(profile, &run.id);
        if let Some(proj) = project_run(&run.to_value(), None) {
            tick.notifications
                .push(json!({ "event": "run", "run": proj }));
        }
        // Settle one-time routine if applicable, then promote next queued run.
        settle_finished_once_routine(
            profile,
            &mut routines,
            &run,
            None,
            &mut routines_dirty,
            &mut affected,
            now,
            tz,
        )
        .map_err(post_commit_err)?;
        let deleting = with_runtime(profile, |rt| rt.deleting.clone());
        let mut active_runs = get_active_runs(&conn).map_err(post_commit_err)?;
        promote_queued_runs(
            profile,
            &conn,
            &mut routines,
            &mut active_runs,
            &cached,
            &deleting,
            &mut routines_dirty,
            &mut affected,
            &mut tick,
            now,
            tz,
        )
        .map_err(post_commit_err)?;
        if routines_dirty {
            save_routines_file(profile, &routines).map_err(post_commit_err)?;
        }
    } else {
        let intent = with_runtime(profile, |rt| {
            rt.cancel_intents
                .entry(run.id.clone())
                .or_insert_with(|| "cancelled".to_owned())
                .clone()
        });
        pause_working_clock(profile, &mut run, now);
        put_run(&conn, &run)?;
        if let Some(session_id) = run.session_id.clone() {
            tick.host_commands.push(HostCommand::CancelSession {
                run_id: run.id.clone(),
                routine_id: routine_id.to_owned(),
                session_id,
                intent,
            });
        }
    }

    let snap = snapshot_with_conn_and_runtime(profile, &conn, &routines, now, tz)
        .map_err(post_commit_err)?;
    let mut notifications = tick.notifications;
    for r in &snap.routines {
        if r.get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| affected.contains(id))
        {
            notifications.push(json!({ "event": "changed", "routine": r }));
        }
    }

    Ok(RoutineActionResult {
        response: json!({
            "action": "cancelRun",
            "routineId": routine_id,
            "runId": run_id,
            "refreshed": true,
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        notifications,
        host_commands: tick.host_commands,
    })
}

/// Registers a pending routine-change approval card for native tracking and expiry.
pub fn register_routine_approval(
    profile: &Path,
    session_id: &str,
    entry_id: &str,
    action: &str,
    routine_id: Option<&str>,
    routine_name: &str,
    expires_at: i64,
) -> Result<PendingRoutineApproval, &'static str> {
    if session_id.is_empty()
        || entry_id.is_empty()
        || !matches!(action, "create" | "update" | "delete" | "run")
    {
        return Err("invalid_request");
    }
    let approval = PendingRoutineApproval {
        session_id: session_id.to_owned(),
        entry_id: entry_id.to_owned(),
        action: action.to_owned(),
        routine_id: routine_id.map(str::to_owned),
        routine_name: routine_name.to_owned(),
        expires_at,
        outcome: None,
    };
    with_runtime(profile, |rt| {
        rt.pending_approvals.insert(
            (session_id.to_owned(), entry_id.to_owned()),
            approval.clone(),
        );
    });
    Ok(approval)
}

/// Marks all still-open routine approval cards for `session_id` as `"ended"` (on turn end).
pub fn settle_session_approvals(profile: &Path, session_id: &str) -> usize {
    with_runtime(profile, |rt| {
        let mut settled = 0usize;
        for ((sid, _), approval) in &mut rt.pending_approvals {
            if sid == session_id && approval.outcome.is_none() {
                approval.outcome = Some("ended".to_owned());
                settled += 1;
            }
        }
        settled
    })
}

/// Validates and records a once-only decision (`"confirm"` or `"decline"`) on a pending
/// routine-change approval card, returning `HostCommand::AnswerRoutineChange` for the live host.
pub fn answer_routine_change(
    profile: &Path,
    session_id: &str,
    entry_id: &str,
    decision: &str,
    now: i64,
) -> Result<RoutineActionResult, &'static str> {
    answer_routine_change_with_tz(
        profile,
        session_id,
        entry_id,
        decision,
        now,
        &TzResolver::local(),
    )
}

pub(crate) fn answer_routine_change_with_tz(
    profile: &Path,
    session_id: &str,
    entry_id: &str,
    decision: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<RoutineActionResult, &'static str> {
    if session_id.is_empty()
        || entry_id.is_empty()
        || (decision != "confirm" && decision != "decline")
    {
        return Err("invalid_request");
    }

    // Build snapshot BEFORE mutating approval state so any `needs_host` fails with zero side effects.
    let routines = load_routines_file(profile)?;
    let snap = snapshot_with_runtime(profile, &routines, now, tz)?;

    // Validate once-only semantics if tracked natively.
    with_runtime(profile, |rt| {
        if let Some(approval) = rt
            .pending_approvals
            .get_mut(&(session_id.to_owned(), entry_id.to_owned()))
        {
            if approval.outcome.is_some() || approval.expires_at <= now {
                if approval.outcome.is_none() && approval.expires_at <= now {
                    approval.outcome = Some("expired".to_owned());
                }
                return Err("not_found");
            }
            approval.outcome = Some(if decision == "confirm" {
                "confirmed".to_owned()
            } else {
                "declined".to_owned()
            });
        }
        Ok(())
    })?;

    Ok(RoutineActionResult {
        response: json!({
            "action": "answerChange",
            "sessionId": session_id,
            "entryId": entry_id,
            "decision": decision,
            "refreshed": true,
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        notifications: Vec::new(),
        host_commands: vec![HostCommand::AnswerRoutineChange {
            session_id: session_id.to_owned(),
            entry_id: entry_id.to_owned(),
            decision: decision.to_owned(),
        }],
    })
}

/// Deletes a routine (or begins host-assisted session cleanup when live run sessions exist),
/// matching `RoutinesManager::delete` + `src/agent-host/routines/delete.ts`.
///
/// - If no active live sessions and no existing sessions in `state/sessions.json` belong to
///   this routine: removes `routine_runs` and the routine from `routines.json` atomically now!
/// - If live sessions or existing sessions exist: disables the routine (`enabled = false`,
///   clears `waiting`), cancels any queued runs immediately, and returns `HostCommand::CancelSession`
///   + `HostCommand::DeleteSessions { delete_routine_after: true }`. Call
///   `complete_routine_delete` after the host deletes those sessions.
pub fn delete_routine_with_host(
    profile: &Path,
    routine_id: &str,
    now: i64,
) -> Result<RoutineActionResult, &'static str> {
    delete_routine_with_host_tz(profile, routine_id, now, &TzResolver::local())
}

pub(crate) fn delete_routine_with_host_tz(
    profile: &Path,
    routine_id: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<RoutineActionResult, &'static str> {
    let mut routines = load_routines_file(profile)?;
    let Some(idx) = routines.iter().position(|r| r.id == routine_id) else {
        return Err("not_found");
    };

    // Fail closed BEFORE any write if host timezone or metadata cannot be resolved locally.
    let _ = detect_host_time_zone(tz)?;
    let _ = load_routine_agents(profile)?;
    let _ = load_projects(profile)?;
    let _ = CachedLimitsContext::load(profile)?;
    let sessions = SessionsIndex::load(profile)?;
    let mut host_commands = Vec::new();
    let mut live_session_ids: HashSet<String> = HashSet::new();
    let mut existing_session_ids: Vec<String> = Vec::new();

    let maybe_conn = open_threads_readwrite(profile)?;
    if let Some(ref conn) = maybe_conn
        && sqlite_table_exists(conn, "routine_runs")?
    {
        let active = get_active_runs(conn)?;
        for mut run in active {
            if run.routine_id != routine_id {
                continue;
            }
            if run.status == "queued" || (run.status == "starting" && run.session_id.is_none()) {
                run.status = "cancelled".to_owned();
                run.ended_at = Some(now);
                put_run(conn, &run)?;
                clear_active_run_memory(profile, &run.id);
            } else if let Some(sid) = run.session_id.clone() {
                live_session_ids.insert(sid.clone());
                with_runtime(profile, |rt| {
                    rt.cancel_intents
                        .insert(run.id.clone(), "cancelled".to_owned());
                });
                host_commands.push(HostCommand::CancelSession {
                    run_id: run.id.clone(),
                    routine_id: routine_id.to_owned(),
                    session_id: sid,
                    intent: "cancelled".to_owned(),
                });
            }
        }

        let all_run_sessions = super::runs_db::beyond_run_sessions(conn, routine_id, 0)?;
        let mut seen = HashSet::new();
        for (_run_id, sid) in all_run_sessions {
            if seen.insert(sid.clone())
                && (!sessions.file_exists || sessions.by_id.contains_key(&sid))
            {
                existing_session_ids.push(sid);
            }
        }
        for sid in &live_session_ids {
            if seen.insert(sid.clone()) {
                existing_session_ids.push(sid.clone());
            }
        }
    }

    if !existing_session_ids.is_empty() || !host_commands.is_empty() {
        // Disable routine immediately and clear waiting (`disableRoutineForDelete`).
        let mut r = routines[idx].clone();
        if r.enabled || r.waiting.is_some() {
            r.enabled = false;
            r.waiting = None;
            r.updated_at = now.max(r.updated_at.saturating_add(1));
            r.raw.insert("enabled".into(), Value::Bool(false));
            r.raw.remove("waiting");
            r.raw.insert("updatedAt".into(), json!(r.updated_at));
            routines[idx] = r;
            save_routines_file(profile, &routines)?;
        }
        with_runtime(profile, |rt| {
            rt.deleting.insert(routine_id.to_owned());
        });
        if !existing_session_ids.is_empty() {
            host_commands.push(HostCommand::DeleteSessions {
                routine_id: routine_id.to_owned(),
                session_ids: existing_session_ids,
                delete_routine_after: true,
            });
        }
        let snap = snapshot_with_runtime(profile, &routines, now, tz).map_err(post_commit_err)?;
        let notifications: Vec<Value> = snap
            .routines
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(routine_id))
            .map(|r| vec![json!({ "event": "changed", "routine": r })])
            .unwrap_or_default();
        return Ok(RoutineActionResult {
            response: json!({
                "action": "delete",
                "routineId": routine_id,
                "pendingCleanup": true,
                "refreshed": true,
                "routines": snap.routines,
                "problem": Value::Null,
                "timeZone": snap.time_zone,
                "agents": snap.agents,
                "projects": snap.projects,
            }),
            notifications,
            host_commands,
        });
    }

    // No live sessions remain: finalize deletion immediately!
    complete_routine_delete_with_tz(profile, routine_id, now, tz)
}

/// Finalizes a routine deletion after its run sessions have been deleted on the connected host:
/// removes all `routine_runs` rows in SQLite, removes the routine from `routines.json`, clears
/// in-memory state, and promotes any queued runs of other routines.
pub fn complete_routine_delete(
    profile: &Path,
    routine_id: &str,
    now: i64,
) -> Result<RoutineActionResult, &'static str> {
    complete_routine_delete_with_tz(profile, routine_id, now, &TzResolver::local())
}

pub(crate) fn complete_routine_delete_with_tz(
    profile: &Path,
    routine_id: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<RoutineActionResult, &'static str> {
    let mut routines = load_routines_file(profile)?;
    let Some(idx) = routines.iter().position(|r| r.id == routine_id) else {
        with_runtime(profile, |rt| {
            rt.deleting.remove(routine_id);
        });
        return Err("not_found");
    };

    // Validate host timezone & metadata BEFORE mutating SQLite or routines.json.
    let _ = detect_host_time_zone(tz)?;
    let _ = load_routine_agents(profile)?;
    let _ = load_projects(profile)?;
    let cached = CachedLimitsContext::load(profile)?;
    let maybe_conn = open_threads_readwrite(profile)?;

    routines.remove(idx);

    let mut host_commands = Vec::new();
    let mut notifications = vec![json!({
        "event": "removed",
        "routineId": routine_id,
    })];

    if let Some(mut conn) = maybe_conn
        && sqlite_table_exists(&conn, "routine_runs")?
    {
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| NEEDS_HOST)?;
        delete_runs_for_routine(&tx, routine_id)?;
        save_routines_file(profile, &routines)?;
        tx.commit().map_err(|_| post_commit_err(NEEDS_HOST))?;

        with_runtime(profile, |rt| {
            rt.deleting.remove(routine_id);
        });

        // Promote queued runs of other routines if deleting this routine freed a working slot.
        let deleting = with_runtime(profile, |rt| rt.deleting.clone());
        let mut active_runs = get_active_runs(&conn).map_err(post_commit_err)?;
        let mut routines_dirty = false;
        let mut affected = HashSet::new();
        let mut tick = DispatchTickResult::default();
        promote_queued_runs(
            profile,
            &conn,
            &mut routines,
            &mut active_runs,
            &cached,
            &deleting,
            &mut routines_dirty,
            &mut affected,
            &mut tick,
            now,
            tz,
        )
        .map_err(post_commit_err)?;
        if routines_dirty {
            save_routines_file(profile, &routines).map_err(post_commit_err)?;
        }
        notifications.extend(tick.notifications);
        host_commands.extend(tick.host_commands);
        emit_affected_routine_views(
            profile,
            Some(&conn),
            &routines,
            &affected,
            now,
            tz,
            &mut notifications,
        );
    } else {
        save_routines_file(profile, &routines)?;
        with_runtime(profile, |rt| {
            rt.deleting.remove(routine_id);
        });
    }

    let snap = snapshot_with_runtime(profile, &routines, now, tz).map_err(post_commit_err)?;
    Ok(RoutineActionResult {
        response: json!({
            "action": "delete",
            "routineId": routine_id,
            "refreshed": true,
            "routines": snap.routines,
            "problem": Value::Null,
            "timeZone": snap.time_zone,
            "agents": snap.agents,
            "projects": snap.projects,
        }),
        notifications,
        host_commands,
    })
}

/// Disables all routines bound to `bot_id`, clears their `waiting` state, cancels queued and
/// pre-session starting runs, and returns cancel commands for any live sessions, matching
/// `RoutinesManager::disableForBot`.
pub fn disable_routines_for_bot(
    profile: &Path,
    bot_id: &str,
    now: i64,
) -> Result<DispatchTickResult, &'static str> {
    disable_routines_for_bot_with_tz(profile, bot_id, now, &TzResolver::local())
}

pub(crate) fn disable_routines_for_bot_with_tz(
    profile: &Path,
    bot_id: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<DispatchTickResult, &'static str> {
    let mut routines = load_routines_file(profile)?;
    let cached = CachedLimitsContext::load(profile)?;
    let deleting = with_runtime(profile, |rt| rt.deleting.clone());
    let mut bound_ids = HashSet::new();
    let mut affected = HashSet::new();
    let mut dirty = false;

    for r in &mut routines {
        if r.bot_id.as_deref() != Some(bot_id) || deleting.contains(&r.id) {
            continue;
        }
        bound_ids.insert(r.id.clone());
        if !r.enabled && r.waiting.is_none() {
            continue;
        }
        r.enabled = false;
        r.waiting = None;
        r.updated_at = now.max(r.updated_at.saturating_add(1));
        r.raw.insert("enabled".into(), Value::Bool(false));
        r.raw.remove("waiting");
        r.raw.insert("updatedAt".into(), json!(r.updated_at));
        affected.insert(r.id.clone());
        dirty = true;
    }

    // Open threads.db BEFORE writing routines.json so old/corrupt DB fails closed without side effects.
    let maybe_conn = if !bound_ids.is_empty() {
        open_threads_readwrite(profile)?
    } else {
        None
    };
    let has_runs_table = match maybe_conn.as_ref() {
        Some(c) => sqlite_table_exists(c, "routine_runs")?,
        None => false,
    };

    if dirty {
        save_routines_file(profile, &routines)?;
    }

    let mut out = DispatchTickResult::default();
    if let Some(conn) = maybe_conn
        && has_runs_table
    {
        let mut active_runs = get_active_runs(&conn).map_err(post_commit_err)?;
        for run in &mut active_runs {
            if !bound_ids.contains(&run.routine_id) {
                continue;
            }
            if run.status == "queued" || (run.status == "starting" && run.session_id.is_none()) {
                pause_working_clock(profile, run, now);
                run.status = "cancelled".to_owned();
                run.ended_at = Some(now);
                put_run(&conn, run)?;
                clear_active_run_memory(profile, &run.id);
                affected.insert(run.routine_id.clone());
                if let Some(proj) = project_run(&run.to_value(), None) {
                    out.notifications
                        .push(json!({ "event": "run", "run": proj }));
                }
            }
        }
        let mut active_after = get_active_runs(&conn).map_err(post_commit_err)?;
        let mut routines_dirty = false;
        promote_queued_runs(
            profile,
            &conn,
            &mut routines,
            &mut active_after,
            &cached,
            &deleting,
            &mut routines_dirty,
            &mut affected,
            &mut out,
            now,
            tz,
        )
        .map_err(post_commit_err)?;
        if routines_dirty {
            save_routines_file(profile, &routines).map_err(post_commit_err)?;
        }
        emit_affected_routine_views(
            profile,
            Some(&conn),
            &routines,
            &affected,
            now,
            tz,
            &mut out.notifications,
        );
        out.next_wake_at =
            compute_next_deadline(profile, &routines, &active_after, now, tz, &cached)
                .map_err(post_commit_err)?;
        return Ok(out);
    }

    emit_affected_routine_views(
        profile,
        None,
        &routines,
        &affected,
        now,
        tz,
        &mut out.notifications,
    );
    out.next_wake_at = compute_next_deadline(profile, &routines, &[], now, tz, &cached)
        .map_err(post_commit_err)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Connected-host lifecycle callbacks (sessionCreated, turnStarted, waiting, finish, sessionGone)
// ---------------------------------------------------------------------------

/// Records that the connected host created `session_id` for `run_id`, persisting the binding
/// in `state/threads.db` and returning wire `run` + `changed` notifications.
pub fn record_run_session_created(
    profile: &Path,
    run_id: &str,
    session_id: &str,
    now: i64,
) -> Result<Vec<Value>, &'static str> {
    record_run_session_created_with_tz(profile, run_id, session_id, now, &TzResolver::local())
}

pub(crate) fn record_run_session_created_with_tz(
    profile: &Path,
    run_id: &str,
    session_id: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<Vec<Value>, &'static str> {
    let conn = open_threads_for_runs_write(profile)?;
    let Some(mut run) = get_run_by_id(&conn, run_id)? else {
        return Err("not_found");
    };
    if !run.is_active() || run.session_id.as_deref() == Some(session_id) {
        return Ok(Vec::new());
    }
    run.session_id = Some(session_id.to_owned());
    put_run(&conn, &run)?;

    let mut notifications = Vec::new();
    if let Some(proj) = project_run(&run.to_value(), None) {
        notifications.push(json!({ "event": "run", "run": proj }));
    }
    let routines = load_routines_file(profile)?;
    let affected = HashSet::from([run.routine_id]);
    emit_affected_routine_views(
        profile,
        Some(&conn),
        &routines,
        &affected,
        now,
        tz,
        &mut notifications,
    );
    Ok(notifications)
}

/// Records that a run's agent turn started (`starting -> running`), sets `startedAt` if unset,
/// and resumes the `workingMs` accumulator clock.
pub fn record_run_turn_started(
    profile: &Path,
    run_id: &str,
    now: i64,
) -> Result<Vec<Value>, &'static str> {
    record_run_turn_started_with_tz(profile, run_id, now, &TzResolver::local())
}

pub(crate) fn record_run_turn_started_with_tz(
    profile: &Path,
    run_id: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<Vec<Value>, &'static str> {
    let conn = open_threads_for_runs_write(profile)?;
    let Some(mut run) = get_run_by_id(&conn, run_id)? else {
        return Err("not_found");
    };
    if !run.is_active() || run.status == "waiting" {
        return Ok(Vec::new());
    }
    if with_runtime(profile, |rt| rt.cancel_intents.contains_key(run_id)) {
        return Ok(Vec::new());
    }
    run.status = "running".to_owned();
    if run.started_at.is_none() {
        run.started_at = Some(now);
    }
    with_runtime(profile, |rt| {
        rt.working_since.entry(run.id.clone()).or_insert(now);
    });
    put_run(&conn, &run)?;

    let mut notifications = Vec::new();
    if let Some(proj) = project_run(&run.to_value(), None) {
        notifications.push(json!({ "event": "run", "run": proj }));
    }
    let routines = load_routines_file(profile)?;
    let affected = HashSet::from([run.routine_id]);
    emit_affected_routine_views(
        profile,
        Some(&conn),
        &routines,
        &affected,
        now,
        tz,
        &mut notifications,
    );
    Ok(notifications)
}

/// Transitions an active run into or out of `"waiting"` (approval wait), matching
/// `RoutinesManager::setWaiting`: pauses `workingMs` accumulation while waiting for approval
/// without stopping the total wall-clock time limit!
pub fn record_run_waiting(
    profile: &Path,
    run_id: &str,
    waiting: bool,
    now: i64,
) -> Result<Vec<Value>, &'static str> {
    record_run_waiting_with_tz(profile, run_id, waiting, now, &TzResolver::local())
}

pub(crate) fn record_run_waiting_with_tz(
    profile: &Path,
    run_id: &str,
    waiting: bool,
    now: i64,
    tz: &TzResolver,
) -> Result<Vec<Value>, &'static str> {
    let conn = open_threads_for_runs_write(profile)?;
    let Some(mut run) = get_run_by_id(&conn, run_id)? else {
        return Err("not_found");
    };
    if with_runtime(profile, |rt| rt.cancel_intents.contains_key(run_id)) {
        return Ok(Vec::new());
    }

    if waiting {
        if run.status != "running" && run.status != "starting" {
            return Ok(Vec::new());
        }
        pause_working_clock(profile, &mut run, now);
        run.status = "waiting".to_owned();
        if run.started_at.is_none() {
            run.started_at = Some(now);
        }
    } else {
        if run.status != "waiting" {
            return Ok(Vec::new());
        }
        run.status = "running".to_owned();
        with_runtime(profile, |rt| {
            rt.working_since.entry(run.id.clone()).or_insert(now);
        });
    }
    put_run(&conn, &run)?;

    let mut notifications = Vec::new();
    if let Some(proj) = project_run(&run.to_value(), None) {
        notifications.push(json!({ "event": "run", "run": proj }));
    }
    let routines = load_routines_file(profile)?;
    let affected = HashSet::from([run.routine_id]);
    emit_affected_routine_views(
        profile,
        Some(&conn),
        &routines,
        &affected,
        now,
        tz,
        &mut notifications,
    );
    Ok(notifications)
}

/// Settles a finished run in `state/threads.db`, updates `once` routine auto-disable or
/// `waiting` state in `state/routines.json`, plans old-run session cleanup, promotes queued
/// runs up to `WORKING_RUNS`, and reviews persisted one-time waits.
pub fn finish_run(
    profile: &Path,
    run_id: &str,
    outcome: RunCompletion,
    now: i64,
) -> Result<DispatchTickResult, &'static str> {
    finish_run_with_tz(profile, run_id, outcome, now, &TzResolver::local())
}

pub(crate) fn finish_run_with_tz(
    profile: &Path,
    run_id: &str,
    outcome: RunCompletion,
    now: i64,
    tz: &TzResolver,
) -> Result<DispatchTickResult, &'static str> {
    let conn = open_threads_for_runs_write(profile)?;
    let Some(mut run) = get_run_by_id(&conn, run_id)? else {
        return Err("not_found");
    };
    if !run.is_active() {
        return Ok(DispatchTickResult::default());
    }

    let refused = if outcome.channel_unavailable {
        if run.status != "starting" || run.session_id.is_some() || outcome.status != "failed" {
            return Err("conflict");
        }
        let current = load_routines_file(profile)?
            .iter()
            .find(|r| r.id == run.routine_id)
            .and_then(Destination::read);
        let captured = with_runtime(profile, |rt| {
            rt.run_meta
                .get(run_id)
                .and_then(|meta| meta.destination.clone())
        });
        captured.filter(|target| current.as_ref() == Some(target))
    } else {
        None
    };
    let intent = with_runtime(profile, |rt| rt.cancel_intents.remove(run_id));
    pause_working_clock(profile, &mut run, now);
    let final_status = intent.unwrap_or_else(|| {
        if super::runs_db::is_valid_status(&outcome.status) {
            outcome.status.clone()
        } else {
            "failed".to_owned()
        }
    });
    run.status = final_status;
    if outcome.reason.is_some() {
        run.reason = outcome.reason.clone();
    }
    run.ended_at = Some(now);
    run.stop_reason = outcome.stop_reason;
    run.error = outcome.error;
    run.output = cut_run_output(outcome.output.as_deref());
    run.usage = outcome.usage;
    run.changed_files = outcome.changed_files;
    run.seen = outcome.seen;
    if run.status == "failed" && outcome.channel_unavailable {
        if let Some(target) = refused {
            run.delivery = Some(target.failed(now));
        } else {
            run.error = Some(json!({"message":"routine_delivery_changed"}));
        }
    }
    put_run(&conn, &run)?;

    let mut out = DispatchTickResult::default();
    if let Some(proj) = project_run(&run.to_value(), None) {
        out.notifications
            .push(json!({ "event": "run", "run": proj }));
    }

    let mut routines = load_routines_file(profile)?;
    let mut routines_dirty = false;
    let mut affected = HashSet::from([run.routine_id.clone()]);

    settle_finished_once_routine(
        profile,
        &mut routines,
        &run,
        outcome.bot_wait_reason.as_deref(),
        &mut routines_dirty,
        &mut affected,
        now,
        tz,
    )?;
    clear_active_run_memory(profile, &run.id);

    // Plan old-run session trimming for this routine.
    if let Some(routine) = routines.iter().find(|r| r.id == run.routine_id) {
        let kept = if routine.keep_all_run_sessions {
            None
        } else {
            Some(routine.kept_run_sessions.max(0) as usize)
        };
        let plan = apply_stale_cleanup_and_plan_in_conn(profile, &conn, &routine.id, kept)?;
        if !plan.sessions_to_delete.is_empty() {
            out.host_commands.push(HostCommand::DeleteSessions {
                routine_id: routine.id.clone(),
                session_ids: plan.sessions_to_delete,
                delete_routine_after: false,
            });
        }
    }

    let cached = CachedLimitsContext::load(profile)?;
    let deleting = with_runtime(profile, |rt| rt.deleting.clone());
    let mut active_runs = get_active_runs(&conn)?;

    // Promote queued runs and (when not skipped) review one-time waits.
    promote_queued_runs(
        profile,
        &conn,
        &mut routines,
        &mut active_runs,
        &cached,
        &deleting,
        &mut routines_dirty,
        &mut affected,
        &mut out,
        now,
        tz,
    )?;
    if run.status != "skipped" {
        review_one_time_waits(
            profile,
            &conn,
            &mut routines,
            &mut active_runs,
            &cached,
            &deleting,
            &mut routines_dirty,
            &mut affected,
            &mut out,
            now,
            tz,
        )?;
    }

    if routines_dirty {
        save_routines_file(profile, &routines)?;
    }

    emit_affected_routine_views(
        profile,
        Some(&conn),
        &routines,
        &affected,
        now,
        tz,
        &mut out.notifications,
    );
    out.next_wake_at = compute_next_deadline(profile, &routines, &active_runs, now, tz, &cached)
        .map_err(post_commit_err)?;
    Ok(out)
}

/// Returns the active persisted run bound to `session_id`, if any (read-only).
pub fn active_run_for_session(
    profile: &Path,
    session_id: &str,
) -> Result<Option<PersistedRun>, &'static str> {
    let Some(conn) = open_threads_readonly(profile)? else {
        return Ok(None);
    };
    let active = get_active_runs(&conn)?;
    Ok(active
        .into_iter()
        .find(|r| r.session_id.as_deref() == Some(session_id)))
}

/// Handles an archived session by cancelling any active run bound to `session_id`,
/// matching `RoutinesManager::sessionArchived`.
pub fn record_session_archived(
    profile: &Path,
    session_id: &str,
    now: i64,
) -> Result<DispatchTickResult, &'static str> {
    record_session_archived_with_tz(profile, session_id, now, &TzResolver::local())
}

pub(crate) fn record_session_archived_with_tz(
    profile: &Path,
    session_id: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<DispatchTickResult, &'static str> {
    let Some(run) = active_run_for_session(profile, session_id)? else {
        return Ok(DispatchTickResult::default());
    };
    if with_runtime(profile, |rt| rt.deleting.contains(&run.routine_id)) {
        return Ok(DispatchTickResult::default());
    }
    finish_run_with_tz(
        profile,
        &run.id,
        RunCompletion {
            status: "cancelled".to_owned(),
            ..RunCompletion::default()
        },
        now,
        tz,
    )
}

/// A worker must own the run from launch when its completion will delete
/// sessions. Starting the worker after completion cannot replay retention.
pub fn requires_session_cleanup(profile: &Path, routine_id: &str) -> Result<bool, &'static str> {
    let routines = load_routines_file(profile)?;
    let routine = routines
        .iter()
        .find(|r| r.id == routine_id)
        .ok_or("not_found")?;
    if routine.keep_all_run_sessions {
        return Ok(false);
    }
    let remaining = routine.kept_run_sessions.saturating_sub(1).max(0) as usize;
    let plan = plan_old_run_cleanup(profile, routine_id, Some(remaining))?;
    Ok(!plan.sessions_to_delete.is_empty())
}

/// Returns how many historical run sessions would be deleted if `routine_id` kept at most
/// `kept_run_sessions` runs, matching `RoutinesManager::countRemoved`.
pub fn count_removed_run_sessions(
    profile: &Path,
    routine_id: &str,
    kept_run_sessions: i64,
) -> Result<usize, &'static str> {
    if with_runtime(profile, |rt| rt.deleting.contains(routine_id)) {
        return Err("not_found");
    }
    let routines = load_routines_file(profile)?;
    if !routines.iter().any(|r| r.id == routine_id) {
        return Err("not_found");
    }
    let kept = parse_kept_run_sessions_field(&json!(kept_run_sessions))?;
    let plan = plan_old_run_cleanup(profile, routine_id, Some(kept as usize))?;
    Ok(plan.sessions_to_delete.len() + plan.stale_missing_session_ids.len())
}

/// Handles a deleted session: interrupts any active run referencing `session_id` (clearing
/// its `sessionId`) and clears `sessionId` from all historical `routine_runs` records,
/// matching `RoutinesManager::sessionGone`.
pub fn record_session_gone(
    profile: &Path,
    session_id: &str,
    now: i64,
) -> Result<DispatchTickResult, &'static str> {
    record_session_gone_with_tz(profile, session_id, now, &TzResolver::local())
}

pub(crate) fn record_session_gone_with_tz(
    profile: &Path,
    session_id: &str,
    now: i64,
    tz: &TzResolver,
) -> Result<DispatchTickResult, &'static str> {
    let mut out = DispatchTickResult::default();
    let Some(conn) = open_threads_readwrite(profile)? else {
        return Ok(out);
    };
    if !sqlite_table_exists(&conn, "routine_runs")? {
        return Ok(out);
    }

    let active_matching: Vec<PersistedRun> = get_active_runs(&conn)?
        .into_iter()
        .filter(|r| r.session_id.as_deref() == Some(session_id))
        .collect();
    for mut run in active_matching {
        run.session_id = None;
        put_run(&conn, &run)?;
        let res = finish_run_with_tz(
            profile,
            &run.id,
            RunCompletion {
                status: "interrupted".to_owned(),
                ..RunCompletion::default()
            },
            now,
            tz,
        )?;
        out.dispatches.extend(res.dispatches);
        out.host_commands.extend(res.host_commands);
        out.pause_events.extend(res.pause_events);
        out.notifications.extend(res.notifications);
    }

    let cleared = clear_session_in_conn(&conn, session_id)?;
    let mut affected = HashSet::new();
    for run in cleared {
        affected.insert(run.routine_id.clone());
        if let Some(proj) = project_run(&run.to_value(), None) {
            out.notifications
                .push(json!({ "event": "run", "run": proj }));
        }
    }

    let routines = load_routines_file(profile)?;
    emit_affected_routine_views(
        profile,
        Some(&conn),
        &routines,
        &affected,
        now,
        tz,
        &mut out.notifications,
    );
    let cached = CachedLimitsContext::load(profile).map_err(post_commit_err)?;
    let active_after = get_active_runs(&conn).map_err(post_commit_err)?;
    out.next_wake_at = compute_next_deadline(profile, &routines, &active_after, now, tz, &cached)
        .map_err(post_commit_err)?;
    Ok(out)
}

/// Records the delivery outcome of a completed routine run in `state/threads.db`,
/// matching `ThreadDb::routineDeliver`.
pub fn record_run_delivery(
    profile: &Path,
    run_id: &str,
    delivery: Value,
) -> Result<Option<Value>, &'static str> {
    let conn = open_threads_for_runs_write(profile)?;
    let updated = deliver_in_conn(&conn, run_id, delivery)?;
    Ok(updated.and_then(|r| project_run(&r.to_value(), None)))
}

/// Computes which old run sessions of `routine_id` exceed `kept_override` (or the routine's
/// `keptRunSessions`), clears any stale missing session IDs directly from `threads.db`, and
/// returns the cleanup plan (with unheld existing `sessions_to_delete` oldest-first).
pub fn plan_and_prune_old_runs(
    profile: &Path,
    routine_id: &str,
    kept_override: Option<usize>,
) -> Result<OldRunCleanupPlan, &'static str> {
    let routines = load_routines_file(profile)?;
    let Some(routine) = routines.iter().find(|r| r.id == routine_id) else {
        return Err("not_found");
    };
    let kept = match kept_override {
        Some(k) => Some(k),
        None if routine.keep_all_run_sessions => None,
        None => Some(routine.kept_run_sessions.max(0) as usize),
    };
    apply_stale_cleanup_and_plan(profile, routine_id, kept)
}

// ---------------------------------------------------------------------------
// Plan-limit updates & pause/resume (`RoutinesManager::limitsChanged` parity)
// ---------------------------------------------------------------------------

/// Applies fresh plan limits for `agent_id` (pushed by the connected host), lifting/updating
/// existing pauses, beginning new pauses if any window holds back an enabled routine's model
/// (skipping queued non-manual runs on that model), and reviewing one-time waits.
pub fn update_agent_limits(
    profile: &Path,
    agent_id: &str,
    limits: Vec<PlanLimit>,
    now: i64,
) -> Result<DispatchTickResult, &'static str> {
    update_agent_limits_with_tz(profile, agent_id, limits, now, &TzResolver::local())
}

pub(crate) fn update_agent_limits_with_tz(
    profile: &Path,
    agent_id: &str,
    limits: Vec<PlanLimit>,
    now: i64,
    tz: &TzResolver,
) -> Result<DispatchTickResult, &'static str> {
    // Load persisted state BEFORE updating in-memory runtime limits so errors have zero side effects.
    let mut routines = load_routines_file(profile)?;
    let cached = CachedLimitsContext::load(profile)?;
    let maybe_conn = open_threads_readwrite(profile)?;
    let has_runs_table = match maybe_conn.as_ref() {
        Some(c) => sqlite_table_exists(c, "routine_runs")?,
        None => false,
    };
    let mut active_runs = match maybe_conn.as_ref() {
        Some(c) if has_runs_table => get_active_runs(c)?,
        _ => Vec::new(),
    };

    with_runtime(profile, |rt| {
        rt.live_limits.insert(agent_id.to_owned(), limits);
        rt.limits_read_at.insert(agent_id.to_owned(), now);
    });

    let mut out = DispatchTickResult::default();
    let mut affected = HashSet::new();
    let mut routines_dirty = false;

    let existing_pauses: Vec<LimitPause> = with_runtime(profile, |rt| {
        rt.pauses
            .values()
            .filter(|p| p.agent_id == agent_id)
            .cloned()
            .collect()
    });

    let eff_limits = effective_limits_for(profile, agent_id, &cached);
    let model_opt = cached.model_options.get(agent_id);
    let mut any_lifted = false;

    for current in existing_pauses {
        let holding = if bypasses_official_limits(
            agent_id,
            current.model.as_deref(),
            &cached.official_disabled,
        ) {
            Vec::new()
        } else {
            unattended_limits(&eff_limits, model_opt, current.model.as_deref(), now)
        };
        let next_limit = longest_hold(&holding, current.since);
        let key = (agent_id.to_owned(), current.model.clone());
        match next_limit {
            None => {
                // Skip occurrences that came due before the pause lifted, up to min(now, until - 1).
                let through = now.min(current.until.saturating_sub(1));
                if let Some(ref conn) = maybe_conn
                    && has_runs_table
                {
                    skip_paused_times_for(
                        conn,
                        &mut routines,
                        &cached,
                        &current,
                        through,
                        &mut routines_dirty,
                        &mut affected,
                        &mut out,
                        now,
                        tz,
                    )?;
                }
                with_runtime(profile, |rt| {
                    rt.pauses.remove(&key);
                });
                any_lifted = true;
                mark_routines_of_agent_model(
                    &routines,
                    &cached,
                    agent_id,
                    current.model.as_deref(),
                    &mut affected,
                );
                out.pause_events.push(PauseEvent {
                    agent_id: agent_id.to_owned(),
                    model: current.model.clone(),
                    pause: None,
                    change: PauseChange::Lifted,
                });
            }
            Some(limit) => {
                let until = hold_until(limit, current.since);
                if same_pause_window(&current, limit, until) {
                    continue;
                }
                let updated = LimitPause {
                    window: limit.window.clone(),
                    label: limit.label.clone(),
                    used_percent: limit.used_percent,
                    resets_at: limit.resets_at,
                    state: limit.state.clone(),
                    until,
                    ..current.clone()
                };
                with_runtime(profile, |rt| {
                    rt.pauses.insert(key, updated.clone());
                });
                mark_routines_of_agent_model(
                    &routines,
                    &cached,
                    agent_id,
                    current.model.as_deref(),
                    &mut affected,
                );
                out.pause_events.push(PauseEvent {
                    agent_id: agent_id.to_owned(),
                    model: current.model.clone(),
                    pause: Some(updated),
                    change: PauseChange::Changed,
                });
            }
        }
    }

    // Check enabled routines of `agent_id` for newly holding windows.
    let mut models: Vec<Option<String>> = Vec::new();
    for r in &routines {
        if r.enabled && r.agent_id == agent_id {
            let m = routine_model_of(r, &cached);
            if !models.contains(&m) {
                models.push(m);
            }
        }
    }
    for model in models {
        let key = (agent_id.to_owned(), model.clone());
        let already = with_runtime(profile, |rt| rt.pauses.contains_key(&key));
        if already
            || bypasses_official_limits(agent_id, model.as_deref(), &cached.official_disabled)
        {
            continue;
        }
        let holding = unattended_limits(&eff_limits, model_opt, model.as_deref(), now);
        if let Some(limit) = longest_hold(&holding, now) {
            let pause = pause_from_limit(agent_id, model.as_deref(), limit, now);
            with_runtime(profile, |rt| {
                rt.pauses.insert(key, pause.clone());
            });
            if let Some(ref conn) = maybe_conn
                && has_runs_table
            {
                skip_queued_runs_for_pause(
                    profile,
                    conn,
                    &mut routines,
                    &mut active_runs,
                    &cached,
                    &pause,
                    &mut routines_dirty,
                    &mut affected,
                    &mut out,
                    now,
                    tz,
                )?;
            }
            mark_routines_of_agent_model(
                &routines,
                &cached,
                agent_id,
                model.as_deref(),
                &mut affected,
            );
            out.pause_events.push(PauseEvent {
                agent_id: agent_id.to_owned(),
                model: model.clone(),
                pause: Some(pause),
                change: PauseChange::Began,
            });
        }
    }

    // If any pause lifted, review persisted one-time waits and queued runs.
    if any_lifted
        && let Some(ref conn) = maybe_conn
        && has_runs_table
    {
        let deleting = with_runtime(profile, |rt| rt.deleting.clone());
        review_one_time_waits(
            profile,
            conn,
            &mut routines,
            &mut active_runs,
            &cached,
            &deleting,
            &mut routines_dirty,
            &mut affected,
            &mut out,
            now,
            tz,
        )?;
        promote_queued_runs(
            profile,
            conn,
            &mut routines,
            &mut active_runs,
            &cached,
            &deleting,
            &mut routines_dirty,
            &mut affected,
            &mut out,
            now,
            tz,
        )?;
    }

    if routines_dirty {
        save_routines_file(profile, &routines)?;
    }

    emit_affected_routine_views(
        profile,
        maybe_conn.as_ref().filter(|_| has_runs_table),
        &routines,
        &affected,
        now,
        tz,
        &mut out.notifications,
    );
    out.next_wake_at = compute_next_deadline(profile, &routines, &active_runs, now, tz, &cached)
        .map_err(post_commit_err)?;
    Ok(out)
}

/// Returns a snapshot of currently active plan-limit pauses for `profile`.
pub fn active_pauses(profile: &Path) -> Vec<LimitPause> {
    with_runtime(profile, |rt| rt.pauses.values().cloned().collect())
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn routine_model_of(r: &StoredRoutine, cached: &CachedLimitsContext) -> Option<String> {
    let raw_opts = r
        .raw
        .get("options")
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    resolve_routine_model(raw_opts, cached.model_options.get(&r.agent_id))
}

fn effective_limits_for(
    profile: &Path,
    agent_id: &str,
    cached: &CachedLimitsContext,
) -> Vec<PlanLimit> {
    if let Some(live) = with_runtime(profile, |rt| rt.live_limits.get(agent_id).cloned()) {
        return live;
    }
    cached.limits.get(agent_id).cloned().unwrap_or_default()
}

fn mark_routines_of_agent_model(
    routines: &[StoredRoutine],
    cached: &CachedLimitsContext,
    agent_id: &str,
    model: Option<&str>,
    affected: &mut HashSet<String>,
) {
    for r in routines {
        if r.agent_id == agent_id && routine_model_of(r, cached).as_deref() == model {
            affected.insert(r.id.clone());
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn check_or_begin_plan_pause(
    profile: &Path,
    routines: &mut [StoredRoutine],
    routine_idx: usize,
    cached: &CachedLimitsContext,
    conn: &Connection,
    active_runs: &mut Vec<PersistedRun>,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    out: &mut DispatchTickResult,
    now: i64,
    tz: &TzResolver,
) -> Result<bool, &'static str> {
    let agent_id = routines[routine_idx].agent_id.clone();
    let model = routine_model_of(&routines[routine_idx], cached);
    if bypasses_official_limits(&agent_id, model.as_deref(), &cached.official_disabled) {
        return Ok(false);
    }
    let key = (agent_id.clone(), model.clone());
    if with_runtime(profile, |rt| rt.pauses.contains_key(&key)) {
        return Ok(true);
    }
    let eff = effective_limits_for(profile, &agent_id, cached);
    let last_read = with_runtime(profile, |rt| {
        rt.limits_read_at.get(&agent_id).copied().unwrap_or(0)
    });
    if limits_stale(&eff, last_read, now) {
        return Ok(false);
    }
    let holding = unattended_limits(
        &eff,
        cached.model_options.get(&agent_id),
        model.as_deref(),
        now,
    );
    let Some(limit) = longest_hold(&holding, now) else {
        return Ok(false);
    };
    let pause = pause_from_limit(&agent_id, model.as_deref(), limit, now);
    with_runtime(profile, |rt| {
        rt.pauses.insert(key, pause.clone());
    });
    // Skip queued non-manual runs on this (agent, model).
    skip_queued_runs_for_pause(
        profile,
        conn,
        routines,
        active_runs,
        cached,
        &pause,
        routines_dirty,
        affected,
        out,
        now,
        tz,
    )?;
    mark_routines_of_agent_model(routines, cached, &agent_id, model.as_deref(), affected);
    out.pause_events.push(PauseEvent {
        agent_id,
        model,
        pause: Some(pause),
        change: PauseChange::Began,
    });
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn skip_queued_runs_for_pause(
    profile: &Path,
    conn: &Connection,
    routines: &mut [StoredRoutine],
    active_runs: &mut Vec<PersistedRun>,
    cached: &CachedLimitsContext,
    pause: &LimitPause,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    out: &mut DispatchTickResult,
    now: i64,
    tz: &TzResolver,
) -> Result<(), &'static str> {
    let mut remaining = Vec::with_capacity(active_runs.len());
    for mut run in active_runs.drain(..) {
        if run.status == "queued" && run.trigger != "manual" {
            let matches_pause = routines
                .iter()
                .find(|r| r.id == run.routine_id)
                .is_some_and(|r| {
                    r.agent_id == pause.agent_id && routine_model_of(r, cached) == pause.model
                });
            if matches_pause {
                run.status = "skipped".to_owned();
                run.reason = Some("plan_limit".to_owned());
                run.session_id = None;
                run.started_at = None;
                run.ended_at = Some(now);
                run.working_ms = 0;
                run.seen = false;
                put_run(conn, &run)?;
                clear_active_run_memory(profile, &run.id);
                affected.insert(run.routine_id.clone());
                if let Some(proj) = project_run(&run.to_value(), None) {
                    out.notifications
                        .push(json!({ "event": "run", "run": proj }));
                }
                settle_finished_once_routine(
                    profile,
                    routines,
                    &run,
                    None,
                    routines_dirty,
                    affected,
                    now,
                    tz,
                )?;
                continue;
            }
        }
        remaining.push(run);
    }
    *active_runs = remaining;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn process_expired_pauses(
    profile: &Path,
    conn: &Connection,
    routines: &mut [StoredRoutine],
    _active_runs: &mut [PersistedRun],
    cached: &CachedLimitsContext,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    out: &mut DispatchTickResult,
    now: i64,
    tz: &TzResolver,
) -> Result<(), &'static str> {
    let expired: Vec<LimitPause> = with_runtime(profile, |rt| {
        rt.pauses
            .values()
            .filter(|p| p.until <= now)
            .cloned()
            .collect()
    });
    if expired.is_empty() {
        return Ok(());
    }

    // 1. Account for every occurrence that came due while each expired pause held (up to until - 1).
    for pause in &expired {
        skip_paused_times_for(
            conn,
            routines,
            cached,
            pause,
            pause.until.saturating_sub(1),
            routines_dirty,
            affected,
            out,
            now,
            tz,
        )?;
    }

    // 2. Lift or renew each expired pause and request fresh plan limits from the host.
    let mut refreshed_agents = HashSet::new();
    for pause in expired {
        let key = (pause.agent_id.clone(), pause.model.clone());
        let eff = effective_limits_for(profile, &pause.agent_id, cached);
        let holding = if bypasses_official_limits(
            &pause.agent_id,
            pause.model.as_deref(),
            &cached.official_disabled,
        ) {
            Vec::new()
        } else {
            unattended_limits(
                &eff,
                cached.model_options.get(&pause.agent_id),
                pause.model.as_deref(),
                now,
            )
        };
        if let Some(limit) = longest_hold(&holding, now) {
            let next = pause_from_limit(&pause.agent_id, pause.model.as_deref(), limit, now);
            with_runtime(profile, |rt| {
                rt.pauses.insert(key, next.clone());
            });
            out.pause_events.push(PauseEvent {
                agent_id: pause.agent_id.clone(),
                model: pause.model.clone(),
                pause: Some(next),
                change: PauseChange::TimeUp,
            });
        } else {
            with_runtime(profile, |rt| {
                rt.pauses.remove(&key);
            });
            out.pause_events.push(PauseEvent {
                agent_id: pause.agent_id.clone(),
                model: pause.model.clone(),
                pause: None,
                change: PauseChange::TimeUp,
            });
        }
        mark_routines_of_agent_model(
            routines,
            cached,
            &pause.agent_id,
            pause.model.as_deref(),
            affected,
        );
        if refreshed_agents.insert(pause.agent_id.clone()) {
            out.host_commands.push(HostCommand::RefreshAgentLimits {
                agent_id: pause.agent_id,
            });
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn skip_paused_times_for(
    conn: &Connection,
    routines: &mut [StoredRoutine],
    cached: &CachedLimitsContext,
    pause: &LimitPause,
    through: i64,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    out: &mut DispatchTickResult,
    now: i64,
    tz: &TzResolver,
) -> Result<(), &'static str> {
    for routine in routines.iter_mut() {
        if !routine.enabled
            || routine.agent_id != pause.agent_id
            || routine_model_of(routine, cached) != pause.model
        {
            continue;
        }
        let Some(span) =
            occurrences_between(&routine.schedule, routine.checked_through, through, tz)?
        else {
            continue;
        };
        if span.last.at > routine.checked_through {
            routine.checked_through = span.last.at;
            routine
                .raw
                .insert("checkedThrough".into(), json!(span.last.at));
            *routines_dirty = true;
        }
        record_skipped_run(
            conn,
            routine,
            span.first.at,
            span.count as i64,
            "plan_limit",
            routines_dirty,
            affected,
            out,
            now,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn record_skipped_run(
    conn: &Connection,
    routine: &mut StoredRoutine,
    at: i64,
    count: i64,
    reason: &str,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    out: &mut DispatchTickResult,
    now: i64,
) -> Result<(), &'static str> {
    // Consecutive skips for the same reason merge into one run record, incrementing `count`.
    let merged = match get_latest_run(conn, &routine.id)? {
        Some(mut prev)
            if prev.status == "skipped"
                && prev.reason.as_deref() == Some(reason)
                && prev.ended_at.is_some() =>
        {
            prev.count = prev.count.saturating_add(count.max(1));
            prev.ended_at = Some(now);
            prev
        }
        _ => PersistedRun {
            id: new_run_id()?,
            routine_id: routine.id.clone(),
            trigger: "schedule".to_owned(),
            scheduled_for: Some(at),
            count: count.max(1),
            status: "skipped".to_owned(),
            reason: Some(reason.to_owned()),
            session_id: None,
            started_at: None,
            ended_at: Some(now),
            working_ms: 0,
            stop_reason: None,
            error: None,
            output: None,
            usage: None,
            changed_files: Vec::new(),
            seen: false,
            delivery: None,
        },
    };
    put_run(conn, &merged)?;
    affected.insert(routine.id.clone());
    if let Some(proj) = project_run(&merged.to_value(), None) {
        out.notifications
            .push(json!({ "event": "run", "run": proj }));
    }

    // A one-time routine that was skipped for a transient reason owes that run (`waiting`).
    if matches!(routine.schedule, ParsedSchedule::Once { .. })
        && matches!(
            reason,
            "plan_limit" | "overlap" | "bot_slots" | "bot_daily" | "storage"
        )
    {
        let wait_at = routine.waiting.as_ref().map_or(at, |(_, prev_at)| *prev_at);
        if routine.waiting.as_ref().map(|(r, t)| (r.as_str(), *t)) != Some((reason, wait_at)) {
            routine.waiting = Some((reason.to_owned(), wait_at));
            routine
                .raw
                .insert("waiting".into(), json!({ "for": reason, "at": wait_at }));
            *routines_dirty = true;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn launch_run(
    profile: &Path,
    conn: &Connection,
    routine: &mut StoredRoutine,
    active_runs: &mut Vec<PersistedRun>,
    trigger: &str,
    scheduled_for: Option<i64>,
    count: i64,
    take_owed_wait: bool,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    out: &mut DispatchTickResult,
    now: i64,
) -> Result<PersistedRun, &'static str> {
    let working = active_runs.iter().filter(|r| r.is_working()).count();
    let starting_now = working < WORKING_RUNS;
    let status = if starting_now { "starting" } else { "queued" };

    let mut took_owed = false;
    if starting_now && take_owed_wait && routine.waiting.is_some() {
        routine.waiting = None;
        routine.raw.remove("waiting");
        *routines_dirty = true;
        took_owed = true;
    }

    let run = PersistedRun {
        id: new_run_id()?,
        routine_id: routine.id.clone(),
        trigger: trigger.to_owned(),
        scheduled_for,
        count: count.max(1),
        status: status.to_owned(),
        reason: None,
        session_id: None,
        started_at: starting_now.then_some(now),
        ended_at: None,
        working_ms: 0,
        stop_reason: None,
        error: None,
        output: None,
        usage: None,
        changed_files: Vec::new(),
        seen: false,
        delivery: None,
    };

    put_run(conn, &run)?;
    out.claims.push(RoutineClaim {
        run_id: run.id.clone(),
        routine_id: run.routine_id.clone(),
    });
    active_runs.push(run.clone());
    affected.insert(routine.id.clone());

    with_runtime(profile, |rt| {
        rt.run_meta.insert(
            run.id.clone(),
            ActiveRunMeta {
                destination: Destination::read(routine),
                schedule: routine.schedule.clone(),
                took_owed,
                bot_time_limit_minutes: None,
            },
        );
    });

    if let Some(proj) = project_run(&run.to_value(), None) {
        out.notifications
            .push(json!({ "event": "run", "run": proj }));
    }

    if starting_now {
        emit_once_execution_dispatch(profile, routine, &run, out);
    }

    Ok(run)
}

fn emit_once_execution_dispatch(
    profile: &Path,
    routine: &StoredRoutine,
    run: &PersistedRun,
    out: &mut DispatchTickResult,
) {
    let first_dispatch = with_runtime(profile, |rt| rt.dispatched_run_ids.insert(run.id.clone()));
    if !first_dispatch {
        return;
    }
    let projected_run = project_run(&run.to_value(), None).unwrap_or_else(|| run.to_value());
    let dispatch = RoutineExecutionDispatch {
        run_id: run.id.clone(),
        routine_id: routine.id.clone(),
        routine_name: routine.name.clone(),
        trigger: run.trigger.clone(),
        scheduled_for: run.scheduled_for,
        count: run.count,
        agent_id: routine.agent_id.clone(),
        project_path: routine.project_path.clone(),
        read_roots: routine.read_roots.clone(),
        bot_id: routine.bot_id.clone(),
        inherit_bot_agent: routine.inherit_bot_agent,
        prompt: routine.prompt.clone(),
        options: routine
            .raw
            .get("options")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
        scope: routine.scope.to_value(),
        permission_mode: routine.permission_mode.clone(),
        allow_subsessions: routine.allow_subsessions,
        report_policy: routine.report_policy.clone(),
        time_limit_minutes: routine.time_limit_minutes,
        hold: routine.raw.get("hold").cloned(),
        started_outside: routine.raw.get("startedOutside") == Some(&Value::Bool(true)),
        requires_delivery: routine.raw.get("deliverTo").is_some_and(|v| !v.is_null()),
        run: projected_run,
    };
    out.host_commands
        .push(HostCommand::StartRun(dispatch.clone()));
    out.dispatches.push(dispatch);
}

#[allow(clippy::too_many_arguments)]
fn review_one_time_waits(
    profile: &Path,
    conn: &Connection,
    routines: &mut [StoredRoutine],
    active_runs: &mut Vec<PersistedRun>,
    cached: &CachedLimitsContext,
    deleting: &HashSet<String>,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    out: &mut DispatchTickResult,
    now: i64,
    tz: &TzResolver,
) -> Result<(), &'static str> {
    let mut owing: Vec<(usize, i64, i64)> = routines
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            if !r.enabled || deleting.contains(&r.id) {
                return None;
            }
            let (_, at) = r.waiting.as_ref()?;
            Some((i, *at, r.created_at))
        })
        .collect();
    owing.sort_by_key(|&(_, at, created_at)| (at, created_at));

    for (idx, wait_at, _) in owing {
        let rid = routines[idx].id.clone();
        if active_runs.iter().any(|r| r.routine_id == rid) {
            continue;
        }
        let model = routine_model_of(&routines[idx], cached);
        let paused = !bypasses_official_limits(
            &routines[idx].agent_id,
            model.as_deref(),
            &cached.official_disabled,
        ) && with_runtime(profile, |rt| {
            rt.pauses
                .contains_key(&(routines[idx].agent_id.clone(), model.clone()))
        });
        if paused {
            continue;
        }
        // Only claim `waiting` on disk when a working slot is free (or queue it while keeping wait
        // until it actually transitions to `starting`).
        let working = active_runs.iter().filter(|r| r.is_working()).count();
        if working < WORKING_RUNS {
            let saved_wait = routines[idx].waiting.clone();
            routines[idx].waiting = None;
            routines[idx].raw.remove("waiting");
            if let Err(err) = save_routines_file(profile, routines) {
                // Restore waiting in memory if disk save failed; never dispatch unwritten wait!
                if let Some((reason, at)) = saved_wait {
                    routines[idx].waiting = Some((reason.clone(), at));
                    routines[idx]
                        .raw
                        .insert("waiting".into(), json!({ "for": reason, "at": at }));
                }
                return Err(err);
            }
            *routines_dirty = false;
            let _ = launch_run(
                profile,
                conn,
                &mut routines[idx],
                active_runs,
                "catch-up",
                Some(wait_at),
                1,
                false,
                routines_dirty,
                affected,
                out,
                now,
            )?;
            // Mark took_owed on the newly launched run so finishing disables the once routine.
            if let Some(last) = active_runs.last() {
                with_runtime(profile, |rt| {
                    if let Some(meta) = rt.run_meta.get_mut(&last.id) {
                        meta.took_owed = true;
                    }
                });
            }
        } else {
            let _ = tz;
            let _ = launch_run(
                profile,
                conn,
                &mut routines[idx],
                active_runs,
                "catch-up",
                Some(wait_at),
                1,
                false,
                routines_dirty,
                affected,
                out,
                now,
            )?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn promote_queued_runs(
    profile: &Path,
    conn: &Connection,
    routines: &mut [StoredRoutine],
    active_runs: &mut Vec<PersistedRun>,
    cached: &CachedLimitsContext,
    deleting: &HashSet<String>,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    out: &mut DispatchTickResult,
    now: i64,
    tz: &TzResolver,
) -> Result<(), &'static str> {
    loop {
        let working = active_runs.iter().filter(|r| r.is_working()).count();
        if working >= WORKING_RUNS {
            break;
        }
        let Some(pos) = active_runs.iter().position(|r| r.status == "queued") else {
            break;
        };
        let rid = active_runs[pos].routine_id.clone();
        let Some(r_idx) = routines.iter().position(|r| r.id == rid) else {
            active_runs.remove(pos);
            continue;
        };
        if deleting.contains(&rid)
            || (active_runs[pos].trigger != "manual" && !routines[r_idx].enabled)
        {
            let mut run = active_runs.remove(pos);
            run.status = "cancelled".to_owned();
            run.ended_at = Some(now);
            put_run(conn, &run)?;
            clear_active_run_memory(profile, &run.id);
            affected.insert(rid);
            if let Some(proj) = project_run(&run.to_value(), None) {
                out.notifications
                    .push(json!({ "event": "run", "run": proj }));
            }
            continue;
        }

        // Scheduled (non-manual) queued runs still respect plan-limit pauses before starting.
        if active_runs[pos].trigger != "manual" {
            let model = routine_model_of(&routines[r_idx], cached);
            let is_paused = !bypasses_official_limits(
                &routines[r_idx].agent_id,
                model.as_deref(),
                &cached.official_disabled,
            ) && with_runtime(profile, |rt| {
                rt.pauses
                    .contains_key(&(routines[r_idx].agent_id.clone(), model))
            });
            if is_paused {
                let mut run = active_runs.remove(pos);
                run.status = "skipped".to_owned();
                run.reason = Some("plan_limit".to_owned());
                run.ended_at = Some(now);
                put_run(conn, &run)?;
                clear_active_run_memory(profile, &run.id);
                affected.insert(rid.clone());
                if let Some(proj) = project_run(&run.to_value(), None) {
                    out.notifications
                        .push(json!({ "event": "run", "run": proj }));
                }
                settle_finished_once_routine(
                    profile,
                    routines,
                    &run,
                    None,
                    routines_dirty,
                    affected,
                    now,
                    tz,
                )?;
                continue;
            }
        }

        // If this queued run belongs to a once routine with an owed wait, clear waiting on disk
        // BEFORE promoting to `starting`.
        if routines[r_idx].waiting.is_some() {
            let saved_wait = routines[r_idx].waiting.clone();
            routines[r_idx].waiting = None;
            routines[r_idx].raw.remove("waiting");
            if let Err(err) = save_routines_file(profile, routines) {
                if let Some((reason, at)) = saved_wait {
                    routines[r_idx].waiting = Some((reason.clone(), at));
                    routines[r_idx]
                        .raw
                        .insert("waiting".into(), json!({ "for": reason, "at": at }));
                }
                return Err(err);
            }
            *routines_dirty = false;
            let schedule_clone = routines[r_idx].schedule.clone();
            with_runtime(profile, |rt| {
                let meta = rt
                    .run_meta
                    .entry(active_runs[pos].id.clone())
                    .or_insert_with(|| ActiveRunMeta {
                        destination: None,
                        schedule: schedule_clone,
                        took_owed: false,
                        bot_time_limit_minutes: None,
                    });
                meta.took_owed = true;
            });
        }

        active_runs[pos].status = "starting".to_owned();
        active_runs[pos].started_at = Some(now);
        active_runs[pos].working_ms = 0;
        put_run(conn, &active_runs[pos])?;
        affected.insert(rid);
        if let Some(proj) = project_run(&active_runs[pos].to_value(), None) {
            out.notifications
                .push(json!({ "event": "run", "run": proj }));
        }
        emit_once_execution_dispatch(profile, &routines[r_idx], &active_runs[pos], out);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn enforce_active_time_limits(
    profile: &Path,
    conn: &Connection,
    routines: &mut [StoredRoutine],
    active_runs: &mut Vec<PersistedRun>,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    out: &mut DispatchTickResult,
    now: i64,
    tz: &TzResolver,
) -> Result<(), &'static str> {
    let mut still_active = Vec::with_capacity(active_runs.len());
    for mut run in active_runs.drain(..) {
        if !run.is_timed() {
            still_active.push(run);
            continue;
        }
        let already_stopping = with_runtime(profile, |rt| rt.cancel_intents.contains_key(&run.id));
        if already_stopping {
            still_active.push(run);
            continue;
        }
        let routine_limit = routines
            .iter()
            .find(|r| r.id == run.routine_id)
            .map(|r| r.time_limit_minutes);
        let bot_limit = with_runtime(profile, |rt| {
            rt.run_meta
                .get(&run.id)
                .and_then(|m| m.bot_time_limit_minutes)
        });
        let started_at = run.started_at.unwrap_or(now);
        let rem = remaining_limit_ms(
            &run.status,
            started_at,
            now,
            MINUTE_MS,
            routine_limit,
            bot_limit,
        );
        if rem.is_some_and(|ms| ms <= 0) {
            pause_working_clock(profile, &mut run, now);
            let starting = run.status == "starting";
            if starting || run.session_id.is_none() {
                let sid = run.session_id.clone();
                run.status = "timed_out".to_owned();
                run.ended_at = Some(now);
                put_run(conn, &run)?;
                clear_active_run_memory(profile, &run.id);
                affected.insert(run.routine_id.clone());
                if let Some(proj) = project_run(&run.to_value(), None) {
                    out.notifications
                        .push(json!({ "event": "run", "run": proj }));
                }
                if let Some(session_id) = sid {
                    out.host_commands.push(HostCommand::CancelSession {
                        run_id: run.id.clone(),
                        routine_id: run.routine_id.clone(),
                        session_id,
                        intent: "timed_out".to_owned(),
                    });
                }
                settle_finished_once_routine(
                    profile,
                    routines,
                    &run,
                    None,
                    routines_dirty,
                    affected,
                    now,
                    tz,
                )?;
                continue;
            }
            with_runtime(profile, |rt| {
                rt.cancel_intents
                    .insert(run.id.clone(), "timed_out".to_owned());
            });
            put_run(conn, &run)?;
            if let Some(session_id) = run.session_id.clone() {
                out.host_commands.push(HostCommand::CancelSession {
                    run_id: run.id.clone(),
                    routine_id: run.routine_id.clone(),
                    session_id,
                    intent: "timed_out".to_owned(),
                });
            }
        }
        still_active.push(run);
    }
    *active_runs = still_active;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn settle_finished_once_routine(
    profile: &Path,
    routines: &mut [StoredRoutine],
    run: &PersistedRun,
    bot_wait_reason: Option<&str>,
    routines_dirty: &mut bool,
    affected: &mut HashSet<String>,
    now: i64,
    tz: &TzResolver,
) -> Result<(), &'static str> {
    let Some(routine) = routines.iter_mut().find(|r| r.id == run.routine_id) else {
        return Ok(());
    };
    if !routine.enabled || !matches!(routine.schedule, ParsedSchedule::Once { .. }) {
        return Ok(());
    }
    let meta = with_runtime(profile, |rt| rt.run_meta.get(&run.id).cloned());
    let took_owed = meta.as_ref().is_some_and(|m| m.took_owed);
    if run.trigger == "manual" && !took_owed {
        return Ok(());
    }
    if let Some(ref m) = meta
        && schedule_to_value(&m.schedule) != schedule_to_value(&routine.schedule)
    {
        return Ok(());
    }
    if next_run_after(&routine.schedule, routine.checked_through, tz)?.is_some() {
        return Ok(());
    }

    let wait_reason = if run.status == "skipped" {
        match run.reason.as_deref() {
            Some("plan_limit") => Some("plan_limit"),
            Some("overlap") => Some("overlap"),
            Some("bot_limit") => Some(bot_wait_reason.unwrap_or("bot_slots")),
            _ => None,
        }
    } else {
        None
    };

    if let Some(reason) = wait_reason {
        let wait_at = routine
            .waiting
            .as_ref()
            .map(|(_, at)| *at)
            .or(run.scheduled_for)
            .unwrap_or(now);
        routine.waiting = Some((reason.to_owned(), wait_at));
        routine
            .raw
            .insert("waiting".into(), json!({ "for": reason, "at": wait_at }));
    } else {
        routine.enabled = false;
        routine.waiting = None;
        routine.updated_at = now.max(routine.updated_at.saturating_add(1));
        routine.raw.insert("enabled".into(), Value::Bool(false));
        routine.raw.remove("waiting");
        routine
            .raw
            .insert("updatedAt".into(), json!(routine.updated_at));
    }
    *routines_dirty = true;
    affected.insert(routine.id.clone());
    Ok(())
}

fn pause_working_clock(profile: &Path, run: &mut PersistedRun, now: i64) {
    let since = with_runtime(profile, |rt| rt.working_since.remove(&run.id));
    if let Some(start) = since {
        run.working_ms = run
            .working_ms
            .saturating_add(now.saturating_sub(start).max(0));
    }
}

fn clear_active_run_memory(profile: &Path, run_id: &str) {
    with_runtime(profile, |rt| {
        rt.dispatched_run_ids.remove(run_id);
        rt.working_since.remove(run_id);
        rt.cancel_intents.remove(run_id);
        rt.run_meta.remove(run_id);
    });
}

fn apply_stale_cleanup_and_plan(
    profile: &Path,
    routine_id: &str,
    kept: Option<usize>,
) -> Result<OldRunCleanupPlan, &'static str> {
    let plan = plan_old_run_cleanup(profile, routine_id, kept)?;
    if !plan.stale_missing_session_ids.is_empty()
        && let Some(conn) = open_threads_readwrite(profile)?
    {
        for sid in &plan.stale_missing_session_ids {
            let _ = clear_session_in_conn(&conn, sid)?;
        }
    }
    Ok(plan)
}

fn apply_stale_cleanup_and_plan_in_conn(
    profile: &Path,
    conn: &Connection,
    routine_id: &str,
    kept: Option<usize>,
) -> Result<OldRunCleanupPlan, &'static str> {
    let plan = plan_old_run_cleanup(profile, routine_id, kept)?;
    for sid in &plan.stale_missing_session_ids {
        let _ = clear_session_in_conn(conn, sid)?;
    }
    Ok(plan)
}

fn compute_next_deadline(
    profile: &Path,
    routines: &[StoredRoutine],
    active_runs: &[PersistedRun],
    now: i64,
    tz: &TzResolver,
    cached: &CachedLimitsContext,
) -> Result<Option<i64>, &'static str> {
    let mut earliest: Option<i64> = None;
    let mut consider = |at: i64| {
        let clamped = at.max(now);
        earliest = Some(match earliest {
            Some(prev) => prev.min(clamped),
            None => clamped,
        });
    };

    let (deleting, pauses, approval_expiries, bot_limits) = with_runtime(profile, |rt| {
        let expiries: Vec<i64> = rt
            .pending_approvals
            .values()
            .filter(|a| a.outcome.is_none())
            .map(|a| a.expires_at)
            .collect();
        let bl: HashMap<String, i64> = rt
            .run_meta
            .iter()
            .filter_map(|(id, m)| m.bot_time_limit_minutes.map(|mins| (id.clone(), mins)))
            .collect();
        (rt.deleting.clone(), rt.pauses.clone(), expiries, bl)
    });

    for exp in approval_expiries {
        consider(exp);
    }

    for pause in pauses.values() {
        consider(pause.until);
    }

    for run in active_runs {
        if !run.is_timed() || with_runtime(profile, |rt| rt.cancel_intents.contains_key(&run.id)) {
            continue;
        }
        let routine_limit = routines
            .iter()
            .find(|r| r.id == run.routine_id)
            .map(|r| r.time_limit_minutes);
        let started_at = run.started_at.unwrap_or(now);
        if let Some(rem) = remaining_limit_ms(
            &run.status,
            started_at,
            now,
            MINUTE_MS,
            routine_limit,
            bot_limits.get(&run.id).copied(),
        ) {
            consider(now.saturating_add(rem.max(0)));
        }
    }

    for r in routines {
        if !r.enabled || deleting.contains(&r.id) {
            continue;
        }
        if r.waiting.is_some() {
            let model = routine_model_of(r, cached);
            let is_paused = pauses.contains_key(&(r.agent_id.clone(), model));
            let is_active = active_runs.iter().any(|run| run.routine_id == r.id);
            if !is_paused && !is_active {
                consider(now);
                continue;
            }
        }
        if occurrences_between(&r.schedule, r.checked_through, now, tz)?.is_some() {
            consider(now);
            continue;
        }
        if let Some(next_at) = next_run_after(&r.schedule, r.checked_through.max(now), tz)? {
            consider(next_at);
        }
    }

    Ok(earliest)
}

fn snapshot_with_runtime(
    profile: &Path,
    routines: &[StoredRoutine],
    now: i64,
    tz: &TzResolver,
) -> Result<SnapshotData, &'static str> {
    let cached = CachedLimitsContext::load(profile)?;
    let pauses = with_runtime(profile, |rt| rt.pauses.clone());
    let opts = SnapshotOpts {
        allow_active_runs: true,
        pauses: Some(&pauses),
        model_options: Some(&cached.model_options),
    };
    build_snapshot_opts(profile, routines, now, tz, &opts)
}

fn snapshot_with_conn_and_runtime(
    profile: &Path,
    conn: &Connection,
    routines: &[StoredRoutine],
    now: i64,
    tz: &TzResolver,
) -> Result<SnapshotData, &'static str> {
    let cached = CachedLimitsContext::load(profile)?;
    let pauses = with_runtime(profile, |rt| rt.pauses.clone());
    let opts = SnapshotOpts {
        allow_active_runs: true,
        pauses: Some(&pauses),
        model_options: Some(&cached.model_options),
    };
    let agents = load_routine_agents(profile)?;
    let projects = super::routines::load_projects(profile)?;
    build_snapshot_from_conn_opts(Some(conn), routines, &agents, &projects, now, tz, &opts)
}

fn emit_affected_routine_views(
    profile: &Path,
    conn: Option<&Connection>,
    routines: &[StoredRoutine],
    affected: &HashSet<String>,
    now: i64,
    tz: &TzResolver,
    notifications: &mut Vec<Value>,
) {
    if affected.is_empty() {
        return;
    }
    let Ok(projects) = super::routines::load_projects(profile) else {
        return;
    };
    let project_names: HashMap<&str, &str> = projects
        .iter()
        .map(|p| (p.path.as_str(), p.name.as_str()))
        .collect();
    let cached = CachedLimitsContext::load(profile).unwrap_or_default();
    let pauses = with_runtime(profile, |rt| rt.pauses.clone());
    let owned_conn = if conn.is_none() {
        open_threads_readonly(profile).ok().flatten()
    } else {
        None
    };
    let db = conn.or(owned_conn.as_ref());
    let has_table = db.is_some_and(|c| sqlite_table_exists(c, "routine_runs").unwrap_or(false));

    for routine in routines {
        if !affected.contains(&routine.id) {
            continue;
        }
        let stats = if let Some(c) = db
            && has_table
        {
            query_run_stats(c, &routine.id).unwrap_or_default()
        } else {
            super::routines::RunStats::default()
        };
        let model = routine_model_of(routine, &cached);
        let pause = if routine.enabled {
            pauses.get(&(routine.agent_id.clone(), model))
        } else {
            None
        };
        if let Ok(view) =
            project_routine_with_pause(routine, &stats, &project_names, pause, now, tz)
        {
            notifications.push(json!({ "event": "changed", "routine": view }));
        }
    }
}
