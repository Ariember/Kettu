//! Live background task tracking, ACP `agy` command/schedule observation, and
//! broker-owned process supervision for the native desktop board service.

pub mod agy;
pub mod owned;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::desktop::runtime::Event as RuntimeEvent;

pub use agy::{
    AgyCommandTracker, AgyEntryKind, AgyTaskCompletion, AgyTaskEventDelta, AgyTaskRecord,
    AgyTaskSchedule, extract_agy_task_log_path, extract_short_task_id,
    find_agy_task_completion_from_transcript, find_agy_task_log_from_transcript,
    format_schedule_duration, parse_agy_task_completions, resolve_safe_agy_log_file_for_record,
};
pub use owned::{
    DEFAULT_OWNED_OUTPUT_LIMIT, OwnedCommandSpec, OwnedOutputSnapshot, OwnedProcess,
    OwnedProcessExit, OwnedProcessState, is_windows_batch_shim_str, is_windows_device_path_str,
    validate_command_spec,
};

/// Returns `true` if `agent_id` corresponds to an Antigravity (`agy`) ACP harness.
pub fn is_acp_agy_agent(agent_id: &str) -> bool {
    let trimmed = agent_id.trim();
    trimmed == "antigravity"
        || trimmed == "agy"
        || trimmed.starts_with("antigravity:")
        || trimmed.starts_with("antigravity/")
}

/// Per-session live observer that connects core `runtime::Event` streams (and
/// optional raw ACP `session/update` frames) to safe board task projection.
#[derive(Default)]
pub struct LiveSessionTracker {
    agent_id: String,
    acp_session_id: String,
    in_turn: bool,
    agy: AgyCommandTracker,
}

impl LiveSessionTracker {
    pub fn new(agent_id: &str, acp_session_id: Option<&str>) -> Self {
        let mut tracker = Self::default();
        tracker.configure(agent_id, acp_session_id);
        tracker
    }

    pub fn configure(&mut self, agent_id: &str, acp_session_id: Option<&str>) {
        if !agent_id.trim().is_empty() {
            self.agent_id = agent_id.trim().to_owned();
        }
        if let Some(sid) = acp_session_id
            && is_valid_acp_session_id(sid)
        {
            self.acp_session_id = sid.trim().to_owned();
        }
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub fn acp_session_id(&self) -> &str {
        &self.acp_session_id
    }

    pub fn set_in_turn(&mut self, in_turn: bool) {
        self.in_turn = in_turn;
    }

    pub fn in_turn(&self) -> bool {
        self.in_turn
    }

    /// Observes a core `runtime::Event` emitted during an active native turn.
    pub fn observe_runtime_event(
        &mut self,
        event: &RuntimeEvent,
        now_ms: u64,
    ) -> AgyTaskEventDelta {
        match event {
            RuntimeEvent::Session(sid) => {
                if is_valid_acp_session_id(sid) && self.acp_session_id != sid.trim() {
                    self.acp_session_id = sid.trim().to_owned();
                    return AgyTaskEventDelta {
                        board_changed: self.agy.has_active_background(),
                        ..Default::default()
                    };
                }
                AgyTaskEventDelta::default()
            }
            RuntimeEvent::Tool {
                id,
                title,
                body,
                status,
            } => {
                if !is_acp_agy_agent(&self.agent_id) {
                    return AgyTaskEventDelta::default();
                }
                self.agy
                    .follow_runtime_tool_event(id, title, body, status, self.in_turn, now_ms)
            }
            _ => AgyTaskEventDelta::default(),
        }
    }

    /// Observes a raw ACP `session/update` frame (including `session_message`,
    /// `session_message_chunk`, `tool_call`, and `tool_call_update`).
    pub fn observe_acp_update(
        &mut self,
        update: &Value,
        in_turn: bool,
        now_ms: u64,
    ) -> AgyTaskEventDelta {
        if !is_acp_agy_agent(&self.agent_id) {
            return AgyTaskEventDelta::default();
        }
        self.agy.follow_acp_update(update, in_turn, now_ms)
    }

    pub fn set_waiting(&mut self, waiting: bool, now_ms: u64) -> bool {
        self.agy.set_waiting(waiting, now_ms)
    }

    pub fn on_wakeup(&mut self, now_ms: u64, sender_id: Option<&str>) -> bool {
        self.agy.on_wakeup(now_ms, sender_id)
    }

    pub fn on_sender_event(&mut self, sender_id: &str, now_ms: u64) -> bool {
        self.agy.on_sender_event(sender_id, now_ms)
    }

    pub fn sweep(&mut self, now_ms: u64) -> Vec<(String, &'static str, &'static str)> {
        self.agy.sweep(now_ms)
    }

    pub fn turn_ended(&mut self, aborted: bool, now_ms: u64) -> bool {
        self.in_turn = false;
        self.agy.turn_ended(aborted, now_ms)
    }

    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.agy.next_deadline_ms()
    }

    pub fn visible_tasks(&self) -> Vec<AgyTaskRecord> {
        self.agy.visible_tasks()
    }

    pub fn inspect(&self, tool_call_id: &str) -> Option<AgyTaskRecord> {
        self.agy.inspect(tool_call_id)
    }

    pub fn mark_ended(
        &mut self,
        tool_call_id: &str,
        status: &'static str,
        summary: Option<&str>,
        now_ms: u64,
    ) -> bool {
        self.agy.mark_ended(tool_call_id, status, summary, now_ms)
    }

    pub fn mark_all_stopped(&mut self, summary: &str, now_ms: u64) -> bool {
        self.agy.mark_all_stopped(summary, now_ms)
    }

    pub fn cancel_prompt(&self, tool_call_id: &str) -> Option<String> {
        self.agy.cancel_prompt(tool_call_id)
    }

    pub fn resolve_safe_log_file(&self, record: &AgyTaskRecord, home: &Path) -> Option<PathBuf> {
        resolve_safe_agy_log_file_for_record(record, &self.acp_session_id, home)
    }

    pub fn reconcile_transcript_completions(
        &mut self,
        home: &Path,
        now_ms: u64,
    ) -> AgyTaskEventDelta {
        if !is_acp_agy_agent(&self.agent_id) || self.acp_session_id.is_empty() {
            return AgyTaskEventDelta::default();
        }
        self.agy
            .reconcile_transcript_completions(&self.acp_session_id, home, now_ms)
    }
}

fn is_valid_acp_session_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 160
        && !matches!(trimmed, "." | "..")
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}
