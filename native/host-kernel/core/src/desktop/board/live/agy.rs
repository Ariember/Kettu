//! ACP Antigravity (`agy`) background command, monitor, and schedule observer.
//!
//! Ports the core tracking logic from `src/agent-host/acp/agy-commands.ts` and
//! `src/agent-host/acp/agy-task-log.ts` so the native Rust desktop broker can
//! observe live background commands, timeout monitors, one-shot timers, cron
//! jobs, `manage_task` reconciliations, and bounded transcript completions
//! without trusting raw paths or persisted PIDs.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::desktop::board::{
    self, agy_task_log_file_from_task_id, is_symlink_or_reparse, resolve_safe_agy_task_log_file,
};
use crate::desktop::schedules::time_calc::{ParsedSchedule, TzResolver, next_run_after};

/// Maximum characters kept for a schedule prompt used as a task title.
const SCHEDULE_TITLE_LIMIT: usize = 80;

/// Registration window (ms) in which an immediate `completed` on `schedule`
/// indicates the timer/cron was armed rather than finished.
const SCHEDULE_REGISTER_WINDOW_MS: u64 = 2_000;

/// Maximum tracked tasks retained per session.
const MAX_TRACKED_TASKS: usize = board::MAX_TASKS;

/// Maximum concurrent in-flight `manage_task` calls tracked per session.
const MAX_MANAGE_CALLS: usize = 128;

/// Maximum recent `session_message` buffers and unmatched completions retained.
const SESSION_MESSAGE_BUFFER_LIMIT: usize = 64;
const SESSION_MESSAGE_CHAR_LIMIT: usize = 4_096;

/// Bounded per-command in-memory output tail captured from runtime tool events
/// when no local agy log file is available yet.
const MAX_CAPTURED_OUTPUT_BYTES: usize = 64 * 1024;

/// Maximum trailing bytes scanned in `transcript.jsonl` during synchronous
/// broker reconciliation.
const TRANSCRIPT_SCAN_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Allowed clock window (ms) when matching a command against transcript entries.
const MATCH_BEFORE_MS: i64 = 5 * 60 * 1_000;
const MATCH_AFTER_MS: i64 = 30 * 60 * 1_000;

const AGY_APP_DATA_DIRS: &[&str] = &["antigravity-cli", "antigravity"];
const DEFAULT_AGY_APP_DATA_DIR: &str = "antigravity-cli";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgyEntryKind {
    Command,
    Schedule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyTaskSchedule {
    pub mode: String,
    pub fire_at: Option<u64>,
    pub duration_seconds: Option<u64>,
    pub cron: Option<String>,
    pub recurring: Option<bool>,
    pub daemon: bool,
    pub max_iterations: Option<u64>,
    pub condition: Option<String>,
}

impl AgyTaskSchedule {
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("mode".to_owned(), Value::String(self.mode.clone()));
        if let Some(fire_at) = self.fire_at {
            obj.insert("fireAt".to_owned(), Value::from(fire_at));
        }
        if let Some(duration) = self.duration_seconds {
            obj.insert("durationSeconds".to_owned(), Value::from(duration));
        }
        if let Some(ref cron) = self.cron {
            obj.insert("cron".to_owned(), Value::String(cron.clone()));
        }
        if let Some(recurring) = self.recurring {
            obj.insert("recurring".to_owned(), Value::Bool(recurring));
        }
        if self.daemon {
            obj.insert("daemon".to_owned(), Value::Bool(true));
        }
        if let Some(max_iter) = self.max_iterations {
            obj.insert("maxIterations".to_owned(), Value::from(max_iter));
        }
        if let Some(ref cond) = self.condition {
            obj.insert("condition".to_owned(), Value::String(cond.clone()));
        }
        Value::Object(obj)
    }
}

/// Snapshot of a tracked ACP agy background task ready for board projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyTaskRecord {
    pub id: String,
    pub entry_kind: AgyEntryKind,
    pub kind: String,
    pub title: String,
    pub command: String,
    pub daemon: bool,
    pub status: String,
    pub started_at: u64,
    pub ended_at: Option<u64>,
    pub summary: Option<String>,
    pub entry_id: String,
    pub stop_capability: &'static str,
    pub output_readable: bool,
    pub schedule: Option<AgyTaskSchedule>,
    pub task_id: Option<String>,
    /// Candidate path observed from ACP text; never trusted raw without
    /// session confinement through `resolve_safe_agy_log_file_for_record`.
    pub candidate_log_path: Option<PathBuf>,
    pub memory_output: String,
    pub output_truncated: bool,
}

