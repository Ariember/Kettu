//! Persisted `routine_runs` SQLite lifecycle, time-limit calculations, startup reconciliation,
//! and old-run session cleanup planning matching `src/agent-host/threads/db.ts`,
//! `src/agent-host/routines/old-runs.ts`, and `src/agent-host/routines/time-limit.ts`.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::storage::{
    SessionsIndex, cut_utf8_bytes, decode_entry_json, json_safe_nonneg_i64, open_threads_readonly,
    sqlite_column_exists, sqlite_table_exists,
};

pub const WORKING_RUNS: usize = 2;
pub const RUN_OUTPUT_BYTES: usize = 64 * 1024;
pub const STARTING_FALLBACK_LIMIT_MINUTES: i64 = 10;

/// Exact persisted record stored in `state/threads.db` (`routine_runs.json`),
/// matching `src/shared/routines.ts::RoutineRun`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedRun {
    pub id: String,
    pub routine_id: String,
    pub trigger: String,
    pub scheduled_for: Option<i64>,
    pub count: i64,
    pub status: String,
    pub reason: Option<String>,
    pub session_id: Option<String>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub working_ms: i64,
    pub stop_reason: Option<String>,
    pub error: Option<Value>,
    pub output: Option<String>,
    pub usage: Option<Value>,
    pub changed_files: Vec<String>,
    pub seen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Value>,
}

impl PersistedRun {
    pub fn is_active(&self) -> bool {
        is_active_status(&self.status)
    }

    pub fn is_working(&self) -> bool {
        is_working_status(&self.status)
    }

    pub fn is_timed(&self) -> bool {
        is_timed_status(&self.status)
    }

    pub fn is_ended(&self) -> bool {
        is_ended_status(&self.status)
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Map::with_capacity(18);
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("routineId".into(), Value::String(self.routine_id.clone()));
        obj.insert("trigger".into(), Value::String(self.trigger.clone()));
        obj.insert(
            "scheduledFor".into(),
            self.scheduled_for.map_or(Value::Null, |v| json!(v)),
        );
        obj.insert("count".into(), json!(self.count.max(1)));
        obj.insert("status".into(), Value::String(self.status.clone()));
        obj.insert(
            "reason".into(),
            self.reason
                .as_ref()
                .map_or(Value::Null, |v| Value::String(v.clone())),
        );
        obj.insert(
            "sessionId".into(),
            self.session_id
                .as_ref()
                .map_or(Value::Null, |v| Value::String(v.clone())),
        );
        obj.insert(
            "startedAt".into(),
            self.started_at.map_or(Value::Null, |v| json!(v)),
        );
        obj.insert(
            "endedAt".into(),
            self.ended_at.map_or(Value::Null, |v| json!(v)),
        );
        obj.insert("workingMs".into(), json!(self.working_ms.max(0)));
        obj.insert(
            "stopReason".into(),
            self.stop_reason
                .as_ref()
                .map_or(Value::Null, |v| Value::String(v.clone())),
        );
        obj.insert("error".into(), self.error.clone().unwrap_or(Value::Null));
        obj.insert(
            "output".into(),
            self.output
                .as_ref()
                .map_or(Value::Null, |v| Value::String(v.clone())),
        );
        obj.insert("usage".into(), self.usage.clone().unwrap_or(Value::Null));
        obj.insert(
            "changedFiles".into(),
            Value::Array(
                self.changed_files
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        obj.insert("seen".into(), Value::Bool(self.seen));
        if let Some(delivery) = &self.delivery {
            obj.insert("delivery".into(), delivery.clone());
        }
        Value::Object(obj)
    }

    pub fn from_value(raw: &Value) -> Option<Self> {
        let obj = raw.as_object()?;
        let id = obj.get("id")?.as_str()?.to_owned();
        let routine_id = obj.get("routineId")?.as_str()?.to_owned();
        let trigger = obj.get("trigger")?.as_str()?.to_owned();
        if !matches!(trigger.as_str(), "schedule" | "catch-up" | "manual") {
            return None;
        }
        let status = obj.get("status")?.as_str()?.to_owned();
        if !is_valid_status(&status) {
            return None;
        }
        let scheduled_for = match obj.get("scheduledFor") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_safe_nonneg_i64(Some(v))?),
        };
        let count = json_safe_nonneg_i64(obj.get("count"))?.max(1);
        let reason = match obj.get("reason") {
            None | Some(Value::Null) => None,
            Some(Value::String(s))
                if matches!(
                    s.as_str(),
                    "overlap" | "plan_limit" | "bot_limit" | "bot_unavailable"
                ) =>
            {
                Some(s.clone())
            }
            _ => return None,
        };
        let session_id = match obj.get("sessionId") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return None,
        };
        let started_at = match obj.get("startedAt") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_safe_nonneg_i64(Some(v))?),
        };
        let ended_at = match obj.get("endedAt") {
            None | Some(Value::Null) => None,
            Some(v) => Some(json_safe_nonneg_i64(Some(v))?),
        };
        let working_ms = json_safe_nonneg_i64(obj.get("workingMs")).unwrap_or(0);
        let stop_reason = match obj.get("stopReason") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return None,
        };
        let error = match obj.get("error") {
            None | Some(Value::Null) => None,
            Some(v) if v.is_object() => Some(v.clone()),
            _ => return None,
        };
        let output = match obj.get("output") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return None,
        };
        let usage = match obj.get("usage") {
            None | Some(Value::Null) => None,
            Some(v) if v.is_object() => Some(v.clone()),
            _ => return None,
        };
        let changed_files = obj
            .get("changedFiles")
            .and_then(Value::as_array)?
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        let seen = obj.get("seen")?.as_bool()?;
        let delivery = obj.get("delivery").filter(|v| !v.is_null()).cloned();

        Some(Self {
            id,
            routine_id,
            trigger,
            scheduled_for,
            count,
            status,
            reason,
            session_id,
            started_at,
            ended_at,
            working_ms,
            stop_reason,
            error,
            output,
            usage,
            changed_files,
            seen,
            delivery,
        })
    }
}

