//! Live background task registry for the native GPUI broker board service.
//!
//! Bridges core runtime events (`kettu_host_core::desktop::runtime::Event`),
//! turn lifecycle transitions, ACP `agy` command/schedule observation, and
//! broker-owned background processes into `broker/board.rs::State` using only
//! `State::register_task`, `State::update_task_status`, and
//! `State::clear_session_tasks`.
//!
//! Security invariants:
//! - Never trusts persisted PIDs from disk or client requests.
//! - Never trusts raw filesystem paths from tool text or persisted state; all
//!   agy log files are confined to `<home>/.gemini/<appDataDir>/brain/<acpSessionId>/.system_generated/tasks/task-*.log`.
//! - Never kills arbitrary processes; only broker-owned `OwnedProcess` handles
//!   (backed by `WindowsJobGroup` or unreaped isolated Unix process groups) can
//!   be terminated via `TaskStopControl::CancelFlag` / `request_stop`.

#[cfg(test)]
mod tests;

use super::super::ResultOf;
use super::{OwnedTask, State, TaskLogSource, TaskStopControl};
use kettu_host_core::desktop::board::{
    self,
    live::{
        AgyEntryKind, AgyTaskRecord, LiveSessionTracker, OwnedCommandSpec, OwnedProcess,
        OwnedProcessState,
    },
};
use kettu_host_core::desktop::runtime::Event as RuntimeEvent;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const TRANSCRIPT_RECONCILE_MIN_INTERVAL_MS: u64 = 1_000;
const STOP_WAIT_BUDGET: Duration = Duration::from_millis(500);

struct ManagedOwnedTask {
    task_id: String,
    kind: String,
    title: String,
    command: String,
    daemon: bool,
    started_at: u64,
    entry_id: Option<String>,
    process: OwnedProcess,
    last_synced_bytes: u64,
    settled: bool,
}

impl ManagedOwnedTask {
    fn build_view(&self, status: &str, ended_at: Option<u64>, summary: Option<&str>) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("id".to_owned(), Value::String(self.task_id.clone()));
        obj.insert("kind".to_owned(), Value::String(self.kind.clone()));
        obj.insert("title".to_owned(), Value::String(self.title.clone()));
        if !self.command.is_empty() {
            obj.insert("command".to_owned(), Value::String(self.command.clone()));
        }
        obj.insert("status".to_owned(), Value::String(status.to_owned()));
        obj.insert("startedAt".to_owned(), Value::from(self.started_at));
        obj.insert(
            "endedAt".to_owned(),
            ended_at.map_or(Value::Null, Value::from),
        );
        obj.insert(
            "summary".to_owned(),
            summary.map_or(Value::Null, |s| Value::String(s.to_owned())),
        );
        if let Some(ref entry_id) = self.entry_id {
            obj.insert("entryId".to_owned(), Value::String(entry_id.clone()));
        }
        obj.insert(
            "stopCapability".to_owned(),
            Value::String("process_tree".to_owned()),
        );
        obj.insert("outputReadable".to_owned(), Value::Bool(true));
        if self.daemon {
            obj.insert("daemon".to_owned(), Value::Bool(true));
        }
        Value::Object(obj)
    }

    fn to_owned_task(
        &self,
        status: &str,
        ended_at: Option<u64>,
        summary: Option<&str>,
    ) -> OwnedTask {
        let snap = self.process.output_snapshot();
        OwnedTask {
            view: self.build_view(status, ended_at, summary),
            log: Some(TaskLogSource::Memory {
                text: snap.text,
                truncated: snap.truncated,
            }),
            stop: Some(TaskStopControl::CancelFlag(self.process.cancel_flag())),
        }
    }
}

#[derive(Default)]
struct SessionLiveEntry {
    tracker: LiveSessionTracker,
    owned: HashMap<String, ManagedOwnedTask>,
    registered_agy_ids: HashSet<String>,
    last_transcript_reconcile_ms: u64,
}