impl AgyTaskRecord {
    /// Converts this record into a `BackgroundTaskView`-compatible JSON value.
    /// Never exposes raw filesystem log paths or OS PIDs.
    pub fn to_task_view(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".to_owned(), Value::String(self.id.clone()));
        obj.insert("kind".to_owned(), Value::String(self.kind.clone()));
        obj.insert("title".to_owned(), Value::String(self.title.clone()));
        if !self.command.is_empty() {
            obj.insert("command".to_owned(), Value::String(self.command.clone()));
        }
        obj.insert("status".to_owned(), Value::String(self.status.clone()));
        obj.insert("startedAt".to_owned(), Value::from(self.started_at));
        obj.insert(
            "endedAt".to_owned(),
            self.ended_at.map_or(Value::Null, Value::from),
        );
        obj.insert(
            "summary".to_owned(),
            self.summary
                .as_ref()
                .map_or(Value::Null, |s| Value::String(s.clone())),
        );
        obj.insert("entryId".to_owned(), Value::String(self.entry_id.clone()));
        obj.insert(
            "stopCapability".to_owned(),
            Value::String(self.stop_capability.to_owned()),
        );
        obj.insert(
            "outputReadable".to_owned(),
            Value::Bool(self.output_readable),
        );
        if self.daemon {
            obj.insert("daemon".to_owned(), Value::Bool(true));
        }
        if let Some(ref sched) = self.schedule {
            obj.insert("schedule".to_owned(), sched.to_json());
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyTaskCompletion {
    pub task_id: String,
    pub status: &'static str,
    pub summary: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgyTaskEventDelta {
    pub board_changed: bool,
    pub settled: Vec<(String, &'static str, Option<String>)>,
    pub unmatched_completion: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolCallStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

impl ToolCallStatus {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Some(Self::Pending),
            "in_progress" | "paused" | "running" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            "failed" | "cancelled" | "canceled" => Some(Self::Failed),
            _ => None,
        }
    }

    fn to_task_status(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Pending | Self::InProgress => "running",
        }
    }
}

#[derive(Clone, Debug)]
struct TrackedTask {
    tool_call_id: String,
    entry_kind: AgyEntryKind,
    kind: &'static str,
    title: String,
    command: String,
    daemon: bool,
    status: &'static str,
    call: ToolCallStatus,
    started_at: u64,
    ended_at: Option<u64>,
    summary: Option<String>,
    carried: bool,
    shown_in_wait: bool,
    backgrounded: bool,
    schedule: Option<AgyTaskSchedule>,
    task_id: Option<String>,
    candidate_log_path: Option<PathBuf>,
    completion_message_id: Option<String>,
    memory_output: String,
    output_truncated: bool,
}

impl TrackedTask {
    fn is_visible(&self) -> bool {
        self.carried
            || self.shown_in_wait
            || self.backgrounded
            || (self.entry_kind == AgyEntryKind::Schedule && self.status == "running")
    }

    fn is_actively_running(&self) -> bool {
        if self.status != "running" {
            return false;
        }
        match self.entry_kind {
            AgyEntryKind::Schedule => true,
            AgyEntryKind::Command => self.call == ToolCallStatus::InProgress || self.backgrounded,
        }
    }

    fn to_record(&self) -> AgyTaskRecord {
        AgyTaskRecord {
            id: self.tool_call_id.clone(),
            entry_kind: self.entry_kind,
            kind: self.kind.to_owned(),
            title: self.title.clone(),
            command: self.command.clone(),
            daemon: self.daemon,
            status: self.status.to_owned(),
            started_at: self.started_at,
            ended_at: self.ended_at,
            summary: self.summary.clone(),
            entry_id: format!("t:{}", self.tool_call_id),
            stop_capability: match self.entry_kind {
                AgyEntryKind::Command => "process_tree",
                AgyEntryKind::Schedule => "ask_agent",
            },
            output_readable: self.entry_kind == AgyEntryKind::Command,
            schedule: self.schedule.clone(),
            task_id: self.task_id.clone(),
            candidate_log_path: self.candidate_log_path.clone(),
            memory_output: self.memory_output.clone(),
            output_truncated: self.output_truncated,
        }
    }

    fn capture_output(&mut self, text: &str) {
        if self.entry_kind != AgyEntryKind::Command {
            return;
        }
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        // Skip raw JSON argument echoes emitted on the initial tool_call before output arrives.
        if trimmed.starts_with('{')
            && serde_json::from_str::<Value>(trimmed)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .is_some_and(|obj| obj.contains_key("CommandLine"))
        {
            return;
        }
        if text.len() <= MAX_CAPTURED_OUTPUT_BYTES {
            self.memory_output = text.to_owned();
        } else {
            let mut start = text.len() - MAX_CAPTURED_OUTPUT_BYTES;
            while start < text.len() && !text.is_char_boundary(start) {
                start += 1;
            }
            self.memory_output = text[start..].to_owned();
            self.output_truncated = true;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManageAction {
    List,
    Status,
    Kill,
    SendInput,
}

#[derive(Clone, Debug)]
struct ManageTaskCall {
    action: ManageAction,
    task_id: Option<String>,
}

#[derive(Clone, Debug)]
struct PendingCompletion {
    completion: AgyTaskCompletion,
    at: u64,
    message_id: String,
}

#[derive(Clone, Debug)]
struct ListedAgyTask {
    task_id: String,
    tool_name: Option<String>,
    tool_summary: Option<String>,
    description: Option<String>,
}

struct ParsedCommand {
    line: String,
    title: String,
    daemon: bool,
    notify_timeout_seconds: Option<f64>,
}

struct ParsedAgySchedule {
    title: String,
    command: String,
    daemon: bool,
    schedule: AgyTaskSchedule,
}

/// Tracks one session's ACP `agy` background commands, monitors, and schedules.
#[derive(Default)]
pub struct AgyCommandTracker {
    calls: HashMap<String, TrackedTask>,
    call_order: VecDeque<String>,
    manage_calls: HashMap<String, ManageTaskCall>,
    message_buffers: HashMap<String, String>,
    message_order: VecDeque<String>,
    pending_completions: HashMap<String, PendingCompletion>,
    pending_order: VecDeque<String>,
    waiting: bool,
}

impl AgyCommandTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Observes a core `runtime::Event::Tool` emitted by the native ACP driver.
    pub fn follow_runtime_tool_event(
        &mut self,
        tool_call_id: &str,
        title: &str,
        body: &str,
        status: &str,
        in_turn: bool,
        now_ms: u64,
    ) -> AgyTaskEventDelta {
        let parsed_body_json = body
            .trim_start()
            .starts_with('{')
            .then(|| serde_json::from_str::<Value>(body).ok())
            .flatten();
        let raw_input = parsed_body_json.as_ref().and_then(|val| {
            let obj = val.as_object()?;
            if obj.contains_key("CommandLine")
                || obj.contains_key("DurationSeconds")
                || obj.contains_key("CronExpression")
                || obj.contains_key("Action")
                || obj.contains_key("action")
            {
                Some(val)
            } else {
                None
            }
        });
        let raw_output = if raw_input.is_some() {
            None
        } else {
            parsed_body_json.as_ref()
        };
        let call_status = ToolCallStatus::parse(status);
        self.follow_fields(
            tool_call_id,
            None,
            Some(title),
            raw_input,
            raw_output,
            body,
            call_status,
            in_turn,
            now_ms,
        )
    }

    /// Observes a raw ACP `session/update` JSON object (`tool_call`,
    /// `tool_call_update`, `session_message`, or `session_message_chunk`).
    pub fn follow_acp_update(
        &mut self,
        update: &Value,
        in_turn: bool,
        now_ms: u64,
    ) -> AgyTaskEventDelta {
        let Some(obj) = update.as_object() else {
            return AgyTaskEventDelta::default();
        };
        let kind = obj.get("sessionUpdate").and_then(Value::as_str);
        match kind {
            Some("session_message") => {
                let Some(message_id) = obj.get("messageId").and_then(Value::as_str) else {
                    return AgyTaskEventDelta::default();
                };
                let sender = obj.get("senderSessionId").and_then(Value::as_str);
                let text = extract_content_blocks_text(obj.get("content"));
                self.follow_session_message(message_id, sender, &text, false, now_ms)
            }
            Some("session_message_chunk") => {
                let Some(message_id) = obj.get("messageId").and_then(Value::as_str) else {
                    return AgyTaskEventDelta::default();
                };
                let text = obj
                    .get("content")
                    .and_then(Value::as_object)
                    .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
                    .and_then(|c| c.get("text").and_then(Value::as_str))
                    .unwrap_or("");
                self.follow_session_message(message_id, None, text, true, now_ms)
            }
            Some("tool_call" | "tool_call_update") | None => {
                let Some(tool_call_id) = obj
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    return AgyTaskEventDelta::default();
                };
                let name = obj.get("name").and_then(Value::as_str);
                let title = obj.get("title").and_then(Value::as_str);
                let raw_input = obj.get("rawInput").or_else(|| obj.get("args"));
                let raw_output = obj.get("rawOutput");
                let text = collect_acp_update_texts(obj);
                let call_status = obj
                    .get("status")
                    .and_then(Value::as_str)
                    .and_then(ToolCallStatus::parse);
                self.follow_fields(
                    tool_call_id,
                    name,
                    title,
                    raw_input,
                    raw_output,
                    &text,
                    call_status,
                    in_turn,
                    now_ms,
                )
            }
            _ => AgyTaskEventDelta::default(),
        }
    }

    /// Follows `session_message` and `session_message_chunk` notifications from
    /// agy so `<SYSTEM_MESSAGE>` task completions settle immediately.
    pub fn follow_session_message(
        &mut self,
        message_id: &str,
        sender_session_id: Option<&str>,
        text: &str,
        is_chunk: bool,
        now_ms: u64,
    ) -> AgyTaskEventDelta {
        let prev_scheduled = self.scheduled_count();
        let mut delta = AgyTaskEventDelta::default();

        if !is_chunk {
            if let Some(sender) = sender_session_id
                && self.on_sender_event(sender, now_ms)
            {
                delta.board_changed = true;
            }
            if !text.is_empty() || !self.message_buffers.contains_key(message_id) {
                self.set_message_buffer(message_id, text);
            }
        } else if !text.is_empty() {
            let existing = self
                .message_buffers
                .get(message_id)
                .cloned()
                .unwrap_or_default();
            if existing.len() < SESSION_MESSAGE_CHAR_LIMIT {
                let mut combined = existing;
                combined.push_str(text);
                self.set_message_buffer(message_id, &combined);
            }
        }

        let full_text = self
            .message_buffers
            .get(message_id)
            .cloned()
            .unwrap_or_default();
        let completions = parse_agy_task_completions(&full_text);
        for item in completions {
            let Some(target_key) = self.find_key_by_task_id(&item.task_id) else {
                self.remember_pending_completion(item, now_ms, message_id);
                if self.has_unidentified_running_command() {
                    delta.unmatched_completion = true;
                }
                continue;
            };
            let Some(target) = self.calls.get_mut(&target_key) else {
                continue;
            };
            if target.status == "running" {
                let was_visible = target.is_visible();
                let is_schedule = target.entry_kind == AgyEntryKind::Schedule;
                target.status = item.status;
                target.ended_at = Some(now_ms);
                if item.summary.is_some() {
                    target.summary = item.summary.clone();
                }
                target.completion_message_id = Some(message_id.to_owned());
                delta.settled.push((
                    target.tool_call_id.clone(),
                    item.status,
                    target.summary.clone(),
                ));
                if was_visible || is_schedule {
                    delta.board_changed = true;
                }
            } else if target.completion_message_id.as_deref() == Some(message_id)
                && (target.status != item.status
                    || (item.summary.is_some() && target.summary != item.summary))
            {
                target.status = item.status;
                if item.summary.is_some() {
                    target.summary = item.summary.clone();
                }
                delta.settled.push((
                    target.tool_call_id.clone(),
                    item.status,
                    target.summary.clone(),
                ));
                if target.is_visible() || target.entry_kind == AgyEntryKind::Schedule {
                    delta.board_changed = true;
                }
            }
        }

        if self.scheduled_count() != prev_scheduled {
            delta.board_changed = true;
        }
        delta
    }

    #[allow(clippy::too_many_arguments)]
    fn follow_fields(
        &mut self,
        tool_call_id: &str,
        name: Option<&str>,
        title: Option<&str>,
        raw_input: Option<&Value>,
        raw_output: Option<&Value>,
        text: &str,
        call_status: Option<ToolCallStatus>,
        in_turn: bool,
        now_ms: u64,
    ) -> AgyTaskEventDelta {
        let prev_scheduled = self.scheduled_count();
        let mut delta = AgyTaskEventDelta::default();

        if let Some(managed) = self.follow_manage_task(
            tool_call_id,
            name,
            title,
            raw_input,
            raw_output,
            text,
            call_status,
            now_ms,
        ) {
            delta.board_changed = managed.board_changed || self.scheduled_count() != prev_scheduled;
            delta.settled = managed.settled;
            return delta;
        }

        let mut created = false;
        if !self.calls.contains_key(tool_call_id) {
            if !in_turn {
                return delta;
            }
            if let Some(parsed) = parse_schedule(name, title, raw_input, now_ms) {
                self.insert_tracked_task(TrackedTask {
                    tool_call_id: tool_call_id.to_owned(),
                    entry_kind: AgyEntryKind::Schedule,
                    kind: "monitor",
                    title: parsed.title,
                    command: parsed.command,
                    daemon: parsed.daemon,
                    status: "running",
                    call: ToolCallStatus::Pending,
                    started_at: now_ms,
                    ended_at: None,
                    summary: None,
                    carried: false,
                    shown_in_wait: self.waiting,
                    backgrounded: false,
                    schedule: Some(parsed.schedule),
                    task_id: None,
                    candidate_log_path: None,
                    completion_message_id: None,
                    memory_output: String::new(),
                    output_truncated: false,
                });
                created = true;
            } else if let Some(parsed) = parse_command(raw_input) {
                let is_monitor = parsed.notify_timeout_seconds.is_some();
                let schedule = parsed.notify_timeout_seconds.map(|secs| AgyTaskSchedule {
                    mode: "timeout".to_owned(),
                    fire_at: Some(now_ms.saturating_add((secs * 1_000.0).round() as u64)),
                    duration_seconds: Some(secs.round() as u64),
                    cron: None,
                    recurring: None,
                    daemon: parsed.daemon,
                    max_iterations: None,
                    condition: None,
                });
                self.insert_tracked_task(TrackedTask {
                    tool_call_id: tool_call_id.to_owned(),
                    entry_kind: AgyEntryKind::Command,
                    kind: if is_monitor { "monitor" } else { "shell" },
                    title: parsed.title,
                    command: parsed.line,
                    daemon: parsed.daemon,
                    status: "running",
                    call: ToolCallStatus::Pending,
                    started_at: now_ms,
                    ended_at: None,
                    summary: None,
                    carried: false,
                    shown_in_wait: self.waiting,
                    backgrounded: parsed.daemon,
                    schedule,
                    task_id: None,
                    candidate_log_path: None,
                    completion_message_id: None,
                    memory_output: String::new(),
                    output_truncated: false,
                });
                created = true;
            } else {
                return delta;
            }
        }

        let mut daemon_updated = false;
        let mut identity_updated = false;
        let mut background_promoted = false;
        let mut output_updated = false;

        let was_visible = self
            .calls
            .get(tool_call_id)
            .is_some_and(TrackedTask::is_visible);

        if let Some(known) = self.calls.get_mut(tool_call_id) {
            if !created
                && known.entry_kind == AgyEntryKind::Command
                && !known.daemon
                && let Some(parsed) = parse_command(raw_input)
                && parsed.daemon
            {
                known.daemon = true;
                known.backgrounded = true;
                daemon_updated = true;
                background_promoted = true;
            }

            if known.task_id.is_none()
                && let Some(extracted) = extract_task_id(raw_output, text)
            {
                known.task_id = Some(extracted);
                identity_updated = true;
                if known.entry_kind == AgyEntryKind::Command {
                    known.backgrounded = true;
                    background_promoted = true;
                }
            }

            if known.candidate_log_path.is_none()
                && let Some(extracted_log) = extract_agy_task_log_path(text)
            {
                known.candidate_log_path = Some(extracted_log);
                identity_updated = true;
                if known.entry_kind == AgyEntryKind::Command {
                    known.backgrounded = true;
                    background_promoted = true;
                }
            }

            if known.entry_kind == AgyEntryKind::Command
                && !known.backgrounded
                && bg_running_re().is_match(text)
            {
                known.backgrounded = true;
                background_promoted = true;
            }

            if known.entry_kind == AgyEntryKind::Command && !text.is_empty() {
                let prev_len = known.memory_output.len();
                let prev_trunc = known.output_truncated;
                known.capture_output(text);
                if known.memory_output.len() != prev_len || known.output_truncated != prev_trunc {
                    output_updated = true;
                }
            }
        }

        let settled_from_pending = if identity_updated {
            self.apply_pending_completion(tool_call_id)
        } else {
            None
        };
        if let Some((status_str, summary)) = settled_from_pending {
            delta
                .settled
                .push((tool_call_id.to_owned(), status_str, summary));
            if was_visible
                || self
                    .calls
                    .get(tool_call_id)
                    .is_some_and(TrackedTask::is_visible)
            {
                delta.board_changed = true;
            }
        }

        let Some(status) = call_status else {
            if (daemon_updated || background_promoted || output_updated)
                && (was_visible
                    || self
                        .calls
                        .get(tool_call_id)
                        .is_some_and(TrackedTask::is_visible))
            {
                delta.board_changed = true;
            }
            if self.scheduled_count() != prev_scheduled {
                delta.board_changed = true;
            }
            return delta;
        };

        let Some(known) = self.calls.get_mut(tool_call_id) else {
            return delta;
        };
        let status_changed = status != known.call || created;
        if !status_changed {
            if (daemon_updated || background_promoted || output_updated)
                && (was_visible || known.is_visible())
            {
                delta.board_changed = true;
            }
            if self.scheduled_count() != prev_scheduled {
                delta.board_changed = true;
            }
            return delta;
        }

        if known.entry_kind == AgyEntryKind::Schedule {
            let changed =
                update_schedule_status(known, status, text, now_ms, self.waiting, was_visible);
            if known.status != "running" {
                delta.settled.push((
                    known.tool_call_id.clone(),
                    known.status,
                    known.summary.clone(),
                ));
            }
            delta.board_changed |= changed || self.scheduled_count() != prev_scheduled;
            return delta;
        }

        let ended = matches!(status, ToolCallStatus::Completed | ToolCallStatus::Failed);
        if status == ToolCallStatus::InProgress && known.call == ToolCallStatus::Pending {
            known.started_at = now_ms;
            if let Some(ref mut sched) = known.schedule
                && sched.mode == "timeout"
                && let Some(dur) = sched.duration_seconds
            {
                sched.fire_at = Some(now_ms.saturating_add(dur.saturating_mul(1_000)));
            }
        }
        known.call = status;
        if self.waiting && status == ToolCallStatus::InProgress && known.status == "running" {
            known.shown_in_wait = true;
        }
        if ended {
            let is_background_handoff = status == ToolCallStatus::Completed
                && (bg_running_re().is_match(text)
                    || (known.daemon && command_ending_summary(text).is_none()));
            if is_background_handoff {
                known.backgrounded = true;
                known.status = "running";
            } else {
                let next_status = status.to_task_status();
                known.status = next_status;
                known.ended_at = Some(now_ms);
                if let Some(ending) = command_ending_summary(text) {
                    known.summary = Some(ending);
                }
                delta.settled.push((
                    known.tool_call_id.clone(),
                    next_status,
                    known.summary.clone(),
                ));
            }
        } else if known.status == "running" {
            known.status = "running";
        }
        if known.is_visible() || was_visible || self.scheduled_count() != prev_scheduled {
            delta.board_changed = true;
        }
        delta
    }

    #[allow(clippy::too_many_arguments)]
    fn follow_manage_task(
        &mut self,
        tool_call_id: &str,
        name: Option<&str>,
        title: Option<&str>,
        raw_input: Option<&Value>,
        raw_output: Option<&Value>,
        text: &str,
        call_status: Option<ToolCallStatus>,
        now_ms: u64,
    ) -> Option<AgyTaskEventDelta> {
        let mut call = self.manage_calls.get(tool_call_id).cloned();
        if let Some(parsed) = parse_manage_task(name, title, raw_input) {
            let merged = ManageTaskCall {
                action: parsed.action,
                task_id: parsed
                    .task_id
                    .or_else(|| call.as_ref().and_then(|c| c.task_id.clone())),
            };
            if self.manage_calls.len() < MAX_MANAGE_CALLS
                || self.manage_calls.contains_key(tool_call_id)
            {
                self.manage_calls
                    .insert(tool_call_id.to_owned(), merged.clone());
            }
            call = Some(merged);
        }
        let call = call?;

        let status = call_status?;
        if !matches!(status, ToolCallStatus::Completed | ToolCallStatus::Failed) {
            return Some(AgyTaskEventDelta::default());
        }
        self.manage_calls.remove(tool_call_id);
        if status == ToolCallStatus::Failed {
            return Some(AgyTaskEventDelta::default());
        }

        let mut delta = AgyTaskEventDelta::default();
        match call.action {
            ManageAction::Kill => {
                let target_id = call.task_id.or_else(|| extract_task_id(raw_output, text));
                let target_key = target_id
                    .as_deref()
                    .and_then(|id| self.find_key_by_task_id(id))
                    .or_else(|| self.single_running_task_key());
                if let Some(key) = target_key
                    && let Some(target) = self.calls.get_mut(&key)
                    && target.status == "running"
                {
                    let was_visible = target.is_visible();
                    let is_sched = target.entry_kind == AgyEntryKind::Schedule;
                    target.status = "stopped";
                    target.ended_at = Some(now_ms);
                    target.summary = Some("Cancelled".to_owned());
                    delta.settled.push((
                        target.tool_call_id.clone(),
                        "stopped",
                        target.summary.clone(),
                    ));
                    delta.board_changed = was_visible || is_sched;
                }
            }
            ManageAction::List => {
                if no_bg_tasks_re().is_match(text) {
                    for task in self.calls.values_mut() {
                        if task.status != "running" {
                            continue;
                        }
                        task.status = "completed";
                        task.ended_at = Some(now_ms);
                        delta.settled.push((
                            task.tool_call_id.clone(),
                            "completed",
                            task.summary.clone(),
                        ));
                    }
                    delta.board_changed = true;
                    return Some(delta);
                }
                if lookup_error_re().is_match(text) {
                    return Some(delta);
                }
                let Some(listed) = parse_listed_tasks(text) else {
                    return Some(delta);
                };
                if listed.is_empty() {
                    for task in self.calls.values_mut() {
                        if task.status != "running" {
                            continue;
                        }
                        task.status = "completed";
                        task.ended_at = Some(now_ms);
                        delta.settled.push((
                            task.tool_call_id.clone(),
                            "completed",
                            task.summary.clone(),
                        ));
                    }
                    delta.board_changed = true;
                    return Some(delta);
                }
                delta = self.reconcile_listed_tasks(&listed, now_ms);
            }
            ManageAction::Status => {
                if let Some(ref tid) = call.task_id
                    && let Some(key) = self.find_key_by_task_id(tid)
                    && let Some(target) = self.calls.get_mut(&key)
                    && target.status == "running"
                    && ended_text_re().is_match(text)
                {
                    let was_visible = target.is_visible();
                    let is_sched = target.entry_kind == AgyEntryKind::Schedule;
                    let next_status = if cancelled_word_re().is_match(text) {
                        "stopped"
                    } else {
                        "completed"
                    };
                    target.status = next_status;
                    target.ended_at = Some(now_ms);
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        target.summary = Some(one_line(trimmed, 160));
                    }
                    delta.settled.push((
                        target.tool_call_id.clone(),
                        next_status,
                        target.summary.clone(),
                    ));
                    delta.board_changed = was_visible || is_sched;
                }
            }
            ManageAction::SendInput => {}
        }
        Some(delta)
    }

    fn reconcile_listed_tasks(
        &mut self,
        listed: &[ListedAgyTask],
        now_ms: u64,
    ) -> AgyTaskEventDelta {
        let mut live_ids = HashSet::new();
        let mut live_short_ids = HashSet::new();
        for item in listed {
            live_ids.insert(item.task_id.clone());
            live_short_ids.insert(short_task_id(&item.task_id).to_owned());
            self.bind_listed_task_id(item);
        }
        let has_any_schedule_tool = listed
            .iter()
            .any(|item| item.tool_name.as_deref() == Some("schedule"));
        let all_named = listed.iter().all(|item| item.tool_name.is_some());

        let mut delta = AgyTaskEventDelta::default();
        for task in self.calls.values_mut() {
            if task.status != "running" {
                continue;
            }
            if let Some(ref tid) = task.task_id {
                if live_ids.contains(tid) || live_short_ids.contains(short_task_id(tid)) {
                    continue;
                }
            } else if task.entry_kind == AgyEntryKind::Schedule
                && all_named
                && !has_any_schedule_tool
            {
                // Authoritative non-empty list with explicit tool names contains no schedules.
            } else {
                continue;
            }
            let was_visible = task.is_visible();
            let is_sched = task.entry_kind == AgyEntryKind::Schedule;
            task.status = "completed";
            task.ended_at = Some(now_ms);
            delta
                .settled
                .push((task.tool_call_id.clone(), "completed", task.summary.clone()));
            if was_visible || is_sched {
                delta.board_changed = true;
            }
        }
        delta
    }

    fn bind_listed_task_id(&mut self, item: &ListedAgyTask) {
        if self.find_key_by_task_id(&item.task_id).is_some() {
            return;
        }
        let mut matched: Vec<String> = Vec::new();
        for (key, task) in &self.calls {
            if task.status != "running" || task.task_id.is_some() {
                continue;
            }
            if item.tool_name.as_deref() == Some("schedule")
                && task.entry_kind != AgyEntryKind::Schedule
            {
                continue;
            }
            if item.tool_name.as_deref() == Some("run_command")
                && task.entry_kind != AgyEntryKind::Command
            {
                continue;
            }
            let cron_match = item.description.as_deref().is_some_and(|desc| {
                task.schedule
                    .as_ref()
                    .and_then(|s| s.cron.as_deref())
                    .is_some_and(|cron| desc.contains(cron))
            });
            let cmd_match = item
                .description
                .as_deref()
                .is_some_and(|desc| !task.command.is_empty() && desc.contains(&task.command));
            let title_match = item
                .tool_summary
                .as_deref()
                .is_some_and(|sum| sum == task.title);
            if cron_match || cmd_match || title_match {
                matched.push(key.clone());
            }
        }
        if matched.len() == 1
            && let Some(task) = self.calls.get_mut(&matched[0])
        {
            task.task_id = Some(item.task_id.clone());
        }
    }

    /// Exposes still-running commands, monitors, and schedules when the turn
    /// enters idle background wait.
    pub fn set_waiting(&mut self, waiting: bool, now_ms: u64) -> bool {
        self.waiting = waiting;
        if !waiting {
            return false;
        }
        let mut changed = !self.sweep(now_ms).is_empty();
        for task in self.calls.values_mut() {
            if task.carried || task.shown_in_wait {
                continue;
            }
            if task.is_actively_running() {
                task.shown_in_wait = true;
                changed = true;
            }
        }
        changed
    }

    /// Clears expired one-shot timers and cancels timers whose `TimerCondition`
    /// matches a background wakeup.
    pub fn on_wakeup(&mut self, now_ms: u64, sender_id: Option<&str>) -> bool {
        let mut changed = !self.sweep(now_ms).is_empty();
        for task in self.calls.values_mut() {
            if task.status != "running" {
                continue;
            }
            let Some(ref sched) = task.schedule else {
                continue;
            };
            if sched.mode != "timer" {
                continue;
            }
            let Some(ref condition) = sched.condition else {
                continue;
            };
            if condition == "never" {
                continue;
            }
            if condition == "any" || sender_id.is_some_and(|s| s == condition) {
                task.status = "stopped";
                task.ended_at = Some(now_ms);
                task.summary = Some("Cancelled by wakeup".to_owned());
                changed = true;
            }
        }
        changed
    }

    /// Cancels one-shot timers waiting on `sender_id` (or `"any"`).
    pub fn on_sender_event(&mut self, sender_id: &str, now_ms: u64) -> bool {
        if sender_id.is_empty() {
            return false;
        }
        let mut changed = false;
        for task in self.calls.values_mut() {
            if task.status != "running" {
                continue;
            }
            let Some(ref sched) = task.schedule else {
                continue;
            };
            if sched.mode != "timer" {
                continue;
            }
            let Some(ref condition) = sched.condition else {
                continue;
            };
            if condition == "any" || condition == sender_id {
                task.status = "stopped";
                task.ended_at = Some(now_ms);
                task.summary = Some("Cancelled by message".to_owned());
                changed = true;
            }
        }
        changed
    }

    /// Expires any one-shot timers past their scheduled `fireAt`.
    /// Returns `(tool_call_id, status, summary)` for every expired timer.
    pub fn sweep(&mut self, now_ms: u64) -> Vec<(String, &'static str, &'static str)> {
        let mut expired = Vec::new();
        for task in self.calls.values_mut() {
            if task.status != "running" {
                continue;
            }
            let Some(ref sched) = task.schedule else {
                continue;
            };
            if sched.mode != "timer" {
                continue;
            }
            if let Some(fire_at) = sched.fire_at
                && now_ms >= fire_at
            {
                task.status = "completed";
                task.ended_at = Some(now_ms);
                task.summary = Some("Timer fired".to_owned());
                expired.push((task.tool_call_id.clone(), "completed", "Timer fired"));
            }
        }
        expired
    }

    /// Returns the earliest one-shot timer expiry timestamp (ms) so the broker
    /// can schedule a wake deadline without polling.
    pub fn next_deadline_ms(&self) -> Option<u64> {
        self.calls
            .values()
            .filter(|task| task.status == "running")
            .filter_map(|task| {
                let sched = task.schedule.as_ref()?;
                if sched.mode == "timer" {
                    sched.fire_at
                } else {
                    None
                }
            })
            .min()
    }

    /// Reconciles tracked tasks when a turn completes or is aborted:
    /// - daemon commands and daemon crons carry forward even on abort,
    /// - non-daemon commands still `in_progress` (or backgrounded) carry on normal end,
    /// - non-daemon schedules and finished foreground commands are dropped.
    pub fn turn_ended(&mut self, aborted: bool, now_ms: u64) -> bool {
        let prev_scheduled = self.scheduled_count();
        self.waiting = false;
        self.manage_calls.clear();
        let mut changed = false;

        let keys: Vec<String> = self.calls.keys().cloned().collect();
        for key in keys {
            let keep = {
                let Some(task) = self.calls.get_mut(&key) else {
                    continue;
                };
                if task.carried {
                    true
                } else {
                    let keep_schedule = task.entry_kind == AgyEntryKind::Schedule
                        && task.daemon
                        && task.status == "running";
                    let keep_command = task.entry_kind == AgyEntryKind::Command
                        && task.status == "running"
                        && (task.call == ToolCallStatus::InProgress || task.backgrounded)
                        && (!aborted || task.daemon);
                    if keep_schedule || keep_command {
                        task.carried = true;
                        task.shown_in_wait = false;
                        changed = true;
                        true
                    } else {
                        if task.is_visible() {
                            changed = true;
                        }
                        false
                    }
                }
            };
            if !keep {
                self.calls.remove(&key);
                self.call_order.retain(|id| id != &key);
            }
        }
        if !self.sweep(now_ms).is_empty() {
            changed = true;
        }
        changed || self.scheduled_count() != prev_scheduled
    }

    pub fn running(&self) -> bool {
        self.calls.values().any(|task| {
            (task.carried || task.shown_in_wait || task.backgrounded) && task.is_actively_running()
        })
    }

    pub fn scheduled_count(&self) -> usize {
        self.calls
            .values()
            .filter(|task| task.entry_kind == AgyEntryKind::Schedule && task.status == "running")
            .count()
    }

    pub fn has_active_background(&self) -> bool {
        self.calls.values().any(TrackedTask::is_actively_running)
    }

    /// Returns all currently board-visible tasks in insertion order.
    pub fn visible_tasks(&self) -> Vec<AgyTaskRecord> {
        let mut out = Vec::new();
        for key in &self.call_order {
            if let Some(task) = self.calls.get(key)
                && task.is_visible()
            {
                out.push(task.to_record());
            }
        }
        out
    }

    pub fn inspect(&self, tool_call_id: &str) -> Option<AgyTaskRecord> {
        self.calls.get(tool_call_id).map(TrackedTask::to_record)
    }

    /// Caches a validated log path and settles immediately if a matching
    /// completion arrived earlier.
    pub fn set_resolved_log_path(&mut self, tool_call_id: &str, log_path: PathBuf) -> bool {
        let Some(task) = self.calls.get_mut(tool_call_id) else {
            return false;
        };
        if task.candidate_log_path.is_none() {
            task.candidate_log_path = Some(log_path);
        }
        let was_visible = task.is_visible();
        let is_sched = task.entry_kind == AgyEntryKind::Schedule;
        let settled = self.apply_pending_completion(tool_call_id).is_some();
        settled && (was_visible || is_sched)
    }

    pub fn mark_ended(
        &mut self,
        tool_call_id: &str,
        status: &'static str,
        summary: Option<&str>,
        now_ms: u64,
    ) -> bool {
        if !matches!(status, "completed" | "failed" | "stopped") {
            return false;
        }
        let Some(task) = self.calls.get_mut(tool_call_id) else {
            return false;
        };
        if task.status != "running" {
            return false;
        }
        let was_visible = task.is_visible();
        let is_sched = task.entry_kind == AgyEntryKind::Schedule;
        task.status = status;
        task.ended_at = Some(now_ms);
        if let Some(sum) = summary {
            task.summary = Some(sum.to_owned());
        }
        was_visible || is_sched
    }

    pub fn mark_all_stopped(&mut self, summary: &str, now_ms: u64) -> bool {
        let prev_scheduled = self.scheduled_count();
        let mut changed = false;
        for task in self.calls.values_mut() {
            if task.status != "running" {
                continue;
            }
            let was_visible = task.is_visible();
            let is_sched = task.entry_kind == AgyEntryKind::Schedule;
            task.status = "stopped";
            task.ended_at = Some(now_ms);
            task.summary = Some(summary.to_owned());
            if was_visible || is_sched {
                changed = true;
            }
        }
        changed || self.scheduled_count() != prev_scheduled
    }

    /// Builds a precise `manage_task` cancellation prompt for an `ask_agent`
    /// scheduled task.
    pub fn cancel_prompt(&self, tool_call_id: &str) -> Option<String> {
        let task = self.calls.get(tool_call_id)?;
        if task.entry_kind != AgyEntryKind::Schedule {
            return None;
        }
        if let Some(ref tid) = task.task_id {
            Some(format!(
                "Please cancel the scheduled task \"{}\" (TaskId: {}) using manage_task with Action=\"kill\".",
                task.title, tid
            ))
        } else {
            Some(format!(
                "Please cancel the scheduled task \"{}\" ({}) using manage_task (call Action=\"list\" first if needed, then Action=\"kill\").",
                task.title, task.command
            ))
        }
    }

    /// Reconciles running background commands against the session's local
    /// `transcript.jsonl` (bounded, symlink-safe) for both missing log paths
    /// and terminal completion notifications.
    pub fn reconcile_transcript_completions(
        &mut self,
        acp_session_id: &str,
        home: &Path,
        now_ms: u64,
    ) -> AgyTaskEventDelta {
        if acp_session_id.is_empty() || !home.is_absolute() {
            return AgyTaskEventDelta::default();
        }
        let mut delta = AgyTaskEventDelta::default();
        let candidates: Vec<(String, String, u64, Option<String>, Option<PathBuf>)> = self
            .calls
            .values()
            .filter(|t| t.entry_kind == AgyEntryKind::Command && t.status == "running")
            .map(|t| {
                (
                    t.tool_call_id.clone(),
                    t.command.clone(),
                    t.started_at,
                    t.task_id.clone(),
                    t.candidate_log_path.clone(),
                )
            })
            .collect();

        for (call_id, command, started_at, task_id, mut log_path) in candidates {
            if task_id.is_none() && log_path.is_none() {
                for dir in AGY_APP_DATA_DIRS {
                    if let Some(found_log) = find_agy_task_log_from_transcript(
                        acp_session_id,
                        &command,
                        started_at,
                        home,
                        dir,
                    ) {
                        log_path = Some(found_log.clone());
                        if self.set_resolved_log_path(&call_id, found_log) {
                            delta.board_changed = true;
                        }
                        break;
                    }
                }
            }
            for dir in AGY_APP_DATA_DIRS {
                if let Some(done) = find_agy_task_completion_from_transcript(
                    acp_session_id,
                    task_id.as_deref(),
                    log_path.as_deref(),
                    home,
                    dir,
                ) {
                    if self.mark_ended(&call_id, done.status, done.summary.as_deref(), now_ms) {
                        delta.board_changed = true;
                    }
                    delta
                        .settled
                        .push((call_id.clone(), done.status, done.summary));
                    break;
                }
            }
        }
        delta
    }

    fn insert_tracked_task(&mut self, task: TrackedTask) {
        let id = task.tool_call_id.clone();
        if !self.calls.contains_key(&id) {
            while self.calls.len() >= MAX_TRACKED_TASKS {
                let Some(oldest) = self.call_order.pop_front() else {
                    break;
                };
                self.calls.remove(&oldest);
            }
            self.call_order.push_back(id.clone());
        }
        self.calls.insert(id, task);
    }

    fn set_message_buffer(&mut self, message_id: &str, text: &str) {
        let clipped = truncate_utf8_chars(text, SESSION_MESSAGE_CHAR_LIMIT);
        self.message_order.retain(|k| k != message_id);
        self.message_order.push_back(message_id.to_owned());
        self.message_buffers.insert(message_id.to_owned(), clipped);
        while self.message_buffers.len() > SESSION_MESSAGE_BUFFER_LIMIT {
            let Some(oldest) = self.message_order.pop_front() else {
                break;
            };
            self.message_buffers.remove(&oldest);
        }
    }

    fn remember_pending_completion(
        &mut self,
        completion: AgyTaskCompletion,
        at: u64,
        message_id: &str,
    ) {
        let key = extract_short_task_id(Some(&completion.task_id), None)
            .unwrap_or_else(|| completion.task_id.clone());
        self.pending_order.retain(|k| k != &key);
        self.pending_order.push_back(key.clone());
        self.pending_completions.insert(
            key,
            PendingCompletion {
                completion,
                at,
                message_id: message_id.to_owned(),
            },
        );
        while self.pending_completions.len() > SESSION_MESSAGE_BUFFER_LIMIT {
            let Some(oldest) = self.pending_order.pop_front() else {
                break;
            };
            self.pending_completions.remove(&oldest);
        }
    }

    fn apply_pending_completion(
        &mut self,
        tool_call_id: &str,
    ) -> Option<(&'static str, Option<String>)> {
        let key = {
            let task = self.calls.get(tool_call_id)?;
            if task.status != "running" {
                return None;
            }
            extract_short_task_id(task.task_id.as_deref(), task.candidate_log_path.as_deref())?
        };
        let pending = self.pending_completions.remove(&key)?;
        self.pending_order.retain(|k| k != &key);
        let task = self.calls.get_mut(tool_call_id)?;
        task.status = pending.completion.status;
        task.ended_at = Some(pending.at);
        if pending.completion.summary.is_some() {
            task.summary = pending.completion.summary.clone();
        }
        task.completion_message_id = Some(pending.message_id);
        Some((task.status, task.summary.clone()))
    }

    fn has_unidentified_running_command(&self) -> bool {
        self.calls.values().any(|task| {
            task.entry_kind == AgyEntryKind::Command
                && task.is_actively_running()
                && task.task_id.is_none()
                && task.candidate_log_path.is_none()
        })
    }

    fn find_key_by_task_id(&self, task_id: &str) -> Option<String> {
        if task_id.is_empty() {
            return None;
        }
        let needle_short = short_task_id(task_id);
        for (key, task) in &self.calls {
            if task.tool_call_id == task_id {
                return Some(key.clone());
            }
            if let Some(ref tid) = task.task_id
                && (tid == task_id || short_task_id(tid) == needle_short)
            {
                return Some(key.clone());
            }
            if let Some(log_short) = extract_short_task_id(None, task.candidate_log_path.as_deref())
                && log_short == needle_short
            {
                return Some(key.clone());
            }
        }
        None
    }

    fn single_running_task_key(&self) -> Option<String> {
        let mut only: Option<&str> = None;
        for (key, task) in &self.calls {
            if !task.is_actively_running() {
                continue;
            }
            if only.is_some() {
                return None;
            }
            only = Some(key.as_str());
        }
        only.map(str::to_owned)
    }
}

fn update_schedule_status(
    task: &mut TrackedTask,
    status: ToolCallStatus,
    text: &str,
    now_ms: u64,
    waiting: bool,
    was_visible: bool,
) -> bool {
    match status {
        ToolCallStatus::InProgress => {
            if task.call == ToolCallStatus::Pending {
                task.started_at = now_ms;
                if let Some(ref mut sched) = task.schedule
                    && sched.mode == "timer"
                    && let Some(dur) = sched.duration_seconds
                {
                    sched.fire_at = Some(now_ms.saturating_add(dur.saturating_mul(1_000)));
                }
            }
            task.call = status;
            task.status = "running";
            if waiting {
                task.shown_in_wait = true;
            }
            task.is_visible() || was_visible
        }
        ToolCallStatus::Pending => {
            task.call = status;
            false
        }
        ToolCallStatus::Failed => {
            task.call = status;
            task.status = "failed";
            task.ended_at = Some(now_ms);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                task.summary = Some(one_line(trimmed, 160));
            }
            task.is_visible() || was_visible
        }
        ToolCallStatus::Completed => {
            task.call = status;
            let says_ended = ended_text_re().is_match(text);
            let says_background = bg_running_re().is_match(text);
            let elapsed = now_ms.saturating_sub(task.started_at);
            let fire_at = task.schedule.as_ref().and_then(|s| s.fire_at);
            let is_cron = task.schedule.as_ref().is_some_and(|s| s.mode == "cron");
            let immediate_register = !says_ended
                && (says_background
                    || (!task.shown_in_wait
                        && !task.carried
                        && elapsed < SCHEDULE_REGISTER_WINDOW_MS
                        && (is_cron || fire_at.is_some_and(|f| now_ms < f))));
            if immediate_register {
                task.status = "running";
                return task.is_visible() || was_visible;
            }
            let next_status = if cancelled_word_re().is_match(text) {
                "stopped"
            } else {
                "completed"
            };
            task.status = next_status;
            task.ended_at = Some(now_ms);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                task.summary = Some(one_line(trimmed, 160));
            }
            task.is_visible() || was_visible
        }
    }
}

// ---------------------------------------------------------------------------
// Parsing and safe path / transcript helpers
// ---------------------------------------------------------------------------

/// Formats a compact human-readable duration (e.g. `45s`, `5m`, `1h 30m`).
pub fn format_schedule_duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    if total < 60 {
        return format!("{total}s");
    }
    let hours = total / 3_600;
    let minutes = (total % 3_600) / 60;
    let rem_seconds = total % 60;
    if hours > 0 {
        if minutes > 0 {
            format!("{hours}h {minutes}m")
        } else {
            format!("{hours}h")
        }
    } else if rem_seconds > 0 {
        format!("{minutes}m {rem_seconds}s")
    } else {
        format!("{minutes}m")
    }
}