pub fn is_valid_status(status: &str) -> bool {
    matches!(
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
    )
}

pub fn is_active_status(status: &str) -> bool {
    matches!(status, "queued" | "starting" | "running" | "waiting")
}

pub fn is_working_status(status: &str) -> bool {
    matches!(status, "starting" | "running" | "waiting")
}

pub fn is_timed_status(status: &str) -> bool {
    matches!(status, "starting" | "running" | "waiting")
}

pub fn is_ended_status(status: &str) -> bool {
    matches!(
        status,
        "succeeded" | "failed" | "timed_out" | "cancelled" | "interrupted"
    )
}

/// Truncates a run output string to `RUN_OUTPUT_BYTES` (64 KiB) UTF-8 bytes,
/// returning `None` for empty strings, matching `src/agent-host/routines/results.ts::cutOutput`.
pub(crate) fn cut_run_output(output: Option<&str>) -> Option<String> {
    let text = output?;
    if text.is_empty() {
        return None;
    }
    Some(cut_utf8_bytes(text, RUN_OUTPUT_BYTES))
}

/// Effective wall-clock time limit in minutes for a timed run status, matching
/// `src/agent-host/routines/time-limit.ts::effectiveLimitMinutes`.
pub(crate) fn effective_limit_minutes(
    status: &str,
    routine_limit_minutes: Option<i64>,
    bot_limit_minutes: Option<i64>,
) -> Option<i64> {
    let mut limit: Option<i64> = routine_limit_minutes.filter(|&m| m > 0);
    if let Some(bot_m) = bot_limit_minutes.filter(|&m| m > 0) {
        limit = Some(match limit {
            Some(cur) => cur.min(bot_m),
            None => bot_m,
        });
    }
    if limit.is_some() {
        return limit;
    }
    (status == "starting").then_some(STARTING_FALLBACK_LIMIT_MINUTES)
}

/// Remaining milliseconds before a run hits its wall-clock time limit, matching
/// `src/agent-host/routines/time-limit.ts::remainingLimitMs`.
pub(crate) fn remaining_limit_ms(
    status: &str,
    started_at: i64,
    now: i64,
    minute_ms: i64,
    routine_limit_minutes: Option<i64>,
    bot_limit_minutes: Option<i64>,
) -> Option<i64> {
    let limit_minutes = effective_limit_minutes(status, routine_limit_minutes, bot_limit_minutes)?;
    let elapsed = now.saturating_sub(started_at).max(0);
    Some(
        limit_minutes
            .saturating_mul(minute_ms)
            .saturating_sub(elapsed),
    )
}