/// Broker-side registry managing live ACP `agy` task observation and
/// broker-owned background processes across sessions.
///
/// Designed to sit alongside `board::State` on `broker::Local` so parent hooks
/// can pass `&mut self.board` without borrow conflicts.
#[derive(Default)]
pub(in super::super) struct LiveRegistry {
    sessions: HashMap<String, SessionLiveEntry>,
    home_override: Option<PathBuf>,
}

#[allow(dead_code)]
impl LiveRegistry {
    /// Overrides the home directory used when confining agy log/transcript
    /// paths. Intended for deterministic unit tests.
    #[cfg(test)]
    pub(super) fn set_home_override(&mut self, home: PathBuf) {
        self.home_override = Some(home);
    }

    pub(super) fn resolve_home(&self) -> Option<PathBuf> {
        self.home_override.clone().or_else(std::env::home_dir)
    }

    pub(super) fn is_tracked_agy_command(&self, session_id: &str, task_id: &str) -> bool {
        self.sessions
            .get(session_id)
            .and_then(|entry| entry.tracker.inspect(task_id))
            .is_some_and(|rec| rec.entry_kind == AgyEntryKind::Command)
    }

    pub(super) fn reconcile_transcript_now(
        &mut self,
        state: &mut State,
        session_id: &str,
        now_ms: u64,
    ) -> bool {
        let Some(home_dir) = self.resolve_home() else {
            return false;
        };
        let Some(entry) = self.sessions.get_mut(session_id) else {
            return false;
        };
        entry.last_transcript_reconcile_ms = now_ms;
        let delta = entry
            .tracker
            .reconcile_transcript_completions(&home_dir, now_ms);
        if delta.board_changed || !delta.settled.is_empty() {
            sync_agy_into_state(state, session_id, entry, Some(&home_dir));
            for (task_id, status, summary) in &delta.settled {
                if entry.registered_agy_ids.contains(task_id) {
                    state.update_task_status(
                        session_id,
                        task_id,
                        status,
                        Some(now_ms),
                        summary.as_deref(),
                    );
                }
            }
            return true;
        }
        false
    }

    /// Hook called when a native turn starts (or resumes) for `session_id`.
    pub(in super::super) fn on_turn_started(
        &mut self,
        state: &mut State,
        session_id: &str,
        agent_id: &str,
        acp_session_id: Option<&str>,
        now_ms: u64,
    ) {
        let home = self.resolve_home();
        let entry = self.sessions.entry(session_id.to_owned()).or_default();
        entry.tracker.configure(agent_id, acp_session_id);
        entry.tracker.set_in_turn(true);
        sync_agy_into_state(state, session_id, entry, home.as_deref());
        let _ = now_ms;
    }

    /// Hook called on every `runtime::Event` received in `turns::Local::turn_event`.
    pub(in super::super) fn observe_runtime_event(
        &mut self,
        state: &mut State,
        session_id: &str,
        agent_id: &str,
        event: &RuntimeEvent,
        now_ms: u64,
    ) -> bool {
        let home = self.resolve_home();
        let entry = self.sessions.entry(session_id.to_owned()).or_default();
        entry.tracker.configure(agent_id, None);
        if !entry.tracker.in_turn() {
            entry.tracker.set_in_turn(true);
        }
        let delta = entry.tracker.observe_runtime_event(event, now_ms);
        if delta.board_changed || !delta.settled.is_empty() {
            sync_agy_into_state(state, session_id, entry, home.as_deref());
            for (task_id, status, summary) in &delta.settled {
                if entry.registered_agy_ids.contains(task_id) {
                    state.update_task_status(
                        session_id,
                        task_id,
                        status,
                        Some(now_ms),
                        summary.as_deref(),
                    );
                }
            }
            return true;
        }
        false
    }

    /// Hook for raw ACP `session/update` notifications (such as `session_message`,
    /// `session_message_chunk`, or full `tool_call`/`tool_call_update` payloads).
    pub(in super::super) fn observe_acp_update(
        &mut self,
        state: &mut State,
        session_id: &str,
        agent_id: &str,
        update: &Value,
        in_turn: bool,
        now_ms: u64,
    ) -> bool {
        let home = self.resolve_home();
        let entry = self.sessions.entry(session_id.to_owned()).or_default();
        entry.tracker.configure(agent_id, None);
        let delta = entry.tracker.observe_acp_update(update, in_turn, now_ms);
        if delta.board_changed || !delta.settled.is_empty() {
            sync_agy_into_state(state, session_id, entry, home.as_deref());
            for (task_id, status, summary) in &delta.settled {
                if entry.registered_agy_ids.contains(task_id) {
                    state.update_task_status(
                        session_id,
                        task_id,
                        status,
                        Some(now_ms),
                        summary.as_deref(),
                    );
                }
            }
            return true;
        }
        false
    }