/// Extracts the short task id (e.g. `task-88`) from a full task id or log path.
pub fn extract_short_task_id(task_id: Option<&str>, log_path: Option<&Path>) -> Option<String> {
    if let Some(tid) = task_id {
        let trimmed = tid.trim();
        if !trimmed.is_empty() {
            return Some(short_task_id(trimmed).to_owned());
        }
    }
    if let Some(path) = log_path
        && let Some(base) = path.file_name().and_then(|n| n.to_str())
        && is_safe_task_log_name(base)
    {
        return Some(base[..base.len() - ".log".len()].to_owned());
    }
    None
}

/// Extracts a candidate local path from `Task logs are available at: file://...`
/// or `Log: file://...`. Callers MUST confine the returned path through
/// `resolve_safe_agy_task_log_file` before touching the filesystem.
pub fn extract_agy_task_log_path(text: &str) -> Option<PathBuf> {
    let caps = log_url_re().captures(text)?;
    let raw_url = caps.get(1)?.as_str().trim();
    file_url_to_local_path(raw_url)
}

/// Validates and resolves a tracked agy task's log file strictly inside
/// `<home>/.gemini/<appDataDir>/brain/<acpSessionId>/.system_generated/tasks/task-*.log`
/// and verifies it is an existing non-symlink regular file.
pub fn resolve_safe_agy_log_file_for_record(
    record: &AgyTaskRecord,
    acp_session_id: &str,
    home: &Path,
) -> Option<PathBuf> {
    if acp_session_id.is_empty() || !home.is_absolute() {
        return None;
    }
    if let Some(ref candidate) = record.candidate_log_path {
        for dir in AGY_APP_DATA_DIRS {
            if let Some(safe) = resolve_safe_agy_task_log_file(candidate, acp_session_id, home, dir)
                && is_existing_safe_regular_file(&safe)
            {
                return Some(safe);
            }
        }
    }
    if let Some(ref task_id) = record.task_id {
        for dir in AGY_APP_DATA_DIRS {
            if let Some(safe) = agy_task_log_file_from_task_id(task_id, acp_session_id, home, dir)
                && is_existing_safe_regular_file(&safe)
            {
                return Some(safe);
            }
        }
    }
    for dir in AGY_APP_DATA_DIRS {
        if let Some(safe) = agy_task_log_file_from_task_id(&record.id, acp_session_id, home, dir)
            && is_existing_safe_regular_file(&safe)
        {
            return Some(safe);
        }
    }
    None
}

