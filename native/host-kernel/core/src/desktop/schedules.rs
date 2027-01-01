//! Pure-Rust local desktop services for `reminders` and `routines`.
//!
//! Runs synchronously on the broker host thread, preserving exact on-disk
//! compatibility with `<profile>/state/reminders.json`,
//! `<profile>/state/routines.json`, and `<profile>/state/threads.db`.
//!
//! - Direct `service()` handles local reminder and routine CRUD, snapshots,
//!   unseen tracking, and queued-run cancellation.
//! - Broker entrypoints (`service_with_host`, `dispatch_due_routines`,
//!   `run_now`, `cancel_run`, `answer_routine_change`, `update_agent_limits`,
//!   `finish_run`, etc.) own scheduling, persistence, pause/resume, missed-task
//!   catch-up, one-time waits, and old-run cleanup natively, returning direct
//!   `HostCommand` / `RoutineExecutionDispatch` values for live execution.

mod delivery;
pub mod dispatch;
pub mod plan_limits;
mod reminders;
mod routines;
pub mod runs_db;
mod storage;
pub(crate) mod time_calc;

use std::path::Path;

use serde_json::Value;

pub use dispatch::{
    DispatchTickResult, HostCommand, PendingRoutineApproval, ReconcileReport, RoutineActionResult,
    RoutineClaim, RoutineExecutionDispatch, RunCompletion, active_pauses, active_run_for_session,
    answer_routine_change, cancel_run, clear_runtime_state, complete_routine_delete,
    count_removed_run_sessions, delete_routine_with_host, disable_routines_for_bot,
    dispatch_broker_routines, dispatch_due_routines, finish_run, next_routine_deadline,
    on_power_event, plan_and_prune_old_runs, reconcile_startup, record_run_delivery,
    record_run_session_created, record_run_turn_started, record_run_waiting,
    record_session_archived, record_session_gone, register_routine_approval, run_now,
    service_with_host, settle_session_approvals, update_agent_limits,
};
pub use plan_limits::{
    LIMITS_FRESH_MS, LimitPause, NEAR_PERCENT, PAUSE_WITHOUT_RESET_MS, PauseChange, PauseEvent,
    PlanLimit,
};
pub use reminders::{DueReminderAlert, REMINDER_LATE_MS, RemindersDueOutcome};
pub use runs_db::{
    OldRunCleanupPlan, PersistedRun, RUN_OUTPUT_BYTES, STARTING_FALLBACK_LIMIT_MINUTES,
    WORKING_RUNS,
};
pub use time_calc::{DstShift, Occurrences, ScheduledOccurrence};

/// Resolve the editor preview with the same civil time and DST rules as dispatch.
pub fn preview_next_runs(schedule: &Value, now: i64) -> Result<Vec<i64>, &'static str> {
    let schedule = time_calc::parse_request_schedule(schedule)?;
    let tz = time_calc::TzResolver::local();
    let mut upcoming = Vec::with_capacity(3);
    let mut after = now;
    for _ in 0..3 {
        let Some(at) = time_calc::next_run_after(&schedule, after, &tz)? else {
            break;
        };
        upcoming.push(at);
        after = at;
    }
    Ok(upcoming)
}

/// Dispatches a local desktop `"reminders"` or `"routines"` service request.
///
/// - `sessions`: authorized `(real_session_id, handle)` pairs from the broker catalog.
/// - `now`: current wall-clock epoch milliseconds.
///
/// Returns `(response_data, notifications)` where `notifications` is the list of
/// `token = 0` event `data` payloads to emit for the same `service`.
pub fn service(
    profile: &Path,
    service: &str,
    data: &Value,
    sessions: &[(String, String)],
    now: i64,
) -> Result<(Value, Vec<Value>), &'static str> {
    match service {
        "reminders" => reminders::handle(profile, data, sessions, now),
        "routines" => routines::handle(profile, data, sessions, now),
        _ => Err("unsupported_op"),
    }
}

/// Evaluates pending reminders at `now`, atomically persists any due transitions
/// (and timezone-shifted `wall` adjustments) to `<profile>/state/reminders.json`,
/// and returns the `token = 0` `reminders` notification `data` payloads to emit.
///
/// Never writes to disk when nothing changed, and never returns notifications
/// unless the disk update succeeded first.
pub fn due(profile: &Path, now: i64) -> Result<Vec<Value>, &'static str> {
    reminders::due(profile, now)
}

/// Detailed reminder due evaluation returning wire events, `DueReminderAlert` metadata
/// (including `late` flag when overdue by `>= REMINDER_LATE_MS`), and `next_due_at`.
pub fn due_reminders(profile: &Path, now: i64) -> Result<RemindersDueOutcome, &'static str> {
    reminders::due_detailed(profile, now)
}

/// Read-only helper returning whether `session_id` has an open (`pending` or `due`) reminder.
pub fn has_open_reminder(profile: &Path, session_id: &str) -> Result<bool, &'static str> {
    reminders::has_open_for(profile, session_id)
}

/// Completes a session's open `"due"` reminder with `how: "opened"`, returning the updated
/// reminder payload (if any) and wire notifications.
pub fn mark_reminder_opened(
    profile: &Path,
    session_id: &str,
    now: i64,
) -> Result<(Option<Value>, Vec<Value>), &'static str> {
    reminders::mark_opened(profile, session_id, now)
}

/// Removes all persisted reminders for a deleted session and returns `removedId` events.
pub fn on_reminder_session_removed(
    profile: &Path,
    session_id: &str,
    now: i64,
) -> Result<Vec<Value>, &'static str> {
    reminders::on_session_removed(profile, session_id, now)
}

/// Reconciles reminder visibility after sessions are archived or restored, emitting
/// `removedId` / `changed` events and immediately firing overdue restored reminders.
pub fn on_reminder_sessions_changed(
    profile: &Path,
    changed_ids: Option<&[&str]>,
    check_descendants: bool,
    now: i64,
) -> Result<RemindersDueOutcome, &'static str> {
    reminders::on_sessions_changed(profile, changed_ids, check_descendants, now)
}

/// Read-only helper returning the earliest upcoming pending reminder deadline
/// (clamped to `now` when overdue), or `None` when no active pending reminder exists.
pub fn next_due(profile: &Path, now: i64) -> Result<Option<i64>, &'static str> {
    reminders::next_due(profile, now)
}