    /// Hook called when a native turn settles (completes, cancels, or errors) in
    /// `turns::Local::settle_turn`.
    pub(in super::super) fn on_turn_ended(
        &mut self,
        state: &mut State,
        session_id: &str,
        aborted: bool,
        now_ms: u64,
    ) -> bool {
        let home = self.resolve_home();
        let Some(entry) = self.sessions.get_mut(session_id) else {
            return false;
        };
        let prev_ids = entry.registered_agy_ids.clone();
        let changed = entry.tracker.turn_ended(aborted, now_ms);
        sync_agy_into_state(state, session_id, entry, home.as_deref());

        // Any previously registered non-daemon agy task dropped on turn end
        // must not linger as "running" inside `board::State`.
        for old_id in prev_ids {
            if !entry.registered_agy_ids.contains(&old_id) {
                let status = if aborted { "stopped" } else { "completed" };
                state.update_task_status(session_id, &old_id, status, Some(now_ms), None);
            }
        }
        changed
    }

    /// Exposes still-running commands/monitors/schedules when entering idle wait.
    pub(in super::super) fn set_waiting(
        &mut self,
        state: &mut State,
        session_id: &str,
        waiting: bool,
        now_ms: u64,
    ) -> bool {
        let home = self.resolve_home();
        let Some(entry) = self.sessions.get_mut(session_id) else {
            return false;
        };
        let changed = entry.tracker.set_waiting(waiting, now_ms);
        if changed {
            sync_agy_into_state(state, session_id, entry, home.as_deref());
        }
        changed
    }

    /// Cancels one-shot timers whose `TimerCondition` matches a background wakeup.
    pub(in super::super) fn on_wakeup(
        &mut self,
        state: &mut State,
        session_id: &str,
        sender_id: Option<&str>,
        now_ms: u64,
    ) -> bool {
        let home = self.resolve_home();
        let Some(entry) = self.sessions.get_mut(session_id) else {
            return false;
        };
        let changed = entry.tracker.on_wakeup(now_ms, sender_id);
        if changed {
            sync_agy_into_state(state, session_id, entry, home.as_deref());
        }
        changed
    }