/// Parses all terminal agy background-task completion, cancellation, or failure
/// notifications embedded in a `<SYSTEM_MESSAGE>` or transcript entry.
/// Still-running timeout pings never match.
pub fn parse_agy_task_completions(text: &str) -> Vec<AgyTaskCompletion> {
    if text.is_empty() || !task_id_header_probe_re().is_match(text) {
        return Vec::new();
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut headers: Vec<(String, String, usize, usize)> = Vec::new();
    for caps in task_terminal_header_re().captures_iter(&normalized) {
        let Some(full) = caps.get(0) else {
            continue;
        };
        let Some(id_match) = caps.get(1) else {
            continue;
        };
        let Some(verb_match) = caps.get(2) else {
            continue;
        };
        let task_id = id_match.as_str().trim();
        if task_id.is_empty() {
            continue;
        }
        headers.push((
            task_id.to_owned(),
            verb_match.as_str().to_ascii_lowercase(),
            full.start(),
            full.end(),
        ));
    }
    if headers.is_empty() {
        return Vec::new();
    }

    let mut results = Vec::with_capacity(headers.len());
    for (idx, (task_id, verb, _, body_start)) in headers.iter().enumerate() {
        let next_start = headers
            .get(idx + 1)
            .map_or(normalized.len(), |(_, _, start, _)| *start);
        let mut segment = &normalized[*body_start..next_start];
        if let Some(m) = message_boundary_re().find(segment) {
            segment = &segment[..m.start()];
        }
        let exit_caps = task_exit_line_re().captures(segment);
        let exit_line = exit_caps
            .as_ref()
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned());

        if verb.starts_with("was cancel")
            || verb.starts_with("was killed")
            || verb.starts_with("was stopped")
            || verb.starts_with("was terminated")
        {
            results.push(AgyTaskCompletion {
                task_id: task_id.clone(),
                status: "stopped",
                summary: exit_line.or_else(|| first_summary_line(segment)),
            });
            continue;
        }
        if verb.starts_with("failed") {
            results.push(AgyTaskCompletion {
                task_id: task_id.clone(),
                status: "failed",
                summary: exit_line.or_else(|| first_summary_line(segment)),
            });
            continue;
        }
        let Some(caps) = exit_caps else {
            results.push(AgyTaskCompletion {
                task_id: task_id.clone(),
                status: "completed",
                summary: None,
            });
            continue;
        };
        let summary = caps.get(1).map(|m| m.as_str().to_owned());
        let Some(code_match) = caps.get(2) else {
            results.push(AgyTaskCompletion {
                task_id: task_id.clone(),
                status: "stopped",
                summary,
            });
            continue;
        };
        let code = code_match.as_str().parse::<i64>().unwrap_or(-1);
        results.push(AgyTaskCompletion {
            task_id: task_id.clone(),
            status: if code == 0 { "completed" } else { "failed" },
            summary,
        });
    }
    results
}