/// Read-only helper returning the earliest upcoming deadline across both pending
/// reminders and native routine schedules, one-time waits, pauses, timeouts, and approvals.
pub fn next_deadline(profile: &Path, now: i64) -> Result<Option<i64>, &'static str> {
    let rem = reminders::next_due(profile, now)?;
    let rt = dispatch::next_routine_deadline(profile, now)?;
    Ok(match (rem, rt) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::background;
    use rusqlite::Connection;
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use jiff::tz::TimeZone;
    use time_calc::TzResolver;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    // 2026-06-15T12:00:00Z (Monday)
    const NOW: i64 = 1_781_524_800_000;
    const MINUTE_MS: i64 = 60_000;

    struct TempProfile {
        dir: PathBuf,
    }

    impl TempProfile {
        fn new(label: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-sched-test-{}-{}-{}",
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

        fn write(&self, rel: &str, content: &str) {
            let path = self.dir.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent dirs");
            }
            fs::write(path, content).expect("write test file");
        }

        fn write_json(&self, rel: &str, val: &Value) {
            self.write(rel, &serde_json::to_string_pretty(val).unwrap());
        }

        fn read_json(&self, rel: &str) -> Value {
            let raw = fs::read_to_string(self.dir.join(rel)).expect("read json");
            serde_json::from_str(&raw).expect("parse json")
        }

        fn mkdir(&self, rel: &str) -> PathBuf {
            let path = self.dir.join(rel);
            fs::create_dir_all(&path).expect("mkdir");
            path
        }
    }

    impl Drop for TempProfile {
        fn drop(&mut self) {
            reminders::clear_profile_memory(&self.dir);
            dispatch::clear_runtime_state(&self.dir);
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn utc_tz() -> TzResolver {
        TzResolver::utc()
    }

    fn plus_two_tz() -> TzResolver {
        TzResolver::from_zone(TimeZone::fixed(jiff::tz::offset(2)))
    }

    fn seed_sessions(p: &TempProfile) -> Vec<(String, String)> {
        p.write_json(
            "state/sessions.json",
            &json!({
                "version": 1,
                "sessions": [
                    { "id": "sess-1", "agentId": "codex", "acpSessionId": "acp-1", "title": "Main Session", "origin": "user" },
                    { "id": "sess-2", "agentId": "codex", "acpSessionId": "acp-2", "title": "Second Session", "origin": "user" },
                    { "id": "sess-archived", "agentId": "codex", "acpSessionId": "acp-3", "title": "Archived", "origin": "user", "archivedAt": NOW - 1000 },
                    { "id": "sess-child-archived", "parentId": "sess-archived", "agentId": "codex", "acpSessionId": "acp-4", "title": "Child", "origin": "subagent" }
                ]
            }),
        );
        vec![
            ("sess-1".into(), "h-1".into()),
            ("sess-2".into(), "h-2".into()),
        ]
    }

    fn create_threads_db(p: &TempProfile) -> Connection {
        fs::create_dir_all(p.path().join("state")).unwrap();
        let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 20;
             CREATE TABLE threads (
               session_id TEXT PRIMARY KEY,
               agent_id TEXT NOT NULL,
               acp_session_id TEXT NOT NULL,
               session_json TEXT NOT NULL,
               next_pos INTEGER NOT NULL
             );
             CREATE TABLE entries (
               session_id TEXT NOT NULL,
               pos INTEGER NOT NULL,
               turn INTEGER,
               entry_id TEXT,
               kind TEXT NOT NULL,
               json TEXT NOT NULL,
               PRIMARY KEY (session_id, pos)
             );
             CREATE TABLE routine_runs (
               routine_id TEXT NOT NULL,
               seq INTEGER NOT NULL,
               run_id TEXT NOT NULL,
               session_id TEXT,
               status TEXT NOT NULL,
               json TEXT NOT NULL,
               PRIMARY KEY (routine_id, seq)
             ) STRICT, WITHOUT ROWID;
             CREATE UNIQUE INDEX routine_runs_by_id ON routine_runs (run_id);",
        )
        .unwrap();
        conn
    }

    // -----------------------------------------------------------------------
    // Reminders tests
    // -----------------------------------------------------------------------

    #[test]
    fn reminders_set_list_conflict_cancel_undo_complete_lifecycle() {
        let p = TempProfile::new("rem-lifecycle");
        let sessions = seed_sessions(&p);

        // Empty list does not create reminders.json.
        let (list0, ev0) = reminders::handle_with_tz(
            p.path(),
            &json!({ "action": "list" }),
            &sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(list0["supported"], true);
        assert_eq!(list0["reminders"], json!([]));
        assert_eq!(list0["nextCursor"], Value::Null);
        assert!(ev0.is_empty());
        assert!(!p.path().join("state/reminders.json").exists());

        // Set a reminder for sess-1.
        let at1 = NOW + 30 * MINUTE_MS;
        let (set1, ev1) = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "set",
                "sessionId": "sess-1",
                "at": at1,
                "wall": "2026-06-15T12:30",
                "note": "  Check   PR\ncomments  ",
                "expected": null
            }),
            &sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(set1["ok"], true);
        let rem1 = &set1["reminder"];
        let rem1_id = rem1["id"].as_str().unwrap().to_owned();
        assert_eq!(rem1["sessionId"], "sess-1");
        assert_eq!(rem1["at"], at1);
        assert_eq!(rem1["wall"], "2026-06-15T12:30");
        assert_eq!(rem1["note"], "Check PR comments");
        assert_eq!(rem1["status"], "pending");
        assert_eq!(ev1.len(), 1);
        assert_eq!(ev1[0]["event"], "changed");
        assert_eq!(ev1[0]["reminder"]["id"], rem1_id);

        // Real storage schema check.
        let disk = p.read_json("state/reminders.json");
        assert_eq!(disk["version"], 1);
        assert_eq!(disk["reminders"].as_array().unwrap().len(), 1);

        // Conflict: expected: null when an open reminder already exists -> reminder_changed.
        let (conflict_res, conflict_ev) = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "set",
                "sessionId": "sess-1",
                "at": NOW + 60 * MINUTE_MS,
                "expected": null
            }),
            &sessions,
            NOW + 1000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(conflict_res["ok"], false);
        assert_eq!(conflict_res["reason"], "reminder_changed");
        assert_eq!(conflict_res["reminder"]["id"], rem1_id);
        assert!(conflict_ev.is_empty());

        // Conflict: wrong id -> reminder_handled.
        let (handled_res, _) = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "set",
                "sessionId": "sess-1",
                "at": NOW + 60 * MINUTE_MS,
                "id": "other-id"
            }),
            &sessions,
            NOW + 1000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(handled_res["ok"], false);
        assert_eq!(handled_res["reason"], "reminder_handled");

        // Cancel with stale updatedAt -> Err("conflict"), no disk write.
        let err = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "cancel",
                "sessionId": "sess-1",
                "id": rem1_id,
                "updatedAt": 1
            }),
            &sessions,
            NOW + 2000,
            &utc_tz(),
        );
        assert_eq!(err, Err("conflict"));

        // Cancel with matching revision succeeds and emits removedId.
        let updated1 = rem1["updatedAt"].as_i64().unwrap();
        let (cancel_res, cancel_ev) = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "cancel",
                "sessionId": "sess-1",
                "id": rem1_id,
                "updatedAt": updated1
            }),
            &sessions,
            NOW + 2000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(cancel_res["ok"], true);
        let cancel_updated = cancel_res["cancelled"]["updatedAt"].as_i64().unwrap();
        assert!(cancel_updated > updated1);
        assert_eq!(
            cancel_ev,
            vec![json!({"event": "changed", "removedId": rem1_id})]
        );

        // Undo within 8s restores the cancelled reminder.
        let (undo_res, undo_ev) = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "undo",
                "sessionId": "sess-1",
                "id": rem1_id,
                "updatedAt": cancel_updated
            }),
            &sessions,
            NOW + 4000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(undo_res["ok"], true);
        assert_eq!(undo_res["reminder"]["id"], rem1_id);
        assert_eq!(undo_res["reminder"]["status"], "pending");
        assert_eq!(undo_ev.len(), 1);
        assert_eq!(undo_ev[0]["reminder"]["id"], rem1_id);

        // Second undo fails cleanly as reminder_handled.
        let (undo2, _) = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "undo",
                "sessionId": "sess-1",
                "id": rem1_id,
                "updatedAt": cancel_updated
            }),
            &sessions,
            NOW + 4500,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(undo2["ok"], false);
        assert_eq!(undo2["reason"], "reminder_handled");

        // Fire reminder via due() at at1 -> transitions pending -> due on disk without Node.
        let due_ev = reminders::due_with_tz(p.path(), at1, &utc_tz()).unwrap();
        assert_eq!(due_ev.len(), 1);
        assert_eq!(due_ev[0]["event"], "changed");
        assert_eq!(due_ev[0]["reminder"]["status"], "due");
        assert_eq!(due_ev[0]["reminder"]["dueAt"], at1);

        // Calling due() again is a no-op (never fires twice).
        let due_ev_again = reminders::due_with_tz(p.path(), at1 + 5000, &utc_tz()).unwrap();
        assert!(due_ev_again.is_empty());

        // Complete the due reminder.
        let (comp_res, comp_ev) = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "complete",
                "sessionId": "sess-1",
                "id": rem1_id,
                "how": "done"
            }),
            &sessions,
            at1 + 10_000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(comp_res["ok"], true);
        assert_eq!(comp_res["reminder"]["status"], "done");
        assert_eq!(comp_res["reminder"]["how"], "done");
        assert_eq!(comp_ev.len(), 1);
    }

    #[test]
    fn reminders_due_respects_timezone_wall_shift_and_archived_sessions() {
        let p = TempProfile::new("rem-due-tz");
        let _sessions = seed_sessions(&p);

        // Wall 13:00 in UTC is NOW + 60m; in UTC+2 it is 11:00Z (NOW - 60m, already due!).
        p.write_json(
            "state/reminders.json",
            &json!({
                "version": 1,
                "reminders": [
                    {
                        "id": "r-active",
                        "sessionId": "sess-1",
                        "at": NOW + 60 * MINUTE_MS,
                        "wall": "2026-06-15T13:00",
                        "setAt": NOW - 5000,
                        "updatedAt": NOW - 5000,
                        "status": "pending"
                    },
                    {
                        "id": "r-archived",
                        "sessionId": "sess-archived",
                        "at": NOW - 1000,
                        "setAt": NOW - 5000,
                        "updatedAt": NOW - 5000,
                        "status": "pending"
                    },
                    {
                        "id": "r-child-archived",
                        "sessionId": "sess-child-archived",
                        "at": NOW - 1000,
                        "setAt": NOW - 5000,
                        "updatedAt": NOW - 5000,
                        "status": "pending"
                    }
                ]
            }),
        );

        // Under UTC at NOW, r-active is still in future; archived ones must NOT fire.
        assert!(
            reminders::due_with_tz(p.path(), NOW, &utc_tz())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            reminders::next_due_with_tz(p.path(), NOW, &utc_tz()),
            Ok(Some(NOW + 60 * MINUTE_MS))
        );

        // Under UTC+2 at NOW, 13:00 local = 11:00Z <= NOW -> r-active fires!
        let evs = reminders::due_with_tz(p.path(), NOW, &plus_two_tz()).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0]["reminder"]["id"], "r-active");
        assert_eq!(evs[0]["reminder"]["status"], "due");
        assert_eq!(evs[0]["reminder"]["at"], NOW - 60 * MINUTE_MS);

        // After firing, next_due is None and background is idle.
        assert_eq!(
            reminders::next_due_with_tz(p.path(), NOW, &plus_two_tz()),
            Ok(None)
        );
        assert_eq!(background::background(p.path(), &json!({}), NOW), Ok(None));
    }

    fn compress_last_entry(conn: &rusqlite::Connection) {
        conn.execute("ALTER TABLE entries ADD COLUMN json_zstd BLOB", [])
            .unwrap();
        let raw: String = conn
            .query_row(
                "SELECT json FROM entries ORDER BY pos DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let bytes = zstd::stream::encode_all(raw.as_bytes(), 1).unwrap();
        conn.execute("UPDATE entries SET json = '', json_zstd = ?1 WHERE pos = (SELECT MAX(pos) FROM entries)", [bytes]).unwrap();
    }

    #[test]
    fn reminders_authorization_pagination_and_last_reply() {
        let p = TempProfile::new("rem-auth-reply");
        let sessions = seed_sessions(&p);

        // Archived session cannot have a reminder set -> invalid_request.
        assert_eq!(
            reminders::handle_with_tz(
                p.path(),
                &json!({ "action": "set", "sessionId": "sess-archived", "at": NOW + 60_000 }),
                &sessions,
                NOW,
                &utc_tz()
            ),
            Err("invalid_request")
        );
        // Unauthorized session -> not_found.
        assert_eq!(
            reminders::handle_with_tz(
                p.path(),
                &json!({ "action": "set", "sessionId": "sess-unknown", "at": NOW + 60_000 }),
                &sessions,
                NOW,
                &utc_tz()
            ),
            Err("not_found")
        );
        // Unknown field -> unexpected_field.
        assert_eq!(
            reminders::handle_with_tz(
                p.path(),
                &json!({ "action": "list", "extra": true }),
                &sessions,
                NOW,
                &utc_tz()
            ),
            Err("unexpected_field")
        );

        // Seed 501 reminders across authorized sessions to verify cursor pagination.
        let mut all_sessions = Vec::new();
        let mut session_rows = Vec::new();
        let mut rem_rows = Vec::new();
        for i in 0..501 {
            let sid = format!("s-{i}");
            all_sessions.push((sid.clone(), format!("h-{i}")));
            session_rows.push(json!({ "id": sid, "agentId": "codex", "acpSessionId": format!("a-{i}"), "origin": "user" }));
            rem_rows.push(json!({
                "id": format!("r-{i}"),
                "sessionId": sid,
                "at": NOW + 60_000 + i,
                "setAt": NOW - 1000,
                "updatedAt": NOW - 1000,
                "status": "pending"
            }));
        }
        p.write_json(
            "state/sessions.json",
            &json!({ "version": 1, "sessions": session_rows }),
        );
        p.write_json(
            "state/reminders.json",
            &json!({ "version": 1, "reminders": rem_rows }),
        );

        let (page1, _) = reminders::handle_with_tz(
            p.path(),
            &json!({ "action": "list" }),
            &all_sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(page1["reminders"].as_array().unwrap().len(), 500);
        let cursor = page1["nextCursor"].as_str().unwrap().to_owned();

        let (page2, _) = reminders::handle_with_tz(
            p.path(),
            &json!({ "action": "list", "cursor": cursor }),
            &all_sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(page2["reminders"].as_array().unwrap().len(), 1);
        assert_eq!(page2["nextCursor"], Value::Null);

        // Reusing an exhausted cursor fails with invalid_request.
        assert_eq!(
            reminders::handle_with_tz(
                p.path(),
                &json!({ "action": "list", "cursor": cursor }),
                &all_sessions,
                NOW,
                &utc_tz()
            ),
            Err("invalid_request")
        );

        // Test lastReply reading from threads.db.
        let conn = create_threads_db(&p);
        conn.execute(
            "INSERT INTO threads VALUES ('s-0', 'codex', 'a-0', '{}', 4)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries VALUES ('s-0', 0, 1, 'e0', 'user', '{\"kind\":\"user\",\"content\":[]}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries VALUES ('s-0', 1, 1, 'e1', 'agent', '{\"kind\":\"agent\",\"markdown\":\"First part\"}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries VALUES ('s-0', 2, 1, 'e2', 'thought', '{\"kind\":\"thought\",\"markdown\":\"thinking\"}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries VALUES ('s-0', 3, 1, 'e3', 'agent', '{\"kind\":\"agent\",\"markdown\":\"Second\\u0007 part\"}')",
            [],
        )
        .unwrap();
        compress_last_entry(&conn);
        drop(conn);

        let (reply, _) = reminders::handle_with_tz(
            p.path(),
            &json!({ "action": "lastReply", "sessionId": "s-0" }),
            &all_sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(reply["supported"], true);
        assert_eq!(reply["text"], "First part\n\nSecond part");
    }

    #[test]
    fn reminders_fail_closed_on_corrupt_storage_without_overwriting() {
        let p = TempProfile::new("rem-corrupt");
        let sessions = seed_sessions(&p);
        p.write("state/reminders.json", "{not-valid-json");

        assert_eq!(
            reminders::handle_with_tz(
                p.path(),
                &json!({ "action": "set", "sessionId": "sess-1", "at": NOW + 60_000 }),
                &sessions,
                NOW,
                &utc_tz()
            ),
            Err("request_failed")
        );
        assert_eq!(
            reminders::due_with_tz(p.path(), NOW, &utc_tz()),
            Err("request_failed")
        );
        // Corrupt file must remain untouched!
        assert_eq!(
            fs::read_to_string(p.path().join("state/reminders.json")).unwrap(),
            "{not-valid-json"
        );
    }

    // -----------------------------------------------------------------------
    // Routines tests
    // -----------------------------------------------------------------------

    #[test]
    fn routines_create_list_update_toggle_delete_and_background_wake() {
        let p = TempProfile::new("rt-crud");
        let proj = p.mkdir("workspace");
        let proj_str = proj.to_string_lossy().to_string();
        p.write_json(
            "state/projects.json",
            &json!({
                "version": 1,
                "projects": [{ "path": proj_str, "name": "DemoRepo", "addedAt": NOW - 1000, "lastOpenedAt": NOW - 1000 }]
            }),
        );
        p.write_json(
            "settings.json",
            &json!({
                "version": 1,
                "onboarding": { "done": true, "step": "agents" },
                "detected": ["codex"]
            }),
        );

        // Create a routine running every 30 minutes starting at NOW.
        let (created, created_evs) = routines::handle_with_tz(
            p.path(),
            &json!({
                "action": "create",
                "draft": {
                    "name": "",
                    "prompt": "Check build status\nSecond line",
                    "agentId": "codex",
                    "projectPath": proj_str,
                    "schedule": { "kind": "every", "minutes": 30, "from": NOW },
                    "scope": { "level": "read", "web": false },
                    "timeLimitMinutes": 60,
                    "keptRunSessions": 50,
                    "options": [{ "id": "model", "value": "gpt-5" }]
                }
            }),
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(created["action"], "create");
        assert_eq!(created["refreshed"], true);
        let rid = created["routine"]["id"].as_str().unwrap().to_owned();
        assert!(rid.starts_with("r-"));
        assert_eq!(created["routine"]["name"], "Check build status");
        assert_eq!(created["routine"]["projectName"], "DemoRepo");
        assert_eq!(created["routine"]["nextRunAt"], NOW + 30 * MINUTE_MS);
        assert_eq!(created["routine"]["enabled"], true);
        assert_eq!(created["routine"]["state"], "on");
        assert_eq!(created_evs.len(), 1);
        assert_eq!(created_evs[0]["event"], "changed");

        // background::background sees the persisted routine and schedules Node wake at NOW + 30m!
        assert_eq!(
            background::background(p.path(), &json!({ "version": 1 }), NOW),
            Ok(Some(NOW + 30 * MINUTE_MS))
        );
        // Once due, background wakes Node immediately.
        assert_eq!(
            background::background(p.path(), &json!({ "version": 1 }), NOW + 30 * MINUTE_MS),
            Ok(Some(NOW + 30 * MINUTE_MS))
        );

        // Inject a host-only field (`deliverTo`) on disk to verify partial update preserves it.
        let mut disk = p.read_json("state/routines.json");
        disk["routines"][0]["deliverTo"] =
            json!({ "botId": "b1", "channelKey": "c1", "chatId": "ch1" });
        p.write_json("state/routines.json", &disk);

        // Partial update changes only name -> deliverTo and options stay intact.
        let (updated, upd_evs) = routines::handle_with_tz(
            p.path(),
            &json!({
                "action": "update",
                "routineId": rid,
                "changes": { "name": "Build Watcher" }
            }),
            NOW + 5000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(updated["routine"]["name"], "Build Watcher");
        assert_eq!(updated["routine"]["optionsCount"], 1);
        assert_eq!(upd_evs.len(), 1);
        let disk_after = p.read_json("state/routines.json");
        assert_eq!(disk_after["routines"][0]["deliverTo"]["chatId"], "ch1");

        // Toggle off -> background becomes idle!
        let (toggled, _) = routines::handle_with_tz(
            p.path(),
            &json!({ "action": "toggle", "routineId": rid, "enabled": false }),
            NOW + 6000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(toggled["routine"]["enabled"], false);
        assert_eq!(toggled["routine"]["state"], "off");
        assert_eq!(toggled["routine"]["nextRunAt"], Value::Null);
        assert_eq!(
            background::background(p.path(), &json!({}), NOW + 6000),
            Ok(None)
        );

        // Direct offline service() does not launch agent turns; broker uses service_with_host.
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({ "action": "runNow", "routineId": rid }),
                NOW + 7000,
                &utc_tz()
            ),
            Err("unsupported_op")
        );

        // Delete requires confirmed: true.
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({ "action": "delete", "routineId": rid }),
                NOW + 7000,
                &utc_tz()
            ),
            Err("invalid_request")
        );
        let (deleted, del_evs) = routines::handle_with_tz(
            p.path(),
            &json!({ "action": "delete", "routineId": rid, "confirmed": true }),
            NOW + 8000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(deleted["action"], "delete");
        assert_eq!(deleted["routines"], json!([]));
        assert_eq!(
            del_evs,
            vec![json!({ "event": "removed", "routineId": rid })]
        );
    }

    #[test]
    fn routines_runs_mark_seen_read_run_session_and_delete_delegation() {
        let p = TempProfile::new("rt-runs");
        let _sessions = seed_sessions(&p);
        let rid = "r-001122334455";
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [{
                    "id": rid,
                    "name": "Daily Check",
                    "prompt": "Run checks",
                    "agentId": "codex",
                    "projectPath": null,
                    "options": [],
                    "trigger": { "kind": "schedule", "schedule": { "kind": "cron", "expression": "0 9 * * 1-5", "timeZone": "UTC" } },
                    "scope": { "level": "read", "web": false },
                    "timeLimitMinutes": 60,
                    "keptRunSessions": 50,
                    "enabled": true,
                    "createdAt": NOW - 10_000,
                    "updatedAt": NOW - 10_000,
                    "checkedThrough": NOW
                }]
            }),
        );

        let conn = create_threads_db(&p);
        conn.execute(
            "INSERT INTO threads VALUES ('sess-1', 'codex', 'acp-1', '{}', 2)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries VALUES ('sess-1', 0, 1, 'u1', 'user', '{\"kind\":\"user\",\"at\":1000,\"content\":[{\"type\":\"text\",\"text\":\"Run checks\"}]}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries VALUES ('sess-1', 1, 1, 'a1', 'agent', '{\"kind\":\"agent\",\"at\":2000,\"markdown\":\"All green!\"}')",
            [],
        )
        .unwrap();
        compress_last_entry(&conn);
        let run1 = json!({
            "id": "run-000000000001",
            "routineId": rid,
            "trigger": "schedule",
            "scheduledFor": NOW - 5000,
            "count": 1,
            "status": "failed",
            "reason": null,
            "sessionId": "sess-1",
            "startedAt": NOW - 4000,
            "endedAt": NOW - 3000,
            "workingMs": 1000,
            "stopReason": "error",
            "error": { "message": "secret token leak should never cross wire" },
            "output": "## Build Failed\nDetails here",
            "usage": null,
            "changedFiles": ["a.rs", "b.rs"],
            "seen": false
        });
        conn.execute(
            "INSERT INTO routine_runs VALUES (?1, 1, 'run-000000000001', 'sess-1', 'failed', ?2)",
            rusqlite::params![rid, run1.to_string()],
        )
        .unwrap();
        drop(conn);

        // list shows unseen counts and sanitized lastRun (no raw error message).
        let (listed, _) =
            routines::handle_with_tz(p.path(), &json!({ "action": "list" }), NOW, &utc_tz())
                .unwrap();
        let r0 = &listed["routines"][0];
        assert_eq!(r0["unseen"]["failed"], 1);
        assert_eq!(r0["unseen"]["ended"], 1);
        assert_eq!(r0["runs"], 1);
        assert_eq!(r0["sessions"], 1);
        assert_eq!(r0["lastRun"]["hasError"], true);
        assert_eq!(r0["lastRun"]["summary"], "Build Failed");
        assert_eq!(r0["lastRun"]["changedFilesCount"], 2);
        assert!(!listed.to_string().contains("secret token leak"));

        // runs page enriches sessionTitle from sessions.json.
        let (runs_res, _) = routines::handle_with_tz(
            p.path(),
            &json!({ "action": "runs", "routineId": rid }),
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(runs_res["runs"][0]["sessionTitle"], "Main Session");
        assert_eq!(runs_res["runs"][0]["sessionArchived"], false);
        assert_eq!(runs_res["older"], Value::Null);

        // readRunSession returns transcript preview for owned run session.
        let (snap_res, _) = routines::handle_with_tz(
            p.path(),
            &json!({ "action": "readRunSession", "routineId": rid, "sessionId": "sess-1" }),
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(snap_res["title"], "Main Session");
        assert_eq!(snap_res["totalEntries"], 2);
        assert_eq!(snap_res["entries"][1]["role"], "assistant");
        assert_eq!(snap_res["entries"][1]["text"], "All green!");

        // Unowned sessionId is rejected with not_found.
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({ "action": "readRunSession", "routineId": rid, "sessionId": "sess-2" }),
                NOW,
                &utc_tz()
            ),
            Err("not_found")
        );

        // markSeen updates SQLite so unseen counts drop to 0.
        let (seen_res, seen_evs) = routines::handle_with_tz(
            p.path(),
            &json!({ "action": "markSeen", "routineId": rid }),
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(seen_res["routines"][0]["unseen"]["failed"], 0);
        assert_eq!(seen_res["routines"][0]["unseen"]["ended"], 0);
        assert_eq!(seen_evs.len(), 1);

        // Deleting a routine that still owns an existing session requires broker session cleanup.
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({ "action": "delete", "routineId": rid, "confirmed": true }),
                NOW,
                &utc_tz()
            ),
            Err("conflict")
        );

        // markAllSeen deduplicates and rejects unknown routineIds atomically.
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({ "action": "markAllSeen", "routineIds": [rid, "r-ffffffffffff"] }),
                NOW,
                &utc_tz()
            ),
            Err("not_found")
        );
        let (all_seen, all_evs) = routines::handle_with_tz(
            p.path(),
            &json!({ "action": "markAllSeen", "routineIds": [rid, rid] }),
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(all_seen["routineIds"], json!([rid]));
        assert_eq!(all_evs.len(), 1);
    }

    #[test]
    fn reminders_complete_trims_done_beyond_100_and_undo_new_set_removes_item() {
        let p = TempProfile::new("rem-trim-undo");
        let sessions = seed_sessions(&p);

        // Undo of a brand-new set removes the reminder cleanly.
        let (set_res, _) = reminders::handle_with_tz(
            p.path(),
            &json!({ "action": "set", "sessionId": "sess-1", "at": NOW + 60_000 }),
            &sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();
        let new_id = set_res["reminder"]["id"].as_str().unwrap().to_owned();
        let new_upd = set_res["reminder"]["updatedAt"].as_i64().unwrap();
        let (undo_res, undo_evs) = reminders::handle_with_tz(
            p.path(),
            &json!({ "action": "undo", "sessionId": "sess-1", "id": new_id, "updatedAt": new_upd }),
            &sessions,
            NOW + 2000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(undo_res["ok"], true);
        assert_eq!(undo_res["reminder"], Value::Null);
        assert_eq!(
            undo_evs,
            vec![json!({"event": "changed", "removedId": new_id})]
        );

        // Seed 100 done reminders plus 1 due reminder -> completing trims the oldest done.
        let mut rows = Vec::new();
        for i in 0..100i64 {
            rows.push(json!({
                "id": format!("done-{i}"),
                "sessionId": "sess-1",
                "at": NOW - 200_000 + i,
                "setAt": NOW - 200_000 + i,
                "updatedAt": NOW - 200_000 + i,
                "status": "done",
                "doneAt": NOW - 100_000 + i,
                "how": "done"
            }));
        }
        rows.push(json!({
            "id": "due-now",
            "sessionId": "sess-2",
            "at": NOW - 1000,
            "setAt": NOW - 2000,
            "updatedAt": NOW - 1000,
            "status": "due",
            "dueAt": NOW - 1000
        }));
        p.write_json(
            "state/reminders.json",
            &json!({ "version": 1, "reminders": rows }),
        );

        let (comp, comp_evs) = reminders::handle_with_tz(
            p.path(),
            &json!({ "action": "complete", "sessionId": "sess-2", "id": "due-now", "how": "opened" }),
            &sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(comp["ok"], true);
        assert_eq!(comp_evs.len(), 2);
        assert_eq!(comp_evs[0]["reminder"]["id"], "due-now");
        assert_eq!(comp_evs[1]["removedId"], "done-0");
        let disk = p.read_json("state/reminders.json");
        assert_eq!(disk["reminders"].as_array().unwrap().len(), 100);
    }

    #[test]
    fn routines_validation_rejects_bad_schedules_and_delegates_iana_tz() {
        let p = TempProfile::new("rt-validate");

        // Too-frequent cron (every minute) rejected with invalid_request.
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({
                    "action": "create",
                    "draft": {
                        "name": "Fast",
                        "prompt": "Ping",
                        "agentId": "codex",
                        "projectPath": null,
                        "schedule": { "kind": "cron", "expression": "* * * * *", "timeZone": "UTC" },
                        "scope": { "level": "read", "web": false },
                        "timeLimitMinutes": 15,
                        "keptRunSessions": 10,
                        "options": []
                    }
                }),
                NOW,
                &utc_tz()
            ),
            Err("invalid_request")
        );

        // Past one-time schedule rejected with invalid_request.
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({
                    "action": "create",
                    "draft": {
                        "name": "Past",
                        "prompt": "Ping",
                        "agentId": "codex",
                        "projectPath": null,
                        "schedule": { "kind": "once", "at": "2026-06-15T11:59", "timeZone": "UTC" },
                        "scope": { "level": "read", "web": false },
                        "timeLimitMinutes": 15,
                        "keptRunSessions": 10,
                        "options": []
                    }
                }),
                NOW,
                &utc_tz()
            ),
            Err("invalid_request")
        );

        // Ordinary IANA time zones (America/New_York, Asia/Shanghai) run locally without Node!
        // NOW = 2026-06-15T12:00:00Z (Monday): 09:00 EDT = 2026-06-15T13:00:00Z.
        let (ny_created, _) = routines::handle_with_tz(
            p.path(),
            &json!({
                "action": "create",
                "draft": {
                    "name": "NY",
                    "prompt": "Ping",
                    "agentId": "codex",
                    "projectPath": null,
                    "schedule": { "kind": "weekly", "days": [1], "time": "09:00", "timeZone": "America/New_York" },
                    "scope": { "level": "read", "web": false },
                    "timeLimitMinutes": 15,
                    "keptRunSessions": 10,
                    "options": []
                }
            }),
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(ny_created["routine"]["nextRunAt"], NOW + 60 * MINUTE_MS);
        assert_eq!(
            ny_created["routine"]["schedule"]["timeZone"],
            "America/New_York"
        );
        // Background pre-check agrees identically with `nextRunAt` and does NOT wake Node early!
        assert_eq!(
            background::background(p.path(), &json!({}), NOW),
            Ok(Some(NOW + 60 * MINUTE_MS))
        );

        // ECMA-402 numeric offset timeZone (`+08:00`) is evaluated natively in Rust.
        let (offset_created, _) = routines::handle_with_tz(
            p.path(),
            &json!({
                "action": "create",
                "draft": {
                    "name": "Offset",
                    "prompt": "Ping",
                    "agentId": "codex",
                    "projectPath": null,
                    "schedule": { "kind": "weekly", "days": [1], "time": "21:00", "timeZone": "+08:00" },
                    "scope": { "level": "read", "web": false },
                    "timeLimitMinutes": 15,
                    "keptRunSessions": 10,
                    "options": []
                }
            }),
            NOW,
            &utc_tz(),
        )
        .unwrap();
        // NOW is Monday 12:00 UTC = 20:00 +08:00, so Monday 21:00 +08:00 is NOW + 60m.
        assert_eq!(offset_created["routine"]["nextRunAt"], NOW + 60 * MINUTE_MS);
        assert_eq!(offset_created["routine"]["schedule"]["timeZone"], "+08:00");

        // Invalid timeZone strings (`local`, `Mars/Olympus`, `Etc/Unknown`, `Factory`, whitespace)
        // are rejected with invalid_request matching JS `isTimeZone`.
        for bad_tz in [
            "local",
            "Local",
            "Mars/Olympus",
            "Etc/Unknown",
            "Factory",
            " UTC",
            "",
        ] {
            assert_eq!(
                routines::handle_with_tz(
                    p.path(),
                    &json!({
                        "action": "create",
                        "draft": {
                            "name": "BadTz",
                            "prompt": "Ping",
                            "agentId": "codex",
                            "projectPath": null,
                            "schedule": { "kind": "weekly", "days": [1], "time": "09:00", "timeZone": bad_tz },
                            "scope": { "level": "read", "web": false },
                            "timeLimitMinutes": 15,
                            "keptRunSessions": 10,
                            "options": []
                        }
                    }),
                    NOW,
                    &utc_tz()
                ),
                Err("invalid_request"),
                "expected invalid_request for timeZone={bad_tz:?}"
            );
        }

        // Retired `plugin` harness is rejected with invalid_request (matches src/shared/agents.ts).
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({
                    "action": "create",
                    "draft": {
                        "name": "Plugin",
                        "prompt": "Ping",
                        "agentId": "plugin",
                        "projectPath": null,
                        "schedule": { "kind": "every", "minutes": 15, "from": NOW },
                        "scope": { "level": "read", "web": false },
                        "timeLimitMinutes": 15,
                        "keptRunSessions": 10,
                        "options": []
                    }
                }),
                NOW,
                &utc_tz()
            ),
            Err("invalid_request")
        );

        // Unregistered projectPath returns project_unavailable (matches live-routines.ts).
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({
                    "action": "create",
                    "draft": {
                        "name": "MissingProj",
                        "prompt": "Ping",
                        "agentId": "codex",
                        "projectPath": "/unregistered/folder",
                        "schedule": { "kind": "every", "minutes": 15, "from": NOW },
                        "scope": { "level": "read", "web": false },
                        "timeLimitMinutes": 15,
                        "keptRunSessions": 10,
                        "options": []
                    }
                }),
                NOW,
                &utc_tz()
            ),
            Err("project_unavailable")
        );

        // fake-agent rejected with agent_unavailable.
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({
                    "action": "create",
                    "draft": {
                        "name": "Fake",
                        "prompt": "Ping",
                        "agentId": "fake-agent",
                        "projectPath": null,
                        "schedule": { "kind": "every", "minutes": 15, "from": NOW },
                        "scope": { "level": "read", "web": false },
                        "timeLimitMinutes": 15,
                        "keptRunSessions": 10,
                        "options": []
                    }
                }),
                NOW,
                &utc_tz()
            ),
            Err("agent_unavailable")
        );
    }

    #[test]
    fn routines_iana_timezones_dst_transitions_and_host_local_identifier() {
        let p = TempProfile::new("rt-iana-dst");
        p.write_json(
            "settings.json",
            &json!({
                "version": 1,
                "onboarding": { "done": true, "step": "agents" },
                "detected": ["codex"]
            }),
        );

        // 1. Host local system timezone identifier is reported as real IANA name, never faked.
        let (sh_list, _) = routines::handle_with_tz(
            p.path(),
            &json!({ "action": "list" }),
            NOW,
            &TzResolver::from_iana("Asia/Shanghai"),
        )
        .unwrap();
        assert_eq!(sh_list["timeZone"], "Asia/Shanghai");

        let (ny_list, _) = routines::handle_with_tz(
            p.path(),
            &json!({ "action": "list" }),
            NOW,
            &TzResolver::from_iana("America/New_York"),
        )
        .unwrap();
        assert_eq!(ny_list["timeZone"], "America/New_York");

        // Real host local resolver (`TzResolver::local()`) returns a valid IANA name (never fake Etc/GMT offset).
        let (live_list, _) = routines::handle_with_tz(
            p.path(),
            &json!({ "action": "list" }),
            NOW,
            &TzResolver::local(),
        )
        .unwrap();
        let host_tz = live_list["timeZone"].as_str().expect("string timeZone");
        assert!(
            time_calc::lookup_iana_time_zone(host_tz).is_ok(),
            "host timeZone must be a valid IANA zone, got {host_tz}"
        );

        // Unnamed / fixed-offset / POSIX-only local timezone MUST fail closed with request_failed
        // instead of faking `Etc/GMT-8` or `UTC`!
        let fixed_plus8 = TzResolver::from_zone(TimeZone::fixed(jiff::tz::offset(8)));
        assert_eq!(
            routines::handle_with_tz(p.path(), &json!({ "action": "list" }), NOW, &fixed_plus8),
            Err("request_failed")
        );
        let posix_only = TzResolver::from_zone(TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap());
        assert_eq!(
            routines::handle_with_tz(p.path(), &json!({ "action": "list" }), NOW, &posix_only),
            Err("request_failed")
        );

        // 2. Asia/Shanghai once/weekly/cron schedule creation & exact UTC+8 computation.
        // 2026-12-15T08:59:00Z = 16:59 Asia/Shanghai.
        let dec_now = 1_797_325_140_000i64;
        let sh_1700 = 1_797_325_200_000i64; // 2026-12-15T09:00:00Z
        let (sh_once, _) = routines::handle_with_tz(
            p.path(),
            &json!({
                "action": "create",
                "draft": {
                    "name": "Shanghai Once",
                    "prompt": "Check nightly",
                    "agentId": "codex",
                    "projectPath": null,
                    "schedule": { "kind": "once", "at": "2026-12-15T17:00", "timeZone": "Asia/Shanghai" },
                    "scope": { "level": "read", "web": false },
                    "timeLimitMinutes": 15,
                    "keptRunSessions": 10,
                    "options": []
                }
            }),
            dec_now,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(sh_once["routine"]["nextRunAt"], sh_1700);
        // Past in Asia/Shanghai (16:58 Shanghai = 08:58Z < 08:59Z) rejected even when host is UTC!
        assert_eq!(
            routines::handle_with_tz(
                p.path(),
                &json!({
                    "action": "create",
                    "draft": {
                        "name": "Past Shanghai",
                        "prompt": "Check",
                        "agentId": "codex",
                        "projectPath": null,
                        "schedule": { "kind": "once", "at": "2026-12-15T16:58", "timeZone": "Asia/Shanghai" },
                        "scope": { "level": "read", "web": false },
                        "timeLimitMinutes": 15,
                        "keptRunSessions": 10,
                        "options": []
                    }
                }),
                dec_now,
                &utc_tz()
            ),
            Err("invalid_request")
        );

        // 3. America/New_York DST spring-forward (`2027-03-14 02:00 -> 03:00`) & fall-back (`2027-11-07 01:00` repeated).
        let before_spring = 1_805_007_540_000i64; // 2027-03-14T06:59:00Z (01:59 EST)
        let gap_end = 1_805_007_600_000i64; // 2027-03-14T07:00:00Z (03:00 EDT)
        let hourly_ny = time_calc::ParsedSchedule::Cron {
            expression: "0 * * * *".into(),
            time_zone: Some("America/New_York".into()),
        };
        assert_eq!(
            time_calc::validate_schedule(&hourly_ny, before_spring, &utc_tz()),
            Ok(())
        );
        assert_eq!(
            time_calc::next_run_after(&hourly_ny, before_spring, &utc_tz()),
            Ok(Some(gap_end))
        );
        // Stepping after gap_end advances cleanly to 08:00Z (04:00 EDT), never repeating 07:00Z.
        assert_eq!(
            time_calc::next_run_after(&hourly_ny, gap_end, &utc_tz()),
            Ok(Some(gap_end + 60 * MINUTE_MS))
        );

        // Multiple slots inside the gap collapse to gap_end without false frequency rejection.
        let twice_in_gap = time_calc::ParsedSchedule::Cron {
            expression: "0,30 2 * * *".into(),
            time_zone: Some("America/New_York".into()),
        };
        assert_eq!(
            time_calc::validate_schedule(&twice_in_gap, before_spring, &utc_tz()),
            Ok(())
        );
        assert_eq!(
            time_calc::next_run_after(&twice_in_gap, before_spring, &utc_tz()),
            Ok(Some(gap_end))
        );
        assert_eq!(
            time_calc::next_run_after(&twice_in_gap, gap_end, &utc_tz()),
            Ok(Some(1_805_090_400_000)) // 2027-03-15T06:00:00Z (02:00 EDT)
        );
        // Cadence < 5m is still rejected even when first run falls inside a DST gap.
        let too_fast_in_gap = time_calc::ParsedSchedule::Cron {
            expression: "1,3 2 14 3 *".into(),
            time_zone: Some("America/New_York".into()),
        };
        assert_eq!(
            time_calc::validate_schedule(&too_fast_in_gap, before_spring, &utc_tz()),
            Err("invalid_request")
        );

        // Fall-back overlap: 2027-11-07 01:00 EDT (05:00Z) -> repeated 01:00 EST (06:00Z) -> 02:00 EST (07:00Z).
        let before_fall = 1_825_563_540_000i64; // 2027-11-07T04:59:00Z
        let first_one_am = 1_825_563_600_000i64; // 2027-11-07T05:00:00Z
        let second_one_am = 1_825_567_200_000i64; // 2027-11-07T06:00:00Z
        let two_am_est = 1_825_570_800_000i64; // 2027-11-07T07:00:00Z
        assert_eq!(
            time_calc::next_run_after(&hourly_ny, before_fall, &utc_tz()),
            Ok(Some(first_one_am))
        );
        // After first 01:00 EDT, second 01:00 EST is skipped -> next run is 02:00 EST (07:00Z).
        assert_eq!(
            time_calc::next_run_after(&hourly_ny, first_one_am, &utc_tz()),
            Ok(Some(two_am_est))
        );
        assert_eq!(
            time_calc::next_run_after(&hourly_ny, second_one_am, &utc_tz()),
            Ok(Some(two_am_est))
        );

        // 4. Exotic real IANA DST & non-hour zones (matching src/shared/schedule.test.ts).
        // Australia/Lord_Howe 30m jump: 2027-10-03 01:59 (+10:30) -> 02:30 (+11:00) at 2027-10-02T15:30:00Z.
        let lord_howe = time_calc::ParsedSchedule::Cron {
            expression: "0,30 * * * *".into(),
            time_zone: Some("Australia/Lord_Howe".into()),
        };
        let lh_before = 1_822_490_940_000i64; // 2027-10-02T15:29:00Z
        let lh_gap_end = 1_822_491_000_000i64; // 2027-10-02T15:30:00Z
        assert_eq!(
            time_calc::next_run_after(&lord_howe, lh_before, &utc_tz()),
            Ok(Some(lh_gap_end))
        );
        assert_eq!(
            time_calc::next_run_after(&lord_howe, lh_gap_end, &utc_tz()),
            Ok(Some(lh_gap_end + 30 * MINUTE_MS))
        );

        // America/Godthab cross-midnight jump: 2027-03-27 22:59 (-02) -> 2027-03-28 00:00 (-01) at 01:00:00Z.
        let godthab = time_calc::ParsedSchedule::Cron {
            expression: "0 * * * *".into(),
            time_zone: Some("America/Godthab".into()),
        };
        let g_before = 1_806_195_540_000i64; // 2027-03-28T00:59:00Z
        let g_gap_end = 1_806_195_600_000i64; // 2027-03-28T01:00:00Z
        assert_eq!(
            time_calc::next_run_after(&godthab, g_before, &utc_tz()),
            Ok(Some(g_gap_end))
        );
        assert_eq!(
            time_calc::next_run_after(&godthab, g_gap_end, &utc_tz()),
            Ok(Some(g_gap_end + 60 * MINUTE_MS))
        );

        // Antarctica/Troll 2h jump: 2027-03-28 00:59 (+00) -> 03:00 (+02) at 01:00:00Z.
        let troll = time_calc::ParsedSchedule::Cron {
            expression: "0 * * * *".into(),
            time_zone: Some("Antarctica/Troll".into()),
        };
        assert_eq!(
            time_calc::next_run_after(&troll, g_before, &utc_tz()),
            Ok(Some(g_gap_end))
        );
        assert_eq!(
            time_calc::next_run_after(&troll, g_gap_end, &utc_tz()),
            Ok(Some(g_gap_end + 60 * MINUTE_MS))
        );

        // Asia/Kathmandu (+05:45) across local midnight + large cron step (> 63) matching JS.
        let kathmandu = time_calc::ParsedSchedule::Cron {
            expression: "*/15 * * * *".into(),
            time_zone: Some("Asia/Kathmandu".into()),
        };
        let km_start = 1_798_221_600_000i64; // 2026-12-25T18:00:00Z
        assert_eq!(
            time_calc::next_run_after(&kathmandu, km_start, &utc_tz()),
            Ok(Some(km_start + 15 * MINUTE_MS))
        );
        let big_step = time_calc::ParsedSchedule::Cron {
            expression: "*/100 9 * * *".into(),
            time_zone: Some("Asia/Shanghai".into()),
        };
        assert_eq!(
            time_calc::validate_schedule(&big_step, dec_now, &utc_tz()),
            Ok(())
        );
    }

    #[test]
    fn reminders_dst_gap_overlap_and_iana_travel_match_js_contract() {
        let p = TempProfile::new("rem-dst-iana");
        let sessions = seed_sessions(&p);
        let ny = TzResolver::from_iana("America/New_York");
        let shanghai = TzResolver::from_iana("Asia/Shanghai");

        // 1. Fall-back overlap in America/New_York: 2027-11-07T01:30 occurs at 05:30Z (EDT) and 06:30Z (EST).
        let before_fold = 1_825_563_540_000i64; // 2027-11-07T04:59:00Z
        let first_0130 = 1_825_565_400_000i64; // 2027-11-07T05:30:00Z (EDT)
        let second_0130 = 1_825_569_000_000i64; // 2027-11-07T06:30:00Z (EST)
        let (set_fold, _) = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "set",
                "sessionId": "sess-1",
                "at": first_0130,
                "wall": "2027-11-07T01:30",
                "note": "\u{feff}Review\u{feff}DST\tplan"
            }),
            &sessions,
            before_fold,
            &ny,
        )
        .unwrap();
        assert_eq!(set_fold["ok"], true);
        assert_eq!(set_fold["reminder"]["at"], first_0130);
        assert_eq!(set_fold["reminder"]["wall"], "2027-11-07T01:30");
        assert_eq!(set_fold["reminder"]["note"], "Review DST plan");

        // Fires once at first 01:30 EDT, never fires a second time at 01:30 EST!
        let due1 = reminders::due_with_tz(p.path(), first_0130, &ny).unwrap();
        assert_eq!(due1.len(), 1);
        assert_eq!(due1[0]["reminder"]["status"], "due");
        assert!(
            reminders::due_with_tz(p.path(), second_0130, &ny)
                .unwrap()
                .is_empty()
        );

        // 2. Spring-forward gap in America/New_York: 2027-03-14T02:30 -> 03:30 EDT (07:30Z), matching JS `new Date`.
        let before_gap = 1_805_007_540_000i64; // 2027-03-14T06:59:00Z
        let gap_shifted = 1_805_009_400_000i64; // 2027-03-14T07:30:00Z (03:30 EDT)
        let (set_gap, _) = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "set",
                "sessionId": "sess-2",
                "at": gap_shifted,
                "wall": "2027-03-14T02:30"
            }),
            &sessions,
            before_gap,
            &ny,
        )
        .unwrap();
        assert_eq!(set_gap["ok"], true);
        assert_eq!(set_gap["reminder"]["at"], gap_shifted);
        // `wall` is dropped because wallOf(07:30Z) is 03:30 != 02:30 (matches store.ts).
        assert!(set_gap["reminder"].get("wall").is_none());

        // Cross-midnight DST gap (America/Godthab 2027-03-27T23:30 -> rolls to Mar 28): rejected like JS `wallTime() === null`.
        let godthab = TzResolver::from_iana("America/Godthab");
        assert_eq!(
            reminders::handle_with_tz(
                p.path(),
                &json!({
                    "action": "set",
                    "sessionId": "sess-2",
                    "at": 1_806_197_400_000i64,
                    "wall": "2027-03-27T23:30"
                }),
                &sessions,
                1_806_190_000_000i64,
                &godthab
            ),
            Err("invalid_request")
        );

        // 3. Traveling west (Asia/Shanghai -> America/New_York) shifts pending wall reminder forward
        // without prematurely firing!
        // Set for 2026-06-15T18:00 in Asia/Shanghai = 10:00:00Z.
        let sh_1800 = 1_781_517_600_000i64; // 2026-06-15T10:00:00Z
        let ny_1800 = 1_781_560_800_000i64; // 2026-06-15T22:00:00Z (18:00 EDT)
        p.write_json(
            "state/reminders.json",
            &json!({
                "version": 1,
                "reminders": [{
                    "id": "rem-travel",
                    "sessionId": "sess-1",
                    "at": sh_1800,
                    "wall": "2026-06-15T18:00",
                    "setAt": sh_1800 - 3_600_000,
                    "updatedAt": sh_1800 - 3_600_000,
                    "status": "pending"
                }]
            }),
        );
        // At 10:05Z (= 06:05 AM EDT in New York), must NOT fire; updates `at` to 22:00Z!
        let travel_evs = reminders::due_with_tz(p.path(), sh_1800 + 5 * MINUTE_MS, &ny).unwrap();
        assert_eq!(travel_evs.len(), 1);
        assert_eq!(travel_evs[0]["reminder"]["status"], "pending");
        assert_eq!(travel_evs[0]["reminder"]["at"], ny_1800);
        assert_eq!(
            reminders::next_due_with_tz(p.path(), sh_1800 + 5 * MINUTE_MS, &ny),
            Ok(Some(ny_1800))
        );
        // Back in Asia/Shanghai at 10:05Z (= 18:05 Shanghai), fires immediately!
        let sh_evs = reminders::due_with_tz(p.path(), sh_1800 + 5 * MINUTE_MS, &shanghai).unwrap();
        assert_eq!(sh_evs.len(), 1);
        assert_eq!(sh_evs[0]["reminder"]["status"], "due");
        assert_eq!(sh_evs[0]["reminder"]["at"], sh_1800);
    }

    #[test]
    fn service_router_dispatches_and_rejects_unknown_service() {
        let p = TempProfile::new("router");
        let sessions = seed_sessions(&p);
        let (rem, _) = service(
            p.path(),
            "reminders",
            &json!({ "action": "list" }),
            &sessions,
            NOW,
        )
        .unwrap();
        assert_eq!(rem["action"], "list");
        let (rt, _) = service(
            p.path(),
            "routines",
            &json!({ "action": "list" }),
            &sessions,
            NOW,
        )
        .unwrap();
        assert_eq!(rt["action"], "list");
        assert_eq!(
            service(
                p.path(),
                "other",
                &json!({ "action": "list" }),
                &sessions,
                NOW
            ),
            Err("unsupported_op")
        );
    }

    // -----------------------------------------------------------------------
    // Native routine scheduling, once-only dispatch, cancellation, approval,
    // pause/resume, persisted runs/cleanup, missed tasks, DST & reminder lifecycle
    // -----------------------------------------------------------------------

    fn seed_native_profile(p: &TempProfile) {
        p.write_json(
            "settings.json",
            &json!({
                "version": 1,
                "onboarding": { "done": true, "step": "agents" },
                "detected": ["codex", "claude-code"]
            }),
        );
        let _ = create_threads_db(p);
    }

    fn make_routine_entry(
        id: &str,
        name: &str,
        agent_id: &str,
        schedule: Value,
        checked_through: i64,
    ) -> Value {
        json!({
            "id": id,
            "name": name,
            "prompt": format!("Execute {name}"),
            "agentId": agent_id,
            "projectPath": null,
            "options": [],
            "trigger": { "kind": "schedule", "schedule": schedule },
            "scope": { "level": "read", "web": false },
            "timeLimitMinutes": 15,
            "keptRunSessions": 10,
            "enabled": true,
            "createdAt": checked_through,
            "updatedAt": checked_through,
            "checkedThrough": checked_through
        })
    }

    #[test]
    fn failed_once_insert_and_commit_remain_due_until_a_run_is_confirmed() {
        let p = TempProfile::new("once-recovery");
        seed_native_profile(&p);
        let id = "r-100000000004";
        let routine = make_routine_entry(
            id,
            "Once",
            "codex",
            json!({"kind":"once","at":"2026-06-15T12:00","timeZone":"UTC"}),
            NOW - MINUTE_MS,
        );
        let initial = json!({"version":1,"routines":[routine]});
        p.write_json("state/routines.json", &initial);
        let db = Connection::open(p.path().join("state/threads.db")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_run BEFORE INSERT ON routine_runs
             BEGIN SELECT RAISE(ABORT, 'no insert'); END;",
        )
        .unwrap();
        assert_eq!(
            dispatch_broker_routines(p.path(), NOW),
            Err("request_failed")
        );
        assert_eq!(p.read_json("state/routines.json"), initial);

        // A deferred constraint lets the insert succeed and the JSON save complete,
        // then rejects the SQLite commit, just like losing the transaction on restart.
        db.execute_batch(
            "DROP TRIGGER reject_run;
             CREATE TABLE accepted(id INTEGER PRIMARY KEY);
             CREATE TABLE pending(id INTEGER REFERENCES accepted DEFERRABLE INITIALLY DEFERRED);
             CREATE TRIGGER reject_commit AFTER INSERT ON routine_runs
             BEGIN INSERT INTO pending VALUES (1); END;",
        )
        .unwrap();
        assert_eq!(
            dispatch_broker_routines(p.path(), NOW),
            Err("request_failed")
        );
        let disk = p.read_json("state/routines.json");
        assert_eq!(disk["routines"][0]["checkedThrough"], NOW);
        assert_eq!(disk["routines"][0]["pendingRun"]["at"], NOW);
        assert!(runs_db::get_active_runs(&db).unwrap().is_empty());
        db.execute_batch("DROP TRIGGER reject_commit;").unwrap();
        drop(db);

        clear_runtime_state(p.path());
        let wake =
            background::standalone_deadlines(p.path(), &json!({}), NOW + 1, false, false, None)
                .unwrap();
        assert!(wake.routines_due(NOW + 1));
        assert!(
            reconcile_startup(p.path(), NOW + 1)
                .unwrap()
                .settled_routine_ids
                .is_empty()
        );
        let retry = dispatch_broker_routines(p.path(), NOW + 1).unwrap();
        assert_eq!(retry.dispatches.len(), 1);
        assert_eq!(retry.dispatches[0].scheduled_for, Some(NOW));
        assert!(
            dispatch_broker_routines(p.path(), NOW + 2)
                .unwrap()
                .claims
                .is_empty()
        );

        clear_runtime_state(p.path());
        let recovered = reconcile_startup(p.path(), NOW + 3).unwrap();
        assert_eq!(recovered.interrupted_runs.len(), 1);
        assert_eq!(recovered.interrupted_runs[0].id, retry.dispatches[0].run_id);
        assert_eq!(recovered.settled_routine_ids, vec![id]);
        assert!(
            dispatch_broker_routines(p.path(), NOW + 4)
                .unwrap()
                .claims
                .is_empty()
        );
        assert!(
            p.read_json("state/routines.json")["routines"][0]
                .get("pendingRun")
                .is_none()
        );
    }

    #[test]
    fn standalone_one_time_pause_preserves_an_earlier_reminder_without_active_runs() {
        let p = TempProfile::new("once-paused");
        seed_native_profile(&p);
        seed_sessions(&p);
        let routine = make_routine_entry(
            "r-100000000005",
            "Once",
            "codex",
            json!({"kind":"once","at":"2026-06-15T12:00","timeZone":"UTC"}),
            NOW - MINUTE_MS,
        );
        p.write_json(
            "state/routines.json",
            &json!({"version":1,"routines":[routine]}),
        );
        let remind_at = NOW + MINUTE_MS;
        let reset_at = NOW + 30 * MINUTE_MS;
        p.write_json(
            "state/reminders.json",
            &json!({"version":1,"reminders":[
                {"id":"r-1","sessionId":"sess-1","status":"pending","at":remind_at,"setAt":NOW-1000}
            ]}),
        );
        update_agent_limits(
            p.path(),
            "codex",
            vec![PlanLimit {
                window: "five_hour".into(),
                label: "5-hour".into(),
                used_percent: Some(95.0),
                resets_at: Some(reset_at),
                state: "warning".into(),
                observed_at: NOW,
                extra_usage: false,
                models: Vec::new(),
            }],
            NOW,
        )
        .unwrap();
        assert!(
            dispatch_broker_routines(p.path(), NOW)
                .unwrap()
                .claims
                .is_empty()
        );
        let inspect = |now| {
            background::standalone_deadlines(p.path(), &json!({}), now, false, false, None).unwrap()
        };
        let deadlines = inspect(NOW);
        assert_eq!(deadlines.next(), Some(remind_at));
        assert!(!deadlines.routines_due(remind_at));
        assert!(deadlines.routines_due(reset_at));
        assert_eq!(due(p.path(), remind_at).unwrap().len(), 1);
        assert_eq!(inspect(remind_at).next(), Some(reset_at));
        assert_eq!(
            dispatch_broker_routines(p.path(), reset_at)
                .unwrap()
                .dispatches
                .len(),
            1
        );
    }

    #[test]
    fn native_routines_reject_extra_read_roots_but_allow_removing_existing_ones() {
        let p = TempProfile::new("read-roots");
        seed_native_profile(&p);
        let root = p.mkdir("extra");
        let id = "r-100000000006";
        let mut routine = make_routine_entry(
            id,
            "Once",
            "codex",
            json!({"kind":"once","at":"2026-06-15T12:30","timeZone":"UTC"}),
            NOW - MINUTE_MS,
        );
        let initial = json!({"version":1, "routines":[routine]});
        p.write_json("state/routines.json", &initial);
        let apply = |action| {
            dispatch::service_with_host_tz(p.path(), "routines", &action, &[], NOW, &utc_tz())
        };
        assert_eq!(
            apply(json!({"action":"create","draft":{
                "prompt":"Inspect", "agentId":"codex", "projectPath":null, "readRoots":[root],
                "scope":{"level":"read","web":false}, "schedule":routine["trigger"]["schedule"],
                "timeLimitMinutes":15,"keptRunSessions":10
            }})),
            Err("operation_restricted")
        );
        assert_eq!(
            apply(json!({"action":"update","routineId":id,"changes":{"readRoots":[root]}})),
            Err("operation_restricted")
        );
        assert_eq!(p.read_json("state/routines.json"), initial);

        routine["readRoots"] = json!([root]);
        p.write_json(
            "state/routines.json",
            &json!({"version":1,"routines":[routine]}),
        );
        assert_eq!(
            apply(json!({"action":"update","routineId":id,"changes":{"prompt":"Inspect"}})),
            Err("operation_restricted")
        );
        apply(json!({"action":"toggle","routineId":id,"enabled":false})).unwrap();
        apply(json!({"action":"update","routineId":id,"changes":{"readRoots":[]}})).unwrap();
        assert!(
            p.read_json("state/routines.json")["routines"][0]
                .get("readRoots")
                .is_none()
        );
    }

    #[test]
    fn native_dispatch_startup_reconcile_missed_tasks_and_once_only_guarantee() {
        let p = TempProfile::new("native-reconcile-missed");
        seed_native_profile(&p);

        let r_every = "r-100000000001";
        let r_once_done = "r-100000000002";
        let r_once_wait = "r-100000000003";

        let mut wait_entry = make_routine_entry(
            r_once_wait,
            "Once Owed",
            "codex",
            json!({ "kind": "once", "at": "2026-06-15T11:30", "timeZone": "UTC" }),
            NOW - 10 * MINUTE_MS,
        );
        wait_entry["waiting"] = json!({ "for": "plan_limit", "at": NOW - 30 * MINUTE_MS });

        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    make_routine_entry(
                        r_every,
                        "Every 15m",
                        "codex",
                        json!({ "kind": "every", "minutes": 15, "from": NOW - 60 * MINUTE_MS }),
                        NOW - 45 * MINUTE_MS
                    ),
                    make_routine_entry(
                        r_once_done,
                        "Once Past",
                        "codex",
                        json!({ "kind": "once", "at": "2026-06-15T11:00", "timeZone": "UTC" }),
                        NOW - 5 * MINUTE_MS
                    ),
                    wait_entry
                ]
            }),
        );

        // Seed an orphaned active run left over from a crash.
        {
            let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
            let orphan = json!({
                "id": "run-orphan000001",
                "routineId": r_every,
                "trigger": "schedule",
                "scheduledFor": NOW - 45 * MINUTE_MS,
                "count": 1,
                "status": "running",
                "reason": null,
                "sessionId": "sess-old",
                "startedAt": NOW - 45 * MINUTE_MS,
                "endedAt": null,
                "workingMs": 1200,
                "stopReason": null,
                "error": null,
                "output": null,
                "usage": null,
                "changedFiles": [],
                "seen": false
            });
            conn.execute(
                "INSERT INTO routine_runs (routine_id, seq, run_id, session_id, status, json) \
                 VALUES (?1, 1, 'run-orphan000001', 'sess-old', 'running', ?2)",
                rusqlite::params![r_every, orphan.to_string()],
            )
            .unwrap();
        }

        // 1. Startup reconciliation interrupts orphan run, settles past once routine without wait,
        //    and preserves the once routine that still owes its wait.
        let report = dispatch::reconcile_startup_with_tz(p.path(), NOW, &utc_tz()).unwrap();
        assert_eq!(report.interrupted_runs.len(), 1);
        assert_eq!(report.interrupted_runs[0].id, "run-orphan000001");
        assert_eq!(report.interrupted_runs[0].status, "interrupted");
        assert_eq!(report.settled_routine_ids, vec![r_once_done.to_owned()]);

        let after_reconcile = p.read_json("state/routines.json");
        assert_eq!(after_reconcile["routines"][1]["enabled"], false);
        assert_eq!(after_reconcile["routines"][2]["enabled"], true);
        assert!(after_reconcile["routines"][2].get("waiting").is_some());

        // 2. First tick after startup catches up missed 3 occurrences (at -30m, -15m, 0m) as
        //    a single "catch-up" dispatch AND launches the owed one-time wait.
        let tick1 = dispatch::dispatch_due_routines_with_tz(p.path(), NOW, &utc_tz()).unwrap();
        assert_eq!(tick1.dispatches.len(), 2);
        let every_disp = tick1
            .dispatches
            .iter()
            .find(|d| d.routine_id == r_every)
            .expect("every dispatch");
        assert_eq!(every_disp.trigger, "catch-up");
        assert_eq!(every_disp.count, 3);
        assert_eq!(every_disp.scheduled_for, Some(NOW - 30 * MINUTE_MS));
        let wait_disp = tick1
            .dispatches
            .iter()
            .find(|d| d.routine_id == r_once_wait)
            .expect("wait dispatch");
        assert_eq!(wait_disp.trigger, "catch-up");
        assert_eq!(wait_disp.scheduled_for, Some(NOW - 30 * MINUTE_MS));

        // checkedThrough and waiting removal were persisted BEFORE returning dispatches.
        let disk_after_tick1 = p.read_json("state/routines.json");
        assert_eq!(disk_after_tick1["routines"][0]["checkedThrough"], NOW);
        assert!(disk_after_tick1["routines"][2].get("waiting").is_none());

        // 3. Re-ticking at the same timestamp MUST NOT dispatch either run a second time!
        let tick2 = dispatch::dispatch_due_routines_with_tz(p.path(), NOW, &utc_tz()).unwrap();
        assert!(tick2.dispatches.is_empty());
        assert!(tick2.host_commands.is_empty());

        // 4. Power suspend sets gap flag and does not dispatch; power resume catches up missed slot.
        let _ = dispatch::finish_run_with_tz(
            p.path(),
            &every_disp.run_id,
            RunCompletion {
                status: "succeeded".into(),
                output: Some("# All checks passed\nDetails".into()),
                ..RunCompletion::default()
            },
            NOW + MINUTE_MS,
            &utc_tz(),
        )
        .unwrap();
        let _ = dispatch::finish_run_with_tz(
            p.path(),
            &wait_disp.run_id,
            RunCompletion {
                status: "succeeded".into(),
                ..RunCompletion::default()
            },
            NOW + MINUTE_MS,
            &utc_tz(),
        )
        .unwrap();
        // Owed once routine auto-disabled after finishing.
        assert_eq!(
            p.read_json("state/routines.json")["routines"][2]["enabled"],
            false
        );

        let susp =
            dispatch::on_power_event_with_tz(p.path(), false, NOW + 2 * MINUTE_MS, &utc_tz())
                .unwrap();
        assert!(susp.dispatches.is_empty());
        let resumed =
            dispatch::on_power_event_with_tz(p.path(), true, NOW + 20 * MINUTE_MS, &utc_tz())
                .unwrap();
        assert_eq!(resumed.dispatches.len(), 1);
        assert_eq!(resumed.dispatches[0].routine_id, r_every);
        assert_eq!(resumed.dispatches[0].trigger, "catch-up");
        assert_eq!(resumed.dispatches[0].count, 1);
    }

    #[test]
    fn native_dispatch_concurrency_queue_working_ms_waiting_and_wall_timeout() {
        let p = TempProfile::new("native-queue-timeout");
        seed_native_profile(&p);

        let r1 = "r-200000000001";
        let r2 = "r-200000000002";
        let r3 = "r-200000000003";
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    make_routine_entry(
                        r1,
                        "One",
                        "codex",
                        json!({ "kind": "every", "minutes": 60, "from": NOW + 60 * MINUTE_MS }),
                        NOW
                    ),
                    make_routine_entry(
                        r2,
                        "Two",
                        "codex",
                        json!({ "kind": "every", "minutes": 60, "from": NOW + 60 * MINUTE_MS }),
                        NOW
                    ),
                    make_routine_entry(
                        r3,
                        "Three",
                        "codex",
                        json!({ "kind": "every", "minutes": 60, "from": NOW + 60 * MINUTE_MS }),
                        NOW
                    )
                ]
            }),
        );

        // Start 3 manual runs -> first 2 start immediately (WORKING_RUNS = 2), 3rd is queued.
        let res1 = dispatch::run_now_with_tz(p.path(), r1, NOW, &utc_tz()).unwrap();
        assert_eq!(res1.response["run"]["status"], "starting");
        assert_eq!(res1.host_commands.len(), 1);
        let run1_id = res1.response["run"]["id"].as_str().unwrap().to_owned();

        // Duplicate runNow on busy routine fails with Err("busy").
        assert_eq!(
            dispatch::run_now_with_tz(p.path(), r1, NOW + 1000, &utc_tz()),
            Err("busy")
        );

        let res2 = dispatch::run_now_with_tz(p.path(), r2, NOW + 1000, &utc_tz()).unwrap();
        assert_eq!(res2.response["run"]["status"], "starting");
        assert_eq!(res2.host_commands.len(), 1);
        let run2_id = res2.response["run"]["id"].as_str().unwrap().to_owned();

        let res3 = dispatch::run_now_with_tz(p.path(), r3, NOW + 2000, &utc_tz()).unwrap();
        assert_eq!(res3.response["run"]["status"], "queued");
        let queued = dispatch::queued_claims(p.path()).unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].run_id, res3.response["run"]["id"]);
        assert!(res3.host_commands.is_empty());
        let run3_id = res3.response["run"]["id"].as_str().unwrap().to_owned();

        // Bind session & track workingMs across running -> waiting -> running -> finish.
        let _ = dispatch::record_run_session_created_with_tz(
            p.path(),
            &run1_id,
            "s-1",
            NOW + 3000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(
            active_run_for_session(p.path(), "s-1")
                .unwrap()
                .map(|r| r.id),
            Some(run1_id.clone())
        );
        let _ =
            dispatch::record_run_turn_started_with_tz(p.path(), &run1_id, NOW + 5000, &utc_tz())
                .unwrap();
        // Work for 10s, then wait for approval for 30s (workingMs must pause during wait!).
        let _ =
            dispatch::record_run_waiting_with_tz(p.path(), &run1_id, true, NOW + 15_000, &utc_tz())
                .unwrap();
        let _ = dispatch::record_run_waiting_with_tz(
            p.path(),
            &run1_id,
            false,
            NOW + 45_000,
            &utc_tz(),
        )
        .unwrap();
        // Work for another 5s, then finish -> total workingMs = 15_000ms, AND run3 promotes!
        let fin1 = dispatch::finish_run_with_tz(
            p.path(),
            &run1_id,
            RunCompletion {
                status: "succeeded".into(),
                output: Some("Summary line".into()),
                ..RunCompletion::default()
            },
            NOW + 50_000,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(fin1.dispatches.len(), 1);
        assert_eq!(fin1.dispatches[0].run_id, run3_id);
        assert_eq!(fin1.dispatches[0].routine_id, r3);

        // Verify persisted workingMs == 15_000 on run1.
        {
            let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
            let raw: String = conn
                .query_row(
                    "SELECT json FROM routine_runs WHERE run_id = ?1",
                    [&run1_id],
                    |row| row.get(0),
                )
                .unwrap();
            let val: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(val["workingMs"], 15_000);
            assert_eq!(val["status"], "succeeded");
        }

        // Bind session to run2, enter waiting, and verify wall-clock time limit (15m) STILL fires
        // during waiting, emitting HostCommand::CancelSession { intent: "timed_out" }.
        let _ = dispatch::record_run_session_created_with_tz(
            p.path(),
            &run2_id,
            "s-2",
            NOW + 4000,
            &utc_tz(),
        )
        .unwrap();
        let _ =
            dispatch::record_run_turn_started_with_tz(p.path(), &run2_id, NOW + 5000, &utc_tz())
                .unwrap();
        let _ =
            dispatch::record_run_waiting_with_tz(p.path(), &run2_id, true, NOW + 10_000, &utc_tz())
                .unwrap();

        let timeout_tick = dispatch::dispatch_due_routines_with_tz(
            p.path(),
            NOW + 15 * MINUTE_MS + 2000,
            &utc_tz(),
        )
        .unwrap();
        assert!(timeout_tick.host_commands.iter().any(|cmd| matches!(
            cmd,
            HostCommand::CancelSession { run_id, session_id, intent, .. }
            if run_id == &run2_id && session_id == "s-2" && intent == "timed_out"
        )));

        // When host settles the cancelled turn as "cancelled", native intent overrides to "timed_out".
        let fin2 = dispatch::finish_run_with_tz(
            p.path(),
            &run2_id,
            RunCompletion {
                status: "cancelled".into(),
                ..RunCompletion::default()
            },
            NOW + 15 * MINUTE_MS + 3000,
            &utc_tz(),
        )
        .unwrap();
        assert!(fin2.notifications.iter().any(|ev| {
            ev["event"] == "run" && ev["run"]["id"] == run2_id && ev["run"]["status"] == "timed_out"
        }));
    }

    #[test]
    fn native_dispatch_cancellation_session_archived_and_session_gone() {
        let p = TempProfile::new("native-cancel-session");
        seed_native_profile(&p);

        let r1 = "r-300000000001";
        let r2 = "r-300000000002";
        let r3 = "r-300000000003";
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    make_routine_entry(r1, "R1", "codex", json!({ "kind": "every", "minutes": 60, "from": NOW + 60 * MINUTE_MS }), NOW),
                    make_routine_entry(r2, "R2", "codex", json!({ "kind": "every", "minutes": 60, "from": NOW + 60 * MINUTE_MS }), NOW),
                    make_routine_entry(r3, "R3", "codex", json!({ "kind": "every", "minutes": 60, "from": NOW + 60 * MINUTE_MS }), NOW)
                ]
            }),
        );

        let run1 = dispatch::run_now_with_tz(p.path(), r1, NOW, &utc_tz()).unwrap();
        let run1_id = run1.response["run"]["id"].as_str().unwrap().to_owned();
        let run2 = dispatch::run_now_with_tz(p.path(), r2, NOW + 1000, &utc_tz()).unwrap();
        let run2_id = run2.response["run"]["id"].as_str().unwrap().to_owned();
        let run3 = dispatch::run_now_with_tz(p.path(), r3, NOW + 2000, &utc_tz()).unwrap();
        let run3_id = run3.response["run"]["id"].as_str().unwrap().to_owned();

        // 1. Cancel queued run3 -> cancelled immediately on disk, no CancelSession command.
        let c3 =
            dispatch::cancel_run_with_tz(p.path(), r3, &run3_id, NOW + 3000, &utc_tz()).unwrap();
        assert!(c3.host_commands.is_empty());
        assert!(c3.notifications.iter().any(|ev| {
            ev["event"] == "run" && ev["run"]["id"] == run3_id && ev["run"]["status"] == "cancelled"
        }));

        // 2. Bind session to run1 and cancel -> emits HostCommand::CancelSession.
        let _ = dispatch::record_run_session_created_with_tz(
            p.path(),
            &run1_id,
            "s-live-1",
            NOW + 4000,
            &utc_tz(),
        )
        .unwrap();
        let c1 =
            dispatch::cancel_run_with_tz(p.path(), r1, &run1_id, NOW + 5000, &utc_tz()).unwrap();
        assert_eq!(
            c1.host_commands,
            vec![HostCommand::CancelSession {
                run_id: run1_id.clone(),
                routine_id: r1.to_owned(),
                session_id: "s-live-1".to_owned(),
                intent: "cancelled".to_owned(),
            }]
        );

        // 3. Archiving s-live-1 settles run1 as cancelled.
        let arch =
            dispatch::record_session_archived_with_tz(p.path(), "s-live-1", NOW + 6000, &utc_tz())
                .unwrap();
        assert!(arch.notifications.iter().any(|ev| {
            ev["event"] == "run" && ev["run"]["id"] == run1_id && ev["run"]["status"] == "cancelled"
        }));

        // 4. Deleting session of active run2 interrupts it AND clears session_id from DB.
        let _ = dispatch::record_run_session_created_with_tz(
            p.path(),
            &run2_id,
            "s-live-2",
            NOW + 7000,
            &utc_tz(),
        )
        .unwrap();
        let gone =
            dispatch::record_session_gone_with_tz(p.path(), "s-live-2", NOW + 8000, &utc_tz())
                .unwrap();
        assert!(gone.notifications.iter().any(|ev| {
            ev["event"] == "run"
                && ev["run"]["id"] == run2_id
                && ev["run"]["status"] == "interrupted"
                && ev["run"]["sessionId"].is_null()
        }));
    }

    #[test]
    fn native_dispatch_approvals_once_only_expiry_and_session_settle() {
        let p = TempProfile::new("native-approvals");
        seed_native_profile(&p);

        let approval = register_routine_approval(
            p.path(),
            "sess-1",
            "entry-1",
            "create",
            None,
            "Nightly",
            NOW + 10 * MINUTE_MS,
        )
        .unwrap();
        assert_eq!(approval.outcome, None);

        // Confirm once succeeds and returns HostCommand::AnswerRoutineChange.
        let ans1 = dispatch::answer_routine_change_with_tz(
            p.path(),
            "sess-1",
            "entry-1",
            "confirm",
            NOW + MINUTE_MS,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(
            ans1.host_commands,
            vec![HostCommand::AnswerRoutineChange {
                session_id: "sess-1".into(),
                entry_id: "entry-1".into(),
                decision: "confirm".into(),
            }]
        );

        // Second answer on same card fails with Err("not_found").
        assert_eq!(
            dispatch::answer_routine_change_with_tz(
                p.path(),
                "sess-1",
                "entry-1",
                "decline",
                NOW + 2 * MINUTE_MS,
                &utc_tz(),
            ),
            Err("not_found")
        );

        // Expired card fails with Err("not_found").
        let _ = register_routine_approval(
            p.path(),
            "sess-1",
            "entry-2",
            "delete",
            Some("r-111111111111"),
            "Old",
            NOW + 5 * MINUTE_MS,
        )
        .unwrap();
        assert_eq!(
            dispatch::answer_routine_change_with_tz(
                p.path(),
                "sess-1",
                "entry-2",
                "confirm",
                NOW + 5 * MINUTE_MS,
                &utc_tz(),
            ),
            Err("not_found")
        );

        // settle_session_approvals closes open cards for that session.
        let _ = register_routine_approval(
            p.path(),
            "sess-2",
            "entry-3",
            "run",
            Some("r-111111111111"),
            "Run",
            NOW + 10 * MINUTE_MS,
        )
        .unwrap();
        assert_eq!(settle_session_approvals(p.path(), "sess-2"), 1);
        assert_eq!(
            dispatch::answer_routine_change_with_tz(
                p.path(),
                "sess-2",
                "entry-3",
                "confirm",
                NOW + MINUTE_MS,
                &utc_tz(),
            ),
            Err("not_found")
        );
    }

    #[test]
    fn native_dispatch_plan_limits_pause_resume_model_pools_bypass_and_one_time_wait() {
        let p = TempProfile::new("native-plan-limits");
        seed_native_profile(&p);

        // Configure agent-options with a paid model, a free model, and a third-party provider model.
        p.write_json(
            "state/agent-options.json",
            &json!({
                "version": 1,
                "agents": {
                    "claude-code": {
                        "config": [{
                            "id": "model",
                            "category": "model",
                            "type": "select",
                            "value": "claude-opus-4",
                            "choices": [
                                { "value": "claude-opus-4", "name": "Claude Opus 4" },
                                { "value": "claude-free", "name": "Claude Free", "description": "Free" }
                            ]
                        }]
                    }
                }
            }),
        );

        let r_paid = "r-400000000001";
        let r_once = "r-400000000002";
        let r_provider = "r-400000000003";
        let r_free = "r-400000000004";

        let mut provider_entry = make_routine_entry(
            r_provider,
            "Provider Bypass",
            "claude-code",
            json!({ "kind": "every", "minutes": 60, "from": NOW }),
            NOW - MINUTE_MS,
        );
        provider_entry["options"] =
            json!([{ "id": "model", "value": "kettu-provider:openrouter/claude-3.5" }]);

        let mut free_entry = make_routine_entry(
            r_free,
            "Free Model",
            "claude-code",
            json!({ "kind": "every", "minutes": 60, "from": NOW }),
            NOW - MINUTE_MS,
        );
        free_entry["options"] = json!([{ "id": "model", "value": "claude-free" }]);

        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    make_routine_entry(
                        r_paid,
                        "Paid Recurring",
                        "claude-code",
                        json!({ "kind": "every", "minutes": 15, "from": NOW }),
                        NOW - MINUTE_MS
                    ),
                    make_routine_entry(
                        r_once,
                        "Paid Once",
                        "claude-code",
                        json!({ "kind": "once", "at": "2026-06-15T12:05", "timeZone": "UTC" }),
                        NOW - MINUTE_MS
                    ),
                    provider_entry,
                    free_entry
                ]
            }),
        );

        // Push a near-limit plan-wide window (95% used, resets at NOW + 30m).
        let reset_at = NOW + 30 * MINUTE_MS;
        let pause_res = dispatch::update_agent_limits_with_tz(
            p.path(),
            "claude-code",
            vec![PlanLimit {
                window: "five_hour".into(),
                label: "5-hour".into(),
                used_percent: Some(95.0),
                resets_at: Some(reset_at),
                state: "warning".into(),
                observed_at: NOW,
                extra_usage: false,
                models: Vec::new(),
            }],
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(pause_res.pause_events.len(), 1);
        assert_eq!(pause_res.pause_events[0].change, PauseChange::Began);
        assert_eq!(
            pause_res.pause_events[0].model.as_deref(),
            Some("claude-opus-4")
        );
        assert_eq!(active_pauses(p.path()).len(), 1);

        // At NOW + 6m:
        // - r_paid is paused -> skipped with reason "plan_limit"
        // - r_once is paused -> skipped with reason "plan_limit" AND records `waiting: { for: "plan_limit", at: NOW + 5m }`
        // - r_provider (kettu-provider:) and r_free ("Free") BYPASS the plan-wide pause and dispatch!
        let tick =
            dispatch::dispatch_due_routines_with_tz(p.path(), NOW + 6 * MINUTE_MS, &utc_tz())
                .unwrap();
        assert_eq!(tick.dispatches.len(), 2);
        let disp_ids: Vec<&str> = tick
            .dispatches
            .iter()
            .map(|d| d.routine_id.as_str())
            .collect();
        assert!(disp_ids.contains(&r_provider));
        assert!(disp_ids.contains(&r_free));

        // Finish provider and free runs so concurrency slots are open.
        for d in &tick.dispatches {
            let _ = dispatch::finish_run_with_tz(
                p.path(),
                &d.run_id,
                RunCompletion {
                    status: "succeeded".into(),
                    ..RunCompletion::default()
                },
                NOW + 7 * MINUTE_MS,
                &utc_tz(),
            )
            .unwrap();
        }

        // Verify r_once persisted its owed wait on disk.
        let disk = p.read_json("state/routines.json");
        assert_eq!(disk["routines"][1]["waiting"]["for"], "plan_limit");
        assert_eq!(disk["routines"][1]["waiting"]["at"], NOW + 5 * MINUTE_MS);

        // Manual runNow STILL bypasses plan-limit pauses!
        let manual =
            dispatch::run_now_with_tz(p.path(), r_paid, NOW + 8 * MINUTE_MS, &utc_tz()).unwrap();
        assert_eq!(manual.host_commands.len(), 1);
        let manual_run_id = manual.response["run"]["id"].as_str().unwrap().to_owned();
        let _ = dispatch::finish_run_with_tz(
            p.path(),
            &manual_run_id,
            RunCompletion {
                status: "succeeded".into(),
                ..RunCompletion::default()
            },
            NOW + 9 * MINUTE_MS,
            &utc_tz(),
        )
        .unwrap();

        // Pause expires at reset_at -> emits TimeUp + RefreshAgentLimits AND immediately
        // catches up the owed r_once wait!
        let resume_tick =
            dispatch::dispatch_due_routines_with_tz(p.path(), reset_at, &utc_tz()).unwrap();
        assert!(
            resume_tick
                .pause_events
                .iter()
                .any(|e| e.change == PauseChange::TimeUp && e.pause.is_none())
        );
        assert!(resume_tick.host_commands.iter().any(|c| matches!(
            c,
            HostCommand::RefreshAgentLimits { agent_id } if agent_id == "claude-code"
        )));
        assert!(
            resume_tick
                .dispatches
                .iter()
                .any(|d| d.routine_id == r_once && d.trigger == "catch-up")
        );
        assert!(active_pauses(p.path()).is_empty());
    }

    #[test]
    fn standalone_delivery_refuses_before_manual_claim_and_records_only_matching_failed_destinations()
     {
        let p = TempProfile::new("native-delivery");
        seed_native_profile(&p);
        let id = "r-500000000003";
        let mut routine = make_routine_entry(
            id,
            "Daily",
            "codex",
            json!({"kind":"every","minutes":60,"from":NOW+60*MINUTE_MS}),
            NOW,
        );
        routine["botId"] = json!("bot-alpha");
        routine["deliverTo"] = json!({"botId":"bot-alpha","channelKey":"paired-adapter","chatId":"private-target","direct":true,
            "channelTitle":"Team channel","chatTitle":null});
        let mut disk = json!({"version":1,"routines":[routine]});
        p.write_json("state/routines.json", &disk);
        let request = json!({"action":"runNow","routineId":id,"confirmed":true});
        assert_eq!(
            dispatch::check_standalone_delivery(p.path(), &request),
            Err("unsupported_op")
        );
        assert_eq!(p.read_json("state/routines.json"), disk);
        let refuse = || RunCompletion {
            status: "failed".into(),
            channel_unavailable: true,
            error: Some(json!({"message":"bot_channel_unavailable"})),
            ..Default::default()
        };
        for changed in [false, true] {
            let action = dispatch::run_now_with_tz(p.path(), id, NOW, &utc_tz()).unwrap();
            assert!(
                matches!(action.host_commands.as_slice(),[HostCommand::StartRun(run)] if run.requires_delivery)
            );
            let key = action.response["run"]["id"].as_str().unwrap();
            if changed {
                disk["routines"][0]["deliverTo"]["botId"] = json!("bot-other");
                p.write_json("state/routines.json", &disk);
                assert_eq!(
                    dispatch::check_standalone_delivery(p.path(), &request),
                    Err("operation_restricted")
                );
            }
            let tick =
                dispatch::finish_run_with_tz(p.path(), key, refuse(), NOW + 1, &utc_tz()).unwrap();
            assert!(
                tick.notifications
                    .iter()
                    .any(|v| v["run"]["status"] == "failed" && v["run"]["hasError"] == true)
            );
            assert!(!format!("{:?}", tick.notifications).contains("private-target"));
            let conn = storage::open_threads_readonly(p.path()).unwrap().unwrap();
            let saved = runs_db::get_run_by_id(&conn, key).unwrap().unwrap();
            assert_eq!(saved.status, "failed");
            assert!(saved.session_id.is_none());
            if changed {
                assert_eq!(saved.delivery, None);
                assert_eq!(saved.error.unwrap()["message"], "routine_delivery_changed");
            } else {
                let receipt = saved.delivery.unwrap();
                assert_eq!(receipt["state"], "failed");
                assert_eq!(receipt["channelTitle"], "Team channel");
                assert!(receipt.get("chatId").is_none());
            }
            assert!(
                dispatch::finish_run_with_tz(p.path(), key, refuse(), NOW + 2, &utc_tz())
                    .unwrap()
                    .notifications
                    .is_empty()
            );
            assert_eq!(p.read_json("state/routines.json"), disk);
        }
    }

    #[test]
    fn native_dispatch_persisted_runs_cleanup_retention_holds_delete_and_bot_disable() {
        let p = TempProfile::new("native-cleanup-delete");
        seed_native_profile(&p);

        let r1 = "r-500000000001";
        let r_bot = "r-500000000002";
        let mut bot_entry = make_routine_entry(
            r_bot,
            "Bot Routine",
            "codex",
            json!({ "kind": "every", "minutes": 60, "from": NOW + 60 * MINUTE_MS }),
            NOW,
        );
        bot_entry["botId"] = json!("bot-alpha");

        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [
                    make_routine_entry(
                        r1,
                        "Trim Me",
                        "codex",
                        json!({ "kind": "every", "minutes": 60, "from": NOW + 60 * MINUTE_MS }),
                        NOW
                    ),
                    bot_entry
                ]
            }),
        );

        // Create 13 sessions:
        // - s-stale (missing from sessions.json) -> stale_missing_session_ids
        // - s-pinned (pinnedAt) -> held ("pinned")
        // - s-followup (user follow-up message in entries) -> held ("continued")
        // - s-01..s-12 -> 12 unheld sessions; with kept=10, oldest 2 (s-01, s-02) + s-stale are trimmed!
        let mut session_list = vec![
            json!({ "id": "s-pinned", "agentId": "codex", "acpSessionId": "a-p", "title": "Pinned", "pinnedAt": NOW }),
            json!({ "id": "s-followup", "agentId": "codex", "acpSessionId": "a-f", "title": "Followup" }),
        ];
        for i in 1..=12 {
            session_list.push(json!({
                "id": format!("s-{i:02}"),
                "agentId": "codex",
                "acpSessionId": format!("a-{i:02}"),
                "title": format!("Run {i}")
            }));
        }
        p.write_json(
            "state/sessions.json",
            &json!({ "version": 1, "sessions": session_list }),
        );

        {
            let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
            let sids: Vec<String> = std::iter::once("s-stale".to_owned())
                .chain(std::iter::once("s-pinned".to_owned()))
                .chain(std::iter::once("s-followup".to_owned()))
                .chain((1..=12).map(|i| format!("s-{i:02}")))
                .collect();
            for (idx, sid) in sids.iter().enumerate() {
                let seq = (idx + 1) as i64;
                let run_id = format!("run-hist{seq:06}");
                let rec = json!({
                    "id": run_id,
                    "routineId": r1,
                    "trigger": "schedule",
                    "scheduledFor": NOW - (20 - seq) * MINUTE_MS,
                    "count": 1,
                    "status": "succeeded",
                    "reason": null,
                    "sessionId": sid,
                    "startedAt": NOW - (20 - seq) * MINUTE_MS,
                    "endedAt": NOW - (19 - seq) * MINUTE_MS,
                    "workingMs": 1000,
                    "stopReason": "end_turn",
                    "error": null,
                    "output": "ok",
                    "usage": null,
                    "changedFiles": [],
                    "seen": true
                });
                conn.execute(
                    "INSERT INTO routine_runs VALUES (?1, ?2, ?3, ?4, 'succeeded', ?5)",
                    rusqlite::params![r1, seq, run_id, sid, rec.to_string()],
                )
                .unwrap();
            }
            // Add initial routine prompt + human follow-up message on s-followup.
            conn.execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s-followup', 1, 1, 'e1', 'user', ?1)",
                [json!({ "id": "e1", "kind": "user", "content": [{ "type": "text", "text": "initial" }] }).to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES ('s-followup', 2, 2, 'e2', 'user', ?1)",
                [json!({ "id": "e2", "kind": "user", "content": [{ "type": "text", "text": "human followup" }] }).to_string()],
            )
            .unwrap();
        }

        // count_removed_run_sessions sees 3 excess (s-stale + s-01 + s-02), holding s-pinned & s-followup.
        assert_eq!(count_removed_run_sessions(p.path(), r1, 10), Ok(3));
        assert_eq!(dispatch::requires_session_cleanup(p.path(), r1), Ok(true));
        assert_eq!(
            dispatch::requires_session_cleanup(p.path(), r_bot),
            Ok(false)
        );

        // plan_and_prune_old_runs clears s-stale directly from threads.db and returns s-01, s-02 for host deletion.
        let plan = plan_and_prune_old_runs(p.path(), r1, Some(10)).unwrap();
        assert_eq!(plan.stale_missing_session_ids, vec!["s-stale".to_owned()]);
        assert_eq!(
            plan.sessions_to_delete,
            vec!["s-01".to_owned(), "s-02".to_owned()]
        );
        assert!(
            plan.held_session_ids
                .contains(&("s-pinned".to_owned(), "pinned"))
        );
        assert!(
            plan.held_session_ids
                .contains(&("s-followup".to_owned(), "continued"))
        );

        // Delivery recording persists on run record.
        let delivered = record_run_delivery(
            p.path(),
            "run-hist000004",
            json!({ "status": "sent", "at": NOW }),
        )
        .unwrap();
        assert!(delivered.is_some());

        // Host-assisted delete disables r1, marks deleting (blocking updates), and requests session deletion.
        let del = dispatch::delete_routine_with_host_tz(p.path(), r1, NOW, &utc_tz()).unwrap();
        assert_eq!(del.response["pendingCleanup"], true);
        assert!(del.host_commands.iter().any(|c| matches!(
            c,
            HostCommand::DeleteSessions { routine_id, delete_routine_after: true, session_ids }
            if routine_id == r1 && !session_ids.is_empty()
        )));
        assert_eq!(
            dispatch::run_now_with_tz(p.path(), r1, NOW + 1000, &utc_tz()),
            Err("not_found")
        );

        // Finalizing delete removes routine from routines.json and all its rows from threads.db.
        let done =
            dispatch::complete_routine_delete_with_tz(p.path(), r1, NOW + 2000, &utc_tz()).unwrap();
        assert_eq!(done.notifications[0]["event"], "removed");
        assert_eq!(done.notifications[0]["routineId"], r1);
        assert_eq!(
            p.read_json("state/routines.json")["routines"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // disable_routines_for_bot disables r_bot and cancels pre-session starting run.
        let bot_run = dispatch::run_now_with_tz(p.path(), r_bot, NOW + 3000, &utc_tz()).unwrap();
        let bot_run_id = bot_run.response["run"]["id"].as_str().unwrap().to_owned();
        let dis = dispatch::disable_routines_for_bot_with_tz(
            p.path(),
            "bot-alpha",
            NOW + 4000,
            &utc_tz(),
        )
        .unwrap();
        assert!(dis.notifications.iter().any(|ev| {
            ev["event"] == "run"
                && ev["run"]["id"] == bot_run_id
                && ev["run"]["status"] == "cancelled"
        }));
        assert_eq!(
            p.read_json("state/routines.json")["routines"][0]["enabled"],
            false
        );
    }

    #[test]
    fn native_dispatch_dst_spring_gap_and_fall_overlap_never_double_fire() {
        let p = TempProfile::new("native-dst-dispatch");
        seed_native_profile(&p);
        let ny = TzResolver::from_iana("America/New_York");

        // 1. Spring-forward gap: 2027-03-14 02:00 & 02:30 both shift to 03:00 EDT (07:00Z),
        //    deduplicating to 1 occurrence (count = 1).
        let before_spring = 1_805_007_540_000i64; // 2027-03-14T06:59:00Z
        let gap_end = 1_805_007_600_000i64; // 2027-03-14T07:00:00Z
        let r_gap = "r-600000000001";
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [make_routine_entry(
                    r_gap,
                    "Gap Cron",
                    "codex",
                    json!({ "kind": "cron", "expression": "0,30 2 * * *", "timeZone": "America/New_York" }),
                    before_spring
                )]
            }),
        );
        // Clear startup gap flag first at before_spring.
        let _ = dispatch::dispatch_due_routines_with_tz(p.path(), before_spring, &ny).unwrap();
        let tick_gap = dispatch::dispatch_due_routines_with_tz(p.path(), gap_end, &ny).unwrap();
        assert_eq!(tick_gap.dispatches.len(), 1);
        assert_eq!(tick_gap.dispatches[0].count, 1);
        assert_eq!(tick_gap.dispatches[0].scheduled_for, Some(gap_end));

        // 2. Fall-back overlap: 2027-11-07 01:00 EDT (05:00Z) & repeated 01:00 EST (06:00Z).
        let before_fall = 1_825_563_540_000i64; // 2027-11-07T04:59:00Z
        let first_1am = 1_825_563_600_000i64; // 2027-11-07T05:00:00Z
        let second_1am = 1_825_567_200_000i64; // 2027-11-07T06:00:00Z
        let r_fall = "r-600000000002";
        p.write_json(
            "state/routines.json",
            &json!({
                "version": 1,
                "routines": [make_routine_entry(
                    r_fall,
                    "Fall Cron",
                    "codex",
                    json!({ "kind": "cron", "expression": "0 1 * * *", "timeZone": "America/New_York" }),
                    before_fall
                )]
            }),
        );
        let _ = dispatch::dispatch_due_routines_with_tz(p.path(), before_fall, &ny).unwrap();
        let tick_fall1 = dispatch::dispatch_due_routines_with_tz(p.path(), first_1am, &ny).unwrap();
        assert_eq!(tick_fall1.dispatches.len(), 1);
        assert_eq!(tick_fall1.dispatches[0].scheduled_for, Some(first_1am));
        let _ = dispatch::finish_run_with_tz(
            p.path(),
            &tick_fall1.dispatches[0].run_id,
            RunCompletion {
                status: "succeeded".into(),
                ..RunCompletion::default()
            },
            first_1am + MINUTE_MS,
            &ny,
        )
        .unwrap();

        // At the repeated 01:00 EST (06:00Z), it MUST NOT fire a second time!
        let tick_fall2 =
            dispatch::dispatch_due_routines_with_tz(p.path(), second_1am, &ny).unwrap();
        assert!(tick_fall2.dispatches.is_empty());
    }

    #[test]
    fn reminders_extended_lifecycle_late_alerts_opened_archive_restore_and_removal() {
        let p = TempProfile::new("rem-extended");
        let sessions = seed_sessions(&p);

        let at = NOW + 10 * MINUTE_MS;
        let _ = reminders::handle_with_tz(
            p.path(),
            &json!({
                "action": "set",
                "sessionId": "sess-1",
                "at": at,
                "note": "Check deploy"
            }),
            &sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(has_open_reminder(p.path(), "sess-1"), Ok(true));
        assert_eq!(has_open_reminder(p.path(), "sess-2"), Ok(false));

        // Fire 5 minutes late (>= REMINDER_LATE_MS) -> alert.late == true.
        let outcome =
            reminders::due_detailed_with_tz(p.path(), at + 5 * MINUTE_MS, &utc_tz()).unwrap();
        assert_eq!(outcome.fired.len(), 1);
        assert_eq!(outcome.fired[0].session_id, "sess-1");
        assert!(outcome.fired[0].late);
        assert_eq!(
            outcome.fired[0].session_title.as_deref(),
            Some("Main Session")
        );

        // mark_reminder_opened completes the due reminder with how: "opened".
        let (opened, open_evs) =
            mark_reminder_opened(p.path(), "sess-1", at + 6 * MINUTE_MS).unwrap();
        assert_eq!(opened.as_ref().unwrap()["status"], "done");
        assert_eq!(opened.as_ref().unwrap()["how"], "opened");
        assert_eq!(open_evs.len(), 1);
        assert_eq!(has_open_reminder(p.path(), "sess-1"), Ok(false));

        // Set reminder on sess-2, archive sess-2, verify hidden event, then restore after due time
        // and verify immediate fire.
        let at2 = NOW + 20 * MINUTE_MS;
        let _ = reminders::handle_with_tz(
            p.path(),
            &json!({ "action": "set", "sessionId": "sess-2", "at": at2 }),
            &sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();
        let _ = reminders::handle_with_tz(
            p.path(),
            &json!({ "action": "list" }),
            &sessions,
            NOW,
            &utc_tz(),
        )
        .unwrap();

        // Archive sess-2 on disk.
        p.write_json(
            "state/sessions.json",
            &json!({
                "version": 1,
                "sessions": [
                    { "id": "sess-1", "agentId": "codex", "acpSessionId": "acp-1", "title": "Main Session", "origin": "user" },
                    { "id": "sess-2", "agentId": "codex", "acpSessionId": "acp-2", "title": "Second Session", "origin": "user", "archivedAt": NOW + MINUTE_MS }
                ]
            }),
        );
        let hide_out = reminders::on_sessions_changed_with_tz(
            p.path(),
            Some(&["sess-2"]),
            false,
            NOW + 2 * MINUTE_MS,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(hide_out.events.len(), 1);
        assert!(hide_out.events[0].get("removedId").is_some());

        // Restore sess-2 after at2 passed -> restores AND immediately fires due!
        p.write_json(
            "state/sessions.json",
            &json!({
                "version": 1,
                "sessions": [
                    { "id": "sess-1", "agentId": "codex", "acpSessionId": "acp-1", "title": "Main Session", "origin": "user" },
                    { "id": "sess-2", "agentId": "codex", "acpSessionId": "acp-2", "title": "Second Session", "origin": "user" }
                ]
            }),
        );
        let restore_out = reminders::on_sessions_changed_with_tz(
            p.path(),
            Some(&["sess-2"]),
            false,
            at2 + 3 * MINUTE_MS,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(restore_out.fired.len(), 1);
        assert_eq!(restore_out.fired[0].session_id, "sess-2");
        assert!(restore_out.fired[0].late);

        // Removing sess-2 deletes its reminders from disk and emits removedId.
        let rem_evs = on_reminder_session_removed(p.path(), "sess-2", at2 + 4 * MINUTE_MS).unwrap();
        assert_eq!(rem_evs.len(), 1);
        assert!(rem_evs[0].get("removedId").is_some());
        assert_eq!(has_open_reminder(p.path(), "sess-2"), Ok(false));
    }

    #[test]
    fn broker_bootstraps_runs_and_hands_off_each_queued_claim_once() {
        let p = TempProfile::new("broker-routine-claim");
        p.write_json(
            "settings.json",
            &json!({
                "version":1, "onboarding":{"done":true,"step":"agents"}, "detected":["codex"]
            }),
        );
        let rows: Vec<_> = (0..=WORKING_RUNS)
            .map(|i| {
                make_routine_entry(
                    &format!("r-{i:012x}"),
                    &format!("Routine {i}"),
                    "codex",
                    json!({"kind":"every", "minutes":15, "from":NOW}),
                    NOW - MINUTE_MS,
                )
            })
            .collect();
        p.write_json("state/routines.json", &json!({"version":1,"routines":rows}));
        let before = dispatch_broker_routines(p.path(), NOW - 1).unwrap();
        assert!(before.claims.is_empty());
        assert!(!p.path().join("state/threads.db").exists());
        let tick = dispatch_broker_routines(p.path(), NOW).unwrap();
        assert_eq!(tick.claims.len(), WORKING_RUNS + 1);
        assert_eq!(tick.dispatches.len(), WORKING_RUNS);
        let db = storage::open_threads_readonly(p.path()).unwrap().unwrap();
        let active = runs_db::get_active_runs(&db).unwrap();
        assert_eq!(active.iter().filter(|r| r.status == "queued").count(), 1);
        assert_eq!(active.len(), tick.claims.len());
        for c in &tick.claims {
            assert!(
                active
                    .iter()
                    .any(|r| c.run_id == r.id && c.routine_id == r.routine_id)
            );
        }
        // Idle databases are opened as immutable snapshots by the broker.
        drop(db);
        let again = dispatch_broker_routines(p.path(), NOW + 1).unwrap();
        assert!(again.claims.is_empty());
        assert!(again.dispatches.is_empty());
        let recovery = reconcile_startup(p.path(), NOW + 2).unwrap();
        assert_eq!(recovery.interrupted_runs.len(), WORKING_RUNS + 1);
        let db = storage::open_threads_readonly(p.path()).unwrap().unwrap();
        assert!(runs_db::get_active_runs(&db).unwrap().is_empty());
        let interrupted: i64 = db
            .query_row(
                "SELECT count(*) FROM routine_runs WHERE status='interrupted'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(interrupted, tick.claims.len() as i64);
        drop(db);
        assert!(
            dispatch_broker_routines(p.path(), NOW + 3)
                .unwrap()
                .claims
                .is_empty()
        );
    }

    #[test]
    fn native_dispatch_fail_closed_before_side_effects() {
        let p = TempProfile::new("native-fail-closed");
        p.write_json(
            "settings.json",
            &json!({
                "version": 1,
                "onboarding": { "done": true, "step": "agents" },
                "detected": ["codex"]
            }),
        );
        let rid = "r-700000000001";
        let initial = json!({
            "version": 1,
            "routines": [make_routine_entry(
                rid,
                "Fail Closed",
                "codex",
                json!({ "kind": "every", "minutes": 15, "from": NOW }),
                NOW - 15 * MINUTE_MS
            )]
        });
        p.write_json("state/routines.json", &initial);

        // Corrupt / wrong-version threads.db when a run is due fails closed BEFORE mutating checkedThrough.
        p.write("state/threads.db", "not-a-sqlite-database");
        assert_eq!(
            dispatch::dispatch_due_routines_with_tz(p.path(), NOW, &utc_tz()),
            Err("request_failed")
        );
        assert_eq!(p.read_json("state/routines.json"), initial);

        // Missing threads.db (cold state) bootstraps threads.db cleanly and dispatches the due run.
        fs::remove_file(p.path().join("state/threads.db")).unwrap();
        let cold_tick = dispatch::dispatch_due_routines_with_tz(p.path(), NOW, &utc_tz()).unwrap();
        assert_eq!(cold_tick.dispatches.len(), 1);
        assert_eq!(cold_tick.dispatches[0].routine_id, rid);
        assert!(p.path().join("state/threads.db").is_file());

        // Missing threads.db on run lifecycle callbacks returns not_found (cold/missing state).
        let cold_profile = TempProfile::new("native-cold-missing");
        assert_eq!(
            dispatch::finish_run_with_tz(
                cold_profile.path(),
                "run-000000000001",
                RunCompletion {
                    status: "failed".into(),
                    ..RunCompletion::default()
                },
                NOW,
                &utc_tz()
            ),
            Err("not_found")
        );
        assert_eq!(
            dispatch::record_run_delivery(
                cold_profile.path(),
                "run-000000000001",
                json!({ "state": "sent" })
            ),
            Ok(None)
        );

        // Unnamed host timezone on answer_routine_change -> fails closed BEFORE mutating approval outcome.
        let _ = register_routine_approval(
            p.path(),
            "sess-1",
            "entry-fc",
            "run",
            Some(rid),
            "Fail Closed",
            NOW + 10 * MINUTE_MS,
        )
        .unwrap();
        assert_eq!(
            dispatch::answer_routine_change_with_tz(
                p.path(),
                "sess-1",
                "entry-fc",
                "confirm",
                NOW + MINUTE_MS,
                &plus_two_tz(),
            ),
            Err("request_failed")
        );
        // Because the previous call had zero side effects, confirming with a valid IANA zone still succeeds!
        let ok = dispatch::answer_routine_change_with_tz(
            p.path(),
            "sess-1",
            "entry-fc",
            "confirm",
            NOW + MINUTE_MS,
            &utc_tz(),
        )
        .unwrap();
        assert_eq!(ok.host_commands.len(), 1);
    }
}