    /// Spawns a broker-owned background process (strictly validated, no shell,
    /// isolated via `WindowsJobGroup` / Unix `setpgid(0, 0)`) and registers it
    /// into `board::State` with live memory output and `CancelFlag` control.
    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn spawn_owned_process(
        &mut self,
        state: &mut State,
        session_id: &str,
        task_id: String,
        title: String,
        kind: &str,
        command_display: String,
        daemon: bool,
        entry_id: Option<String>,
        spec: OwnedCommandSpec,
        now_ms: u64,
        on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> ResultOf<()> {
        let clean_id = board::parse_task_id(Some(&json!(task_id)))?;
        let norm_kind = match kind {
            "shell" | "monitor" | "workflow" | "other" => kind.to_owned(),
            _ => "shell".to_owned(),
        };
        let process = OwnedProcess::spawn(&spec, on_change)?;
        let managed = ManagedOwnedTask {
            task_id: clean_id.clone(),
            kind: norm_kind,
            title,
            command: command_display,
            daemon,
            started_at: now_ms,
            entry_id,
            process,
            last_synced_bytes: 0,
            settled: false,
        };
        let owned_task = managed.to_owned_task("running", None, None);
        state.register_task(session_id, owned_task);
        let entry = self.sessions.entry(session_id.to_owned()).or_default();
        entry.owned.insert(clean_id, managed);
        Ok(())
    }

    /// Synchronizes one session's live timers, bounded transcript completions,
    /// safe agy log paths, and broker-owned process output/exit states into
    /// `board::State`. Call right before `BoardRequest::{List, Output, Stop}`.
    pub(in super::super) fn sync_session(
        &mut self,
        state: &mut State,
        session_id: &str,
        now_ms: u64,
    ) -> bool {
        let home = self.resolve_home();
        let Some(entry) = self.sessions.get_mut(session_id) else {
            return false;
        };
        sync_entry(state, session_id, entry, home.as_deref(), now_ms, true)
    }

    /// Synchronizes expired timers and broker-owned process exits across all
    /// tracked sessions (called on broker `Next::Tick`).
    pub(in super::super) fn sweep_all(&mut self, state: &mut State, now_ms: u64) -> bool {
        let home = self.resolve_home();
        let mut changed = false;
        for (session_id, entry) in &mut self.sessions {
            if sync_entry(state, session_id, entry, home.as_deref(), now_ms, false) {
                changed = true;
            }
        }
        changed
    }

    /// Stops a live broker-owned background process cleanly via its owned
    /// `WindowsJobGroup` / unreaped Unix process group and updates `board::State`.
    ///
    /// Returns `Some(Ok(()))` if this registry owned and stopped the task, or
    /// `None` if the task is not a broker-owned live process (never trusting
    /// persisted PIDs or signaling arbitrary processes).
    pub(in super::super) fn request_stop(
        &mut self,
        state: &mut State,
        session_id: &str,
        task_id: &str,
        _now_ms: u64,
    ) -> Option<ResultOf<()>> {
        let entry = self.sessions.get_mut(session_id)?;
        let managed = entry.owned.get_mut(task_id)?;
        if managed.settled {
            return Some(Err("conflict"));
        }
        if let OwnedProcessState::Exited { exit, ended_at } = managed.process.state() {
            let status = exit.status_str();
            let summary = exit.summary();
            managed.settled = true;
            managed.last_synced_bytes = managed.process.total_output_bytes();
            state.register_task(
                session_id,
                managed.to_owned_task(status, Some(ended_at), Some(&summary)),
            );
            state.update_task_status(session_id, task_id, status, Some(ended_at), Some(&summary));
            return Some(Err("conflict"));
        }
        let final_state = managed.process.stop_and_wait(STOP_WAIT_BUDGET);
        let (status, ended_at, summary) = match final_state {
            OwnedProcessState::Exited { exit, ended_at } => {
                (exit.status_str(), ended_at, exit.summary())
            }
            OwnedProcessState::Running => return Some(Err("session_busy")),
        };
        managed.settled = true;
        managed.last_synced_bytes = managed.process.total_output_bytes();
        // Refresh final captured output snapshot, then record terminal status.
        state.register_task(
            session_id,
            managed.to_owned_task(status, Some(ended_at), Some(&summary)),
        );
        state.update_task_status(session_id, task_id, status, Some(ended_at), Some(&summary));
        Some(Ok(()))
    }

    /// Returns the `ask_agent` cancel prompt for an observed scheduled task.
    pub(in super::super) fn cancel_prompt(
        &self,
        session_id: &str,
        task_id: &str,
    ) -> Option<String> {
        self.sessions
            .get(session_id)?
            .tracker
            .cancel_prompt(task_id)
    }

    /// Returns the earliest pending timer expiry deadline (epoch ms) so the
    /// broker loop can wake accurately without polling.
    pub(in super::super) fn next_deadline_ms(&self) -> Option<i64> {
        self.sessions
            .values()
            .filter_map(|entry| entry.tracker.next_deadline_ms())
            .min()
            .and_then(|ms| i64::try_from(ms).ok())
    }

    /// Stops any broker-owned processes for `session_id` and clears its tasks.
    pub(in super::super) fn clear_session(&mut self, state: &mut State, session_id: &str) {
        if let Some(mut entry) = self.sessions.remove(session_id) {
            for (_, managed) in entry.owned.drain() {
                managed.process.request_stop();
                drop(managed);
            }
        }
        state.clear_session_tasks(session_id);
    }

    /// Stops and reaps all broker-owned processes across all sessions on
    /// broker shutdown.
    pub(in super::super) fn shutdown(&mut self, state: &mut State) {
        let session_ids: Vec<String> = self.sessions.keys().cloned().collect();
        for sid in session_ids {
            self.clear_session(state, &sid);
        }
    }
}

fn sync_entry(
    state: &mut State,
    session_id: &str,
    entry: &mut SessionLiveEntry,
    home: Option<&std::path::Path>,
    now_ms: u64,
    allow_transcript_reconcile: bool,
) -> bool {
    let mut changed = false;

    // 1. Expire due one-shot agy timers.
    let expired = entry.tracker.sweep(now_ms);
    if !expired.is_empty() {
        changed = true;
        for (task_id, status, summary) in expired {
            if entry.registered_agy_ids.contains(&task_id) {
                state.update_task_status(session_id, &task_id, status, Some(now_ms), Some(summary));
            }
        }
    }

    // 2. Throttled bounded transcript reconciliation for running agy commands.
    if allow_transcript_reconcile
        && let Some(home_dir) = home
        && now_ms.saturating_sub(entry.last_transcript_reconcile_ms)
            >= TRANSCRIPT_RECONCILE_MIN_INTERVAL_MS
    {
        entry.last_transcript_reconcile_ms = now_ms;
        let delta = entry
            .tracker
            .reconcile_transcript_completions(home_dir, now_ms);
        if delta.board_changed || !delta.settled.is_empty() {
            changed = true;
            sync_agy_into_state(state, session_id, entry, Some(home_dir));
            for (task_id, status, summary) in &delta.settled {
                if entry.registered_agy_ids.contains(task_id) {
                    state.update_task_status(
                        session_id,
                        task_id,
                        status,
                        Some(now_ms),
                        summary.as_deref(),
                    );
                }
            }
        }
    }

    // 3. Refresh broker-owned process output buffers and exit transitions.
    for managed in entry.owned.values_mut() {
        let total_bytes = managed.process.total_output_bytes();
        match managed.process.state() {
            OwnedProcessState::Running => {
                if total_bytes != managed.last_synced_bytes {
                    managed.last_synced_bytes = total_bytes;
                    state.register_task(session_id, managed.to_owned_task("running", None, None));
                    changed = true;
                }
            }
            OwnedProcessState::Exited { exit, ended_at } => {
                if !managed.settled || total_bytes != managed.last_synced_bytes {
                    let status = exit.status_str();
                    let summary = exit.summary();
                    managed.settled = true;
                    managed.last_synced_bytes = total_bytes;
                    state.register_task(
                        session_id,
                        managed.to_owned_task(status, Some(ended_at), Some(&summary)),
                    );
                    state.update_task_status(
                        session_id,
                        &managed.task_id,
                        status,
                        Some(ended_at),
                        Some(&summary),
                    );
                    changed = true;
                }
            }
        }
    }

    changed
}

fn sync_agy_into_state(
    state: &mut State,
    session_id: &str,
    entry: &mut SessionLiveEntry,
    home: Option<&std::path::Path>,
) {
    let visible = entry.tracker.visible_tasks();
    let mut next_ids = HashSet::with_capacity(visible.len());
    for record in visible {
        next_ids.insert(record.id.clone());
        let owned_task = build_agy_owned_task(&entry.tracker, &record, home);
        state.register_task(session_id, owned_task);
    }
    entry.registered_agy_ids = next_ids;
}

fn build_agy_owned_task(
    tracker: &LiveSessionTracker,
    record: &AgyTaskRecord,
    home: Option<&std::path::Path>,
) -> OwnedTask {
    let log = if !record.output_readable {
        None
    } else if let Some(safe_file) = home.and_then(|h| tracker.resolve_safe_log_file(record, h)) {
        Some(TaskLogSource::File(safe_file))
    } else if !record.memory_output.is_empty() {
        Some(TaskLogSource::Memory {
            text: record.memory_output.clone(),
            truncated: record.output_truncated,
        })
    } else {
        None
    };

    // Observed ACP agy tasks are NOT owned OS child handles of the broker;
    // never fabricate a PID stop control or kill arbitrary processes.
    OwnedTask {
        view: record.to_task_view(),
        log,
        stop: None,
    }
}