/// Scans the trailing window of `<home>/.gemini/<appDataDir>/brain/<acpSessionId>/.system_generated/logs/transcript.jsonl`
/// to locate a safe log file when ACP did not emit `taskId`/`logPath` inline.
pub fn find_agy_task_log_from_transcript(
    acp_session_id: &str,
    command: &str,
    started_at: u64,
    home: &Path,
    app_data_dir: &str,
) -> Option<PathBuf> {
    let transcript = agy_transcript_file(acp_session_id, home, app_data_dir)?;
    let normalized_cmd = normalize_whitespace(command);
    if normalized_cmd.is_empty() {
        return None;
    }
    let tail = read_bounded_tail(&transcript, TRANSCRIPT_SCAN_MAX_BYTES)?;
    let mut fallback: Option<PathBuf> = None;

    for raw_line in tail.rsplit('\n') {
        if !raw_line.contains("Task Description:") {
            continue;
        }
        let trimmed = raw_line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(content) = parsed.get("content").and_then(Value::as_str) else {
            continue;
        };
        let safe_file = extract_agy_task_log_path(content)
            .and_then(|p| resolve_safe_agy_task_log_file(&p, acp_session_id, home, app_data_dir))
            .or_else(|| {
                task_id_in_text_re()
                    .captures(content)
                    .and_then(|c| c.get(1))
                    .and_then(|m| {
                        agy_task_log_file_from_task_id(
                            m.as_str().trim(),
                            acp_session_id,
                            home,
                            app_data_dir,
                        )
                    })
            });
        let Some(safe_file) = safe_file else {
            continue;
        };
        let Some(desc_raw) = task_desc_re()
            .captures(content)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
        else {
            continue;
        };
        let desc = normalize_whitespace(desc_raw);
        let cmd_matched = desc == normalized_cmd
            || normalized_cmd.starts_with(&desc)
            || desc.starts_with(&normalized_cmd);
        if !cmd_matched {
            continue;
        }
        if let Some(created_ms) = parsed
            .get("created_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_ms)
        {
            let delta = created_ms.saturating_sub(started_at as i64);
            if (-MATCH_BEFORE_MS..=MATCH_AFTER_MS).contains(&delta) {
                return Some(safe_file);
            }
            continue;
        }
        if fallback.is_none() {
            fallback = Some(safe_file);
        }
    }
    fallback
}

/// Scans the trailing window of `transcript.jsonl` to confirm whether an agy
/// background task has already reached a terminal state.
pub fn find_agy_task_completion_from_transcript(
    acp_session_id: &str,
    task_id: Option<&str>,
    log_path: Option<&Path>,
    home: &Path,
    app_data_dir: &str,
) -> Option<AgyTaskCompletion> {
    let short_id = extract_short_task_id(task_id, log_path)?;
    let transcript = agy_transcript_file(acp_session_id, home, app_data_dir)?;
    let tail = read_bounded_tail(&transcript, TRANSCRIPT_SCAN_MAX_BYTES)?;
    let normalized_full = task_id.map(str::trim).filter(|s| !s.is_empty());

    for raw_line in tail.rsplit('\n') {
        if !raw_line.contains(&short_id) {
            continue;
        }
        let trimmed = raw_line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(content) = parsed.get("content").and_then(Value::as_str) else {
            continue;
        };
        let completions = parse_agy_task_completions(content);
        for item in completions.into_iter().rev() {
            let item_short = extract_short_task_id(Some(&item.task_id), None);
            let id_matches = normalized_full.is_some_and(|full| full == item.task_id)
                || item_short.as_deref() == Some(short_id.as_str());
            if id_matches {
                return Some(item);
            }
        }
    }
    None
}

fn agy_transcript_file(acp_session_id: &str, home: &Path, app_data_dir: &str) -> Option<PathBuf> {
    if !is_safe_agy_id(acp_session_id) || !home.is_absolute() {
        return None;
    }
    let dir = if is_safe_agy_app_data_dir(app_data_dir) {
        app_data_dir
    } else {
        DEFAULT_AGY_APP_DATA_DIR
    };
    let path = home
        .join(".gemini")
        .join(dir)
        .join("brain")
        .join(acp_session_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(path)
}

fn read_bounded_tail(path: &Path, max_bytes: u64) -> Option<String> {
    let mut file = open_safe_regular_file(path).ok()?;
    let meta = file.metadata().ok()?;
    let len = meta.len();
    if len == 0 {
        return None;
    }
    let start = len.saturating_sub(max_bytes);
    let to_read = (len - start) as usize;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = vec![0u8; to_read];
    let mut filled = 0usize;
    while filled < to_read {
        let n = file.read(&mut buf[filled..]).ok()?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    buf.truncate(filled);
    // Drop a potentially partial leading line when reading from mid-file.
    let slice = if start > 0 {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            &buf[pos + 1..]
        } else {
            &buf[..]
        }
    } else {
        &buf[..]
    };
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn open_safe_regular_file(path: &Path) -> Result<File, &'static str> {
    let lstat = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            "not_found"
        } else {
            "request_failed"
        }
    })?;
    if is_symlink_or_reparse(&lstat) || !lstat.is_file() {
        return Err("operation_restricted");
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| "request_failed")?;
    let fstat = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&fstat) || !fstat.is_file() {
        return Err("operation_restricted");
    }
    Ok(file)
}