// ---------------------------------------------------------------------------
// SQLite CRUD operations on `routine_runs` (`ThreadDb` parity)
// ---------------------------------------------------------------------------

/// Inserts a new run with `MAX(seq) + 1` or updates an existing run by `run_id`.
pub(crate) fn put_run(conn: &Connection, run: &PersistedRun) -> Result<i64, &'static str> {
    let json_text = serde_json::to_string(&run.to_value()).map_err(|_| "request_failed")?;
    let existing: Option<i64> = conn
        .query_row(
            "SELECT seq FROM routine_runs WHERE run_id = ?1",
            [&run.id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    if let Some(seq) = existing {
        conn.execute(
            "UPDATE routine_runs SET session_id = ?1, status = ?2, json = ?3 WHERE run_id = ?4",
            params![run.session_id, run.status, json_text, run.id],
        )
        .map_err(|_| "request_failed")?;
        return Ok(seq);
    }
    let last_seq: Option<i64> = conn
        .query_row(
            "SELECT MAX(seq) FROM routine_runs WHERE routine_id = ?1",
            [&run.routine_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?
        .flatten();
    let seq = last_seq.unwrap_or(0).saturating_add(1);
    conn.execute(
        "INSERT INTO routine_runs (routine_id, seq, run_id, session_id, status, json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            run.routine_id,
            seq,
            run.id,
            run.session_id,
            run.status,
            json_text
        ],
    )
    .map_err(|_| "request_failed")?;
    Ok(seq)
}

pub(crate) fn get_run_by_id(
    conn: &Connection,
    run_id: &str,
) -> Result<Option<PersistedRun>, &'static str> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT json FROM routine_runs WHERE run_id = ?1",
            [run_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    let Some(text) = raw else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(&text).map_err(|_| "request_failed")?;
    Ok(PersistedRun::from_value(&parsed))
}

pub(crate) fn get_active_runs(conn: &Connection) -> Result<Vec<PersistedRun>, &'static str> {
    if !sqlite_table_exists(conn, "routine_runs")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT json, run_id, routine_id, status, session_id FROM routine_runs \
             WHERE status IN ('queued', 'starting', 'running', 'waiting') \
             ORDER BY routine_id, seq",
        )
        .map_err(|_| "request_failed")?;
    let mut rows = stmt.query([]).map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        let raw: String = row.get(0).map_err(|_| "request_failed")?;
        let val: Value = serde_json::from_str(&raw).map_err(|_| "request_failed")?;
        let run = PersistedRun::from_value(&val).ok_or("request_failed")?;
        if run.id != row.get::<_, String>(1).map_err(|_| "request_failed")?
            || run.routine_id != row.get::<_, String>(2).map_err(|_| "request_failed")?
            || run.status != row.get::<_, String>(3).map_err(|_| "request_failed")?
            || run.session_id
                != row
                    .get::<_, Option<String>>(4)
                    .map_err(|_| "request_failed")?
        {
            return Err("request_failed");
        }
        out.push(run);
    }
    Ok(out)
}

pub(crate) fn get_latest_run(
    conn: &Connection,
    routine_id: &str,
) -> Result<Option<PersistedRun>, &'static str> {
    if !sqlite_table_exists(conn, "routine_runs")? {
        return Ok(None);
    }
    let raw: Option<String> = conn
        .query_row(
            "SELECT json FROM routine_runs WHERE routine_id = ?1 ORDER BY seq DESC LIMIT 1",
            [routine_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    let Some(text) = raw else {
        return Ok(None);
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return Ok(None);
    };
    Ok(PersistedRun::from_value(&val))
}

/// Returns `(run_id, session_id)` pairs for runs with a session beyond the newest `keep`,
/// ordered oldest-first, matching `ThreadDb::routineBeyond`.
pub(crate) fn beyond_run_sessions(
    conn: &Connection,
    routine_id: &str,
    keep: usize,
) -> Result<Vec<(String, String)>, &'static str> {
    if !sqlite_table_exists(conn, "routine_runs")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT run_id, session_id FROM routine_runs \
             WHERE routine_id = ?1 AND session_id IS NOT NULL \
             ORDER BY seq DESC LIMIT -1 OFFSET ?2",
        )
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map(params![routine_id, keep as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|_| "request_failed")?);
    }
    out.reverse();
    Ok(out)
}