fn is_existing_safe_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| !is_symlink_or_reparse(&meta) && meta.is_file())
        .unwrap_or(false)
}

fn file_url_to_local_path(raw: &str) -> Option<PathBuf> {
    if raw.len() > 2_048 || raw.chars().any(char::is_control) {
        return None;
    }
    let rest = raw
        .strip_prefix("file://")
        .or_else(|| raw.strip_prefix("FILE://"))?;
    let without_query = rest.split(['?', '#']).next()?;
    let path_part = if let Some(after_slash) = without_query.strip_prefix('/') {
        // file:///... -> empty authority
        format!("/{after_slash}")
    } else if let Some(after_local) = without_query
        .strip_prefix("localhost/")
        .or_else(|| without_query.strip_prefix("LOCALHOST/"))
    {
        format!("/{after_local}")
    } else {
        // Reject remote hosts / UNC file://evil-host/... URLs.
        return None;
    };

    let decoded = percent_decode_utf8(&path_part)?;
    if decoded.contains('\0') {
        return None;
    }
    let local_str = normalize_file_url_path_for_host(&decoded);
    let pb = PathBuf::from(local_str);
    if !pb.is_absolute() || pb.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(pb)
}

fn normalize_file_url_path_for_host(decoded: &str) -> String {
    let bytes = decoded.as_bytes();
    // Handle Windows drive paths encoded as `/C:/...` on Windows hosts.
    if cfg!(windows)
        && bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        decoded[1..].replace('/', "\\")
    } else {
        decoded.to_owned()
    }
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            let byte = (hi << 4) | lo;
            if byte == 0 {
                return None;
            }
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_command(raw_input: Option<&Value>) -> Option<ParsedCommand> {
    let obj = raw_input?.as_object()?;
    let line = obj.get("CommandLine")?.as_str()?.to_owned();
    let summary = non_empty_str(obj.get("toolSummary"));
    let daemon = obj.get("IsDaemon").and_then(Value::as_bool) == Some(true);
    let notify_timeout_seconds = finite_positive(obj.get("NotificationTimeoutSeconds"));
    Some(ParsedCommand {
        title: summary.unwrap_or_else(|| line.clone()),
        line,
        daemon,
        notify_timeout_seconds,
    })
}