/// Clears `session_id` from all `routine_runs` rows referencing `session_id` (both column and JSON),
/// matching `ThreadDb::routineClearSession`.
pub(crate) fn clear_session_in_conn(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<PersistedRun>, &'static str> {
    if !sqlite_table_exists(conn, "routine_runs")? {
        return Ok(Vec::new());
    }
    let rows: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT json FROM routine_runs WHERE session_id = ?1")
            .map_err(|_| "request_failed")?;
        let iter = stmt
            .query_map([session_id], |row| row.get::<_, String>(0))
            .map_err(|_| "request_failed")?;
        let mut collected = Vec::new();
        for row in iter {
            collected.push(row.map_err(|_| "request_failed")?);
        }
        collected
    };
    let mut updated = Vec::new();
    for raw in rows {
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(mut run) = PersistedRun::from_value(&val) else {
            continue;
        };
        run.session_id = None;
        let json_text = serde_json::to_string(&run.to_value()).map_err(|_| "request_failed")?;
        conn.execute(
            "UPDATE routine_runs SET session_id = NULL, status = ?1, json = ?2 WHERE run_id = ?3",
            params![run.status, json_text, run.id],
        )
        .map_err(|_| "request_failed")?;
        updated.push(run);
    }
    Ok(updated)
}

/// Updates the `delivery` field on a persisted run, matching `ThreadDb::routineDeliver`.
pub(crate) fn deliver_in_conn(
    conn: &Connection,
    run_id: &str,
    delivery: Value,
) -> Result<Option<PersistedRun>, &'static str> {
    let Some(mut run) = get_run_by_id(conn, run_id)? else {
        return Ok(None);
    };
    run.delivery = Some(delivery);
    put_run(conn, &run)?;
    Ok(Some(run))
}

/// Marks every active (`queued | starting | running | waiting`) run as `"interrupted"` with
/// `endedAt = now` and `seen = false`, matching `RoutinesManager::reconcileActiveRuns`.
pub(crate) fn reconcile_active_runs_in_conn(
    conn: &Connection,
    now: i64,
) -> Result<Vec<PersistedRun>, &'static str> {
    let active = get_active_runs(conn)?;
    let mut interrupted = Vec::with_capacity(active.len());
    for mut run in active {
        run.status = "interrupted".to_owned();
        run.ended_at = Some(now);
        run.seen = false;
        put_run(conn, &run)?;
        interrupted.push(run);
    }
    Ok(interrupted)
}