fn parse_schedule(
    name: Option<&str>,
    title: Option<&str>,
    raw_input: Option<&Value>,
    now_ms: u64,
) -> Option<ParsedAgySchedule> {
    let is_named = name == Some("schedule") || title == Some("Run schedule");
    let obj = raw_input?.as_object()?;
    let duration_seconds = finite_non_negative(obj.get("DurationSeconds"));
    let cron = non_empty_str(obj.get("CronExpression"));
    if duration_seconds.is_none() && cron.is_none() {
        return None;
    }
    if !is_named && name.is_some() {
        return None;
    }

    let prompt_title = non_empty_str(obj.get("Prompt")).map(|p| one_line(&p, SCHEDULE_TITLE_LIMIT));

    if let Some(cron_expr) = cron {
        let daemon = obj.get("IsDaemon").and_then(Value::as_bool) == Some(true);
        let max_iterations = finite_positive(obj.get("MaxIterations")).map(|v| v.floor() as u64);
        let recurring = Some(max_iterations != Some(1));
        let fire_at = compute_cron_next_fire_ms(&cron_expr, now_ms);
        let command = match max_iterations {
            Some(max_iter) => format!("Cron: {cron_expr} (max {max_iter})"),
            None => format!("Cron: {cron_expr}"),
        };
        return Some(ParsedAgySchedule {
            title: prompt_title.unwrap_or_else(|| format!("Cron ({cron_expr})")),
            command,
            daemon,
            schedule: AgyTaskSchedule {
                mode: "cron".to_owned(),
                fire_at,
                duration_seconds: None,
                cron: Some(cron_expr),
                recurring,
                daemon,
                max_iterations,
                condition: None,
            },
        });
    }

    let secs = duration_seconds?;
    let formatted = format_schedule_duration(secs);
    let condition = non_empty_str(obj.get("TimerCondition"));
    let fire_at = now_ms.saturating_add((secs * 1_000.0).round() as u64);
    let command = match condition.as_deref() {
        Some(cond) if cond != "never" => format!("Timer: {formatted} (cancel on {cond})"),
        _ => format!("Timer: {formatted}"),
    };
    Some(ParsedAgySchedule {
        title: prompt_title.unwrap_or_else(|| format!("Timer ({formatted})")),
        command,
        daemon: false,
        schedule: AgyTaskSchedule {
            mode: "timer".to_owned(),
            fire_at: Some(fire_at),
            duration_seconds: Some(secs.round() as u64),
            cron: None,
            recurring: Some(false),
            daemon: false,
            max_iterations: None,
            condition,
        },
    })
}