pub(crate) fn delete_runs_for_routine(
    conn: &Connection,
    routine_id: &str,
) -> Result<(), &'static str> {
    if !sqlite_table_exists(conn, "routine_runs")? {
        return Ok(());
    }
    conn.execute(
        "DELETE FROM routine_runs WHERE routine_id = ?1",
        [routine_id],
    )
    .map_err(|_| "request_failed")?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Old-run session cleanup planning (`OldRuns::beyond` + `RunRetention` parity)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OldRunCleanupPlan {
    /// Run session IDs that are already absent from `state/sessions.json` and can be cleared
    /// directly in `routine_runs`.
    pub stale_missing_session_ids: Vec<String>,
    /// Existing, unheld run session IDs beyond `kept` (oldest first) to delete via the host.
    pub sessions_to_delete: Vec<String>,
    /// Run session IDs kept because of a retention hold (`bot`, `pinned`, `continued`, etc.).
    pub held_session_ids: Vec<(String, &'static str)>,
}

/// Evaluates which historical run sessions of `routine_id` exceed `kept` and may be pruned,
/// matching `src/agent-host/routines/old-runs.ts::OldRuns::beyond` and
/// `src/agent-host/sessions/run-retention.ts::RunRetention`.
///
/// Pass `kept = None` when `keepAllRunSessions == true` (returns an empty plan).
pub(crate) fn plan_old_run_cleanup(
    profile: &Path,
    routine_id: &str,
    kept: Option<usize>,
) -> Result<OldRunCleanupPlan, &'static str> {
    let Some(keep_count) = kept else {
        return Ok(OldRunCleanupPlan::default());
    };
    let Some(conn) = open_threads_readonly(profile)? else {
        return Ok(OldRunCleanupPlan::default());
    };
    if !sqlite_table_exists(&conn, "routine_runs")? {
        return Ok(OldRunCleanupPlan::default());
    }
    let sessions = SessionsIndex::load(profile)?;
    let active_sessions: std::collections::HashSet<String> = get_active_runs(&conn)?
        .into_iter()
        .filter_map(|r| r.session_id)
        .collect();
    let all = beyond_run_sessions(&conn, routine_id, 0)?;
    if all.len() <= keep_count {
        return Ok(OldRunCleanupPlan::default());
    }

    let mut plan = OldRunCleanupPlan::default();
    let mut eligible: Vec<(String, bool)> = Vec::new();
    for (_run_id, sid) in all {
        if active_sessions.contains(&sid) {
            plan.held_session_ids.push((sid, "active"));
            continue;
        }
        if !sessions.file_exists || !sessions.by_id.contains_key(&sid) {
            if sessions.file_exists {
                eligible.push((sid, false));
            }
            continue;
        }
        if let Some(reason) = sessions.retention_hold(&sid) {
            plan.held_session_ids.push((sid, reason));
            continue;
        }
        if session_has_followup_user_entry(&conn, &sessions, &sid)? {
            plan.held_session_ids.push((sid, "continued"));
            continue;
        }
        eligible.push((sid, true));
    }

    if eligible.len() <= keep_count {
        return Ok(plan);
    }
    let drop_count = eligible.len() - keep_count;
    for (sid, exists_in_sessions) in eligible.into_iter().take(drop_count) {
        if exists_in_sessions {
            plan.sessions_to_delete.push(sid);
        } else {
            plan.stale_missing_session_ids.push(sid);
        }
    }
    Ok(plan)
}

/// Checks whether a user outside the session's own family wrote a follow-up message after
/// the initial prompt entry, matching `RunRetention::writtenHold`.
fn session_has_followup_user_entry(
    conn: &Connection,
    sessions: &SessionsIndex,
    root_id: &str,
) -> Result<bool, &'static str> {
    if !sqlite_table_exists(conn, "entries")? {
        return Ok(false);
    }
    let has_zstd = sqlite_column_exists(conn, "entries", "json_zstd")?;
    let family = sessions.family_ids(root_id);
    let own: std::collections::HashSet<&str> = family.iter().copied().collect();
    let sql = if has_zstd {
        "SELECT json, json_zstd FROM entries WHERE session_id = ?1 AND kind = 'user' ORDER BY pos DESC"
    } else {
        "SELECT json FROM entries WHERE session_id = ?1 AND kind = 'user' ORDER BY pos DESC"
    };
    for sid in family {
        let mut stmt = conn.prepare(sql).map_err(|_| "request_failed")?;
        let mut rows = stmt.query([sid]).map_err(|_| "request_failed")?;
        let mut user_entries = Vec::new();
        while let Some(row) = rows.next().map_err(|_| "request_failed")? {
            let raw = super::super::entries::read_column(row, 0, has_zstd)
                .map_err(|_| "request_failed")?;
            if let Some(parsed) = decode_entry_json(&raw)? {
                user_entries.push(parsed);
            }
        }
        // Skip the oldest entry (the initial routine prompt itself), matching `entries.slice(0, -1)`.
        if user_entries.len() <= 1 {
            continue;
        }
        for entry in &user_entries[..user_entries.len() - 1] {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            if obj.get("kettu") == Some(&Value::Bool(true)) {
                continue;
            }
            if let Some(from) = obj.get("from").and_then(Value::as_object)
                && from.get("hostId").is_none_or(Value::is_null)
                && from
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| own.contains(s))
            {
                continue;
            }
            return Ok(true);
        }
    }
    Ok(false)
}