fn compute_cron_next_fire_ms(expression: &str, now_ms: u64) -> Option<u64> {
    let parsed = ParsedSchedule::Cron {
        expression: expression.to_owned(),
        time_zone: None,
    };
    let tz = TzResolver::local();
    let next = next_run_after(&parsed, now_ms as i64, &tz).ok()??;
    u64::try_from(next).ok()
}

fn parse_manage_task(
    name: Option<&str>,
    title: Option<&str>,
    raw_input: Option<&Value>,
) -> Option<ManageTaskCall> {
    let obj = raw_input?.as_object()?;
    let is_named = name == Some("manage_task") || title == Some("Run manage_task");
    if !is_named && name.is_some() {
        return None;
    }
    let action_str = non_empty_str(obj.get("Action").or_else(|| obj.get("action")))?;
    let action = match action_str.as_str() {
        "list" => ManageAction::List,
        "status" => ManageAction::Status,
        "kill" => ManageAction::Kill,
        "send_input" => ManageAction::SendInput,
        _ => return None,
    };
    // Without an explicit tool name, require standard manage_task keys only so
    // unrelated tools with an `action` field are never misclassified.
    if !is_named && !obj.contains_key("Action") {
        return None;
    }
    let task_id = non_empty_str(obj.get("TaskId").or_else(|| obj.get("taskId")));
    Some(ManageTaskCall { action, task_id })
}

fn parse_listed_tasks(text: &str) -> Option<Vec<ListedAgyTask>> {
    let start = text.find('[')?;
    let end = text.rfind(']')?;
    if end <= start {
        return None;
    }
    let parsed: Value = serde_json::from_str(&text[start..=end]).ok()?;
    let arr = parsed.as_array()?;
    if arr.is_empty() {
        return Some(Vec::new());
    }
    let mut items = Vec::with_capacity(arr.len());
    for raw in arr {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let Some(task_id) = non_empty_str(obj.get("taskId")) else {
            continue;
        };
        items.push(ListedAgyTask {
            task_id,
            tool_name: non_empty_str(obj.get("toolName")),
            tool_summary: non_empty_str(obj.get("toolSummary")),
            description: non_empty_str(obj.get("description")),
        });
    }
    if items.is_empty() { None } else { Some(items) }
}

fn collect_acp_update_texts(obj: &Map<String, Value>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(items) = obj.get("content").and_then(Value::as_array) {
        for item in items {
            if let Some(text) = item
                .as_object()
                .filter(|m| m.get("type").and_then(Value::as_str) == Some("content"))
                .and_then(|m| m.get("content"))
                .and_then(Value::as_object)
                .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
                .and_then(|c| c.get("text"))
                .and_then(Value::as_str)
                && !text.is_empty()
            {
                parts.push(text.to_owned());
            }
        }
    }
    if let Some(raw) = obj.get("rawOutput") {
        match raw {
            Value::String(s) if !s.is_empty() => parts.push(s.clone()),
            Value::Object(map) => {
                for key in ["output", "text", "message"] {
                    if let Some(s) = map.get(key).and_then(Value::as_str)
                        && !s.is_empty()
                    {
                        parts.push(s.to_owned());
                    }
                }
                if let Some(tid) = map
                    .get("taskId")
                    .or_else(|| map.get("task_id"))
                    .and_then(Value::as_str)
                    && !tid.is_empty()
                {
                    parts.push(format!("task id: {tid}"));
                }
            }
            _ => {}
        }
    }
    parts.join("\n")
}

fn extract_content_blocks_text(content: Option<&Value>) -> String {
    let Some(blocks) = content.and_then(Value::as_array) else {
        return String::new();
    };
    let mut out = String::new();
    for block in blocks {
        if let Some(text) = block
            .as_object()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .and_then(|b| b.get("text"))
            .and_then(Value::as_str)
        {
            out.push_str(text);
        }
    }
    out
}

fn extract_task_id(raw_output: Option<&Value>, text: &str) -> Option<String> {
    if let Some(obj) = raw_output.and_then(Value::as_object)
        && let Some(direct) = non_empty_str(obj.get("taskId").or_else(|| obj.get("task_id")))
    {
        return Some(direct);
    }
    if let Some(caps) = task_id_in_text_re().captures(text)
        && let Some(m) = caps.get(1)
    {
        let trimmed = m.as_str().trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Some(caps) = task_cancelled_in_text_re().captures(text)
        && let Some(m) = caps.get(1)
    {
        let trimmed = m.as_str().trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn command_ending_summary(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    task_exit_line_re()
        .captures(&normalized)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
}

fn first_summary_line(segment: &str) -> Option<String> {
    for raw in segment.split('\n') {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("duration:")
            || lower.starts_with("log:")
            || lower.starts_with("task logs are available at:")
        {
            continue;
        }
        let count = line.chars().count();
        if count > 160 {
            let head: String = line.chars().take(159).collect();
            return Some(format!("{head}..."));
        }
        return Some(line.to_owned());
    }
    None
}

fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    raw.trim()
        .parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_millisecond)
}

fn short_task_id(task_id: &str) -> &str {
    task_id.rsplit('/').next().unwrap_or(task_id)
}

fn is_safe_agy_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_safe_agy_app_data_dir(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !matches!(value, "." | "..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn is_safe_task_log_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_prefix("task-")
        .and_then(|s| s.strip_suffix(".log"))
    else {
        return false;
    };
    !stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

fn finite_positive(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (n.is_finite() && n > 0.0).then_some(n)
}

fn finite_non_negative(value: Option<&Value>) -> Option<f64> {
    let n = value?.as_f64()?;
    (n.is_finite() && n >= 0.0).then_some(n)
}

fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn one_line(text: &str, limit: usize) -> String {
    let compact = normalize_whitespace(text);
    let count = compact.chars().count();
    if count <= limit {
        return compact;
    }
    let head: String = compact.chars().take(limit.saturating_sub(1)).collect();
    format!("{head}\u{2026}")
}

fn truncate_utf8_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

fn task_id_in_text_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)task id:\s*([^\s"'`]+)"#).unwrap())
}

fn task_cancelled_in_text_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)Task\s+"([^"]+)"\s+(?:cancelled|canceled|killed|stopped)"#).unwrap()
    })
}

fn ended_text_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:cancel+ed|killed|stopped|fired|expired|not running)\b").unwrap()
    })
}

fn cancelled_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)cancel+ed|killed|stopped").unwrap())
}

fn bg_running_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)running as a background task").unwrap())
}

fn no_bg_tasks_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)no (?:active |running )?background tasks(?: are currently running)?")
            .unwrap()
    })
}

fn lookup_error_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:timed?\s*out|timeout|unavailable|failed to list|error:)\b").unwrap()
    })
}

fn log_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:Task logs are available at|Log):\s*(file://[^\s"'`<>]+)"#).unwrap()
    })
}

fn task_desc_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^Task Description:\s*(.+)$").unwrap())
}

fn task_id_header_probe_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)Task id\s+""#).unwrap())
}

fn task_terminal_header_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)Task id\s+"([^"]+)"\s+(finished with result|was cancel+ed with result|was killed(?:\s+with result)?|was stopped(?:\s+with result)?|was terminated(?:\s+with result)?|failed with (?:result|error)):"#,
        )
        .unwrap()
    })
}

fn message_boundary_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\n(?:\[Message\]\s|</SYSTEM_MESSAGE>)").unwrap())
}

fn task_exit_line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?m)^(Command exited with code (-?\d+)\.|Command was terminated by signal or canceled\.)$",
        )
        .unwrap()
    })
}
