//! Live session board background task state for GPUI `--live` mode.
//! Routes `list`, `output` (tail + earlier page), and explicitly confirmed `stop`
//! requests through the `"board"` desktop service, validating row, session key,
//! and request token ownership on every response.

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Workbench;

const MAX_COMBINED_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TaskKind {
    Shell,
    Monitor,
    Workflow,
    Timer,
    Cron,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TaskStatus {
    Running,
    Completed,
    Failed,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StopCapability {
    Native,
    ProcessTree,
    AskAgent,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackgroundTask {
    pub(crate) id: String,
    pub(crate) kind: TaskKind,
    pub(crate) title: String,
    pub(crate) command: Option<String>,
    pub(crate) status: TaskStatus,
    pub(crate) summary: Option<String>,
    pub(crate) entry_anchor: Option<String>,
    pub(crate) stop_capability: StopCapability,
    pub(crate) output_readable: bool,
    #[serde(default)]
    pub(crate) daemon: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TaskOutput {
    pub(crate) text: Arc<str>,
    pub(crate) loaded: bool,
    pub(crate) loading: bool,
    pub(crate) loading_earlier: bool,
    pub(crate) start_offset: u64,
    pub(crate) total_bytes: u64,
    pub(crate) has_earlier: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowKey {
    pub(crate) session_key: Option<String>,
    pub(crate) archived: bool,
}

#[derive(Default)]
pub(crate) struct RowState {
    pub(crate) key: RowKey,
    pub(crate) loaded: bool,
    pub(crate) list_in_flight: Option<u32>,
    pub(crate) synced_digest: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) tasks: Vec<BackgroundTask>,
    pub(crate) outputs: HashMap<String, TaskOutput>,
    pub(crate) confirm_stop: Option<String>,
    pub(crate) stopping: BTreeSet<String>,
    pub(crate) stop_requested: BTreeSet<String>,
    pub(crate) stop_errors: HashMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingKind {
    List {
        digest: Option<String>,
    },
    Output {
        task_id: String,
        before_offset: Option<u64>,
    },
    Stop {
        task_id: String,
    },
}

#[derive(Clone, Debug)]
struct PendingRequest {
    key: RowKey,
    kind: PendingKind,
}

#[derive(Default)]
pub(crate) struct State {
    rows: HashMap<usize, RowState>,
    pending: HashMap<(usize, u32), PendingRequest>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireListResponse {
    action: String,
    tasks: Vec<BackgroundTask>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireOutputResponse {
    action: String,
    task_id: String,
    output: String,
    start_offset: u64,
    total_bytes: u64,
    has_earlier: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireStopResponse {
    action: String,
    task_id: String,
    requested: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApplyOutcome {
    Ignored,
    Updated,
    RefreshList,
}

fn prepend_output(earlier: &str, existing: &str) -> Arc<str> {
    if existing.is_empty() {
        return Arc::from(earlier);
    }
    if earlier.is_empty() {
        return Arc::from(existing);
    }
    let mut combined = String::with_capacity(
        earlier
            .len()
            .saturating_add(existing.len())
            .min(MAX_COMBINED_OUTPUT_BYTES),
    );
    combined.push_str(earlier);
    combined.push_str(existing);
    if combined.len() > MAX_COMBINED_OUTPUT_BYTES {
        let start = combined.ceil_char_boundary(combined.len() - MAX_COMBINED_OUTPUT_BYTES);
        Arc::from(&combined[start..])
    } else {
        Arc::from(combined)
    }
}

impl State {
    pub(crate) fn row_for(&self, id: usize, key: &RowKey) -> Option<&RowState> {
        self.rows.get(&id).filter(|row| row.key == *key)
    }

    pub(crate) fn output_for(&self, id: usize, key: &RowKey, task_id: &str) -> Option<&TaskOutput> {
        self.row_for(id, key)?.outputs.get(task_id)
    }

    fn ensure_row(&mut self, id: usize, key: &RowKey) -> &mut RowState {
        let entry = self.rows.entry(id).or_default();
        if entry.key != *key {
            *entry = RowState {
                key: key.clone(),
                ..RowState::default()
            };
        }
        entry
    }

    fn needs_list_sync(&mut self, id: usize, key: &RowKey, digest: &Option<String>) -> bool {
        let row = self.ensure_row(id, key);
        if row.list_in_flight.is_some() {
            return false;
        }
        if row.synced_digest != *digest {
            return true;
        }
        !row.loaded && row.error.is_none()
    }

    fn begin_list(&mut self, id: usize, key: RowKey, digest: Option<String>, token: u32) {
        let row = self.ensure_row(id, &key);
        row.list_in_flight = Some(token);
        row.error = None;
        self.pending.insert(
            (id, token),
            PendingRequest {
                key,
                kind: PendingKind::List { digest },
            },
        );
    }

    fn begin_output(
        &mut self,
        id: usize,
        key: RowKey,
        task_id: String,
        before_offset: Option<u64>,
        token: u32,
    ) {
        let row = self.ensure_row(id, &key);
        let out = row.outputs.entry(task_id.clone()).or_default();
        if before_offset.is_some() {
            out.loading_earlier = true;
        } else {
            out.loading = true;
        }
        out.error = None;
        self.pending.insert(
            (id, token),
            PendingRequest {
                key,
                kind: PendingKind::Output {
                    task_id,
                    before_offset,
                },
            },
        );
    }

    fn begin_stop(&mut self, id: usize, key: RowKey, task_id: String, token: u32) {
        let row = self.ensure_row(id, &key);
        row.confirm_stop = None;
        row.stopping.insert(task_id.clone());
        row.stop_errors.remove(&task_id);
        self.pending.insert(
            (id, token),
            PendingRequest {
                key,
                kind: PendingKind::Stop { task_id },
            },
        );
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        current_key: &RowKey,
        result: Result<Value, String>,
    ) -> ApplyOutcome {
        let Some(req) = self.pending.remove(&(id, token)) else {
            return ApplyOutcome::Ignored;
        };
        if req.key != *current_key {
            return ApplyOutcome::Ignored;
        }
        let Some(row) = self.rows.get_mut(&id) else {
            return ApplyOutcome::Ignored;
        };
        if row.key != *current_key {
            return ApplyOutcome::Ignored;
        }

        match req.kind {
            PendingKind::List { digest } => {
                if row.list_in_flight != Some(token) {
                    return ApplyOutcome::Ignored;
                }
                row.list_in_flight = None;
                match result {
                    Ok(value) => match serde_json::from_value::<WireListResponse>(value) {
                        Ok(resp) if resp.action == "list" => {
                            let valid_ids: BTreeSet<&str> =
                                resp.tasks.iter().map(|t| t.id.as_str()).collect();
                            let running_ids: BTreeSet<&str> = resp
                                .tasks
                                .iter()
                                .filter(|t| t.status == TaskStatus::Running)
                                .map(|t| t.id.as_str())
                                .collect();
                            row.outputs.retain(|k, _| valid_ids.contains(k.as_str()));
                            row.stopping.retain(|k| running_ids.contains(k.as_str()));
                            row.stop_requested
                                .retain(|k| running_ids.contains(k.as_str()));
                            row.stop_errors
                                .retain(|k, _| valid_ids.contains(k.as_str()));
                            if row
                                .confirm_stop
                                .as_deref()
                                .is_some_and(|k| !running_ids.contains(k))
                            {
                                row.confirm_stop = None;
                            }
                            row.tasks = resp.tasks;
                            row.loaded = true;
                            row.synced_digest = digest;
                            row.error = None;
                            ApplyOutcome::Updated
                        }
                        _ => {
                            row.error = Some("request_failed".into());
                            ApplyOutcome::Updated
                        }
                    },
                    Err(code) => {
                        row.error = Some(code);
                        ApplyOutcome::Updated
                    }
                }
            }
            PendingKind::Output {
                task_id,
                before_offset,
            } => {
                let out = row.outputs.entry(task_id.clone()).or_default();
                if before_offset.is_some() {
                    out.loading_earlier = false;
                } else {
                    out.loading = false;
                }
                match result {
                    Ok(value) => match serde_json::from_value::<WireOutputResponse>(value) {
                        Ok(resp) if resp.action == "output" && resp.task_id == task_id => {
                            if before_offset.is_some() {
                                out.text = prepend_output(&resp.output, &out.text);
                                out.start_offset = resp.start_offset.min(out.start_offset);
                                out.total_bytes = resp.total_bytes.max(out.total_bytes);
                                out.has_earlier = resp.has_earlier && out.start_offset > 0;
                            } else {
                                out.text = Arc::from(resp.output);
                                out.start_offset = resp.start_offset;
                                out.total_bytes = resp.total_bytes;
                                out.has_earlier = resp.has_earlier && resp.start_offset > 0;
                            }
                            out.loaded = true;
                            out.error = None;
                            ApplyOutcome::Updated
                        }
                        _ => {
                            out.error = Some("request_failed".into());
                            ApplyOutcome::Updated
                        }
                    },
                    Err(code) => {
                        out.error = Some(code);
                        ApplyOutcome::Updated
                    }
                }
            }
            PendingKind::Stop { task_id } => {
                row.stopping.remove(&task_id);
                match result {
                    Ok(value) => match serde_json::from_value::<WireStopResponse>(value) {
                        Ok(resp)
                            if resp.action == "stop"
                                && resp.task_id == task_id
                                && resp.requested =>
                        {
                            // Never fabricate a local Stopped state; wait for real SessionView update.
                            row.stop_requested.insert(task_id);
                            ApplyOutcome::RefreshList
                        }
                        _ => {
                            row.stop_errors.insert(task_id, "request_failed".into());
                            ApplyOutcome::Updated
                        }
                    },
                    Err(code) => {
                        row.stop_errors.insert(task_id, code);
                        ApplyOutcome::Updated
                    }
                }
            }
        }
    }
}

impl Workbench {
    pub(crate) fn live_board_row_key(&self, id: usize) -> Option<RowKey> {
        let session = self.sessions.get(id)?;
        Some(RowKey {
            session_key: session.live.session_key().map(str::to_owned),
            archived: session.archived,
        })
    }

    pub(crate) fn sync_live_board(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        if !session.live.current() || session.is_draft() {
            return;
        }
        let Some(key) = self.live_board_row_key(id) else {
            return;
        };
        let digest = session.host_info.background_digest.clone();
        if !self.live_board.needs_list_sync(id, &key, &digest) {
            return;
        }
        let Some(token) = self.send_service("board", id, json!({ "action": "list" }), cx) else {
            return;
        };
        self.live_board.begin_list(id, key, digest, token);
    }

    pub(crate) fn refresh_live_board(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        if !session.live.current() || session.is_draft() {
            return;
        }
        let Some(key) = self.live_board_row_key(id) else {
            return;
        };
        let digest = session.host_info.background_digest.clone();
        if self
            .live_board
            .row_for(id, &key)
            .is_none_or(|r| r.list_in_flight.is_none())
            && let Some(token) = self.send_service("board", id, json!({ "action": "list" }), cx)
        {
            self.live_board.begin_list(id, key.clone(), digest, token);
        }
        if let Some(task_id) = self.board.expanded_bg.clone() {
            self.request_board_task_output(id, task_id, None, true, cx);
        }
        cx.notify();
    }

    pub(crate) fn request_board_task_output(
        &mut self,
        id: usize,
        task_id: String,
        before_offset: Option<u64>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        if !session.live.current() || session.archived {
            return;
        }
        let Some(key) = self.live_board_row_key(id) else {
            return;
        };
        let Some(row) = self.live_board.row_for(id, &key) else {
            return;
        };
        let Some(task) = row.tasks.iter().find(|t| t.id == task_id) else {
            return;
        };
        if !task.output_readable {
            return;
        }
        if let Some(out) = row.outputs.get(&task_id) {
            if let Some(offset) = before_offset {
                if offset == 0 || !out.has_earlier || out.loading_earlier {
                    return;
                }
            } else if out.loading || (!force && out.loaded && out.error.is_none()) {
                return;
            }
        } else if before_offset.is_some() {
            return;
        }

        let payload = match before_offset {
            Some(offset) => json!({
                "action": "output",
                "taskId": task_id,
                "beforeOffset": offset,
            }),
            None => json!({
                "action": "output",
                "taskId": task_id,
            }),
        };
        let Some(token) = self.send_service("board", id, payload, cx) else {
            return;
        };
        self.live_board
            .begin_output(id, key, task_id, before_offset, token);
        cx.notify();
    }

    pub(crate) fn arm_stop_board_task(
        &mut self,
        id: usize,
        task_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.live_board_row_key(id) else {
            return;
        };
        if key.archived {
            return;
        }
        let Some(row) = self.live_board.rows.get_mut(&id) else {
            return;
        };
        if row.key != key {
            return;
        }
        let stoppable = row.tasks.iter().any(|t| {
            t.id == task_id
                && t.status == TaskStatus::Running
                && t.stop_capability != StopCapability::None
        });
        if stoppable {
            row.confirm_stop = Some(task_id);
            cx.notify();
        }
    }

    pub(crate) fn cancel_stop_board_task(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.live_board.rows.get_mut(&id)
            && row.confirm_stop.take().is_some()
        {
            cx.notify();
        }
    }

    pub(crate) fn confirm_stop_board_task(
        &mut self,
        id: usize,
        task_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let Some(session) = self.sessions.get(id) else {
            return;
        };
        if !session.live.current() || session.archived {
            return;
        }
        let Some(key) = self.live_board_row_key(id) else {
            return;
        };
        let Some(row) = self.live_board.row_for(id, &key) else {
            return;
        };
        if row.confirm_stop.as_deref() != Some(task_id.as_str()) || row.stopping.contains(&task_id)
        {
            return;
        }
        let stoppable = row.tasks.iter().any(|t| {
            t.id == task_id
                && t.status == TaskStatus::Running
                && t.stop_capability != StopCapability::None
        });
        if !stoppable {
            return;
        }
        let Some(token) = self.send_service(
            "board",
            id,
            json!({
                "action": "stop",
                "taskId": task_id,
                "confirmed": true,
            }),
            cx,
        ) else {
            return;
        };
        self.live_board.begin_stop(id, key, task_id, token);
        cx.notify();
    }

    pub(crate) fn receive_board(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current_key) = self.live_board_row_key(id) else {
            return;
        };
        match self
            .live_board
            .apply_response(id, token, &current_key, result)
        {
            ApplyOutcome::Ignored => {}
            ApplyOutcome::Updated => {
                cx.notify();
            }
            ApplyOutcome::RefreshList => {
                self.refresh_live_board(id, cx);
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_key(session: &str) -> RowKey {
        RowKey {
            session_key: Some(session.into()),
            archived: false,
        }
    }

    #[test]
    fn list_output_pagination_and_stop_keep_real_status_and_ignore_stale_tokens() {
        let mut state = State::default();
        let key_a = row_key("sess-a");
        let key_b = row_key("sess-b");
        let digest = Some("abcd1234".into());

        assert!(state.needs_list_sync(0, &key_a, &digest));
        state.begin_list(0, key_a.clone(), digest.clone(), 1);
        assert!(!state.needs_list_sync(0, &key_a, &digest));

        // Stale token or mismatched session key is ignored safely.
        assert_eq!(
            state.apply_response(0, 99, &key_a, Ok(json!({ "action": "list", "tasks": [] }))),
            ApplyOutcome::Ignored
        );
        assert_eq!(
            state.apply_response(0, 1, &key_b, Ok(json!({ "action": "list", "tasks": [] }))),
            ApplyOutcome::Ignored
        );

        // Fresh list response populates tasks and clears loading.
        state.begin_list(0, key_a.clone(), digest.clone(), 2);
        let outcome = state.apply_response(
            0,
            2,
            &key_a,
            Ok(json!({
                "action": "list",
                "tasks": [{
                    "id": "bg-1",
                    "kind": "shell",
                    "title": "Dev server",
                    "command": "pnpm dev",
                    "status": "running",
                    "summary": null,
                    "entryAnchor": "abc",
                    "stopCapability": "process_tree",
                    "outputReadable": true,
                    "daemon": true
                }]
            })),
        );
        assert_eq!(outcome, ApplyOutcome::Updated);
        assert!(!state.needs_list_sync(0, &key_a, &digest));
        assert_eq!(state.row_for(0, &key_a).unwrap().tasks.len(), 1);

        // Tail output followed by earlier page prepends cleanly.
        state.begin_output(0, key_a.clone(), "bg-1".into(), None, 3);
        assert_eq!(
            state.apply_response(
                0,
                3,
                &key_a,
                Ok(json!({
                    "action": "output",
                    "taskId": "bg-1",
                    "output": "tail line\n",
                    "startOffset": 64,
                    "totalBytes": 128,
                    "hasEarlier": true
                }))
            ),
            ApplyOutcome::Updated
        );
        state.begin_output(0, key_a.clone(), "bg-1".into(), Some(64), 4);
        assert_eq!(
            state.apply_response(
                0,
                4,
                &key_a,
                Ok(json!({
                    "action": "output",
                    "taskId": "bg-1",
                    "output": "head line\n",
                    "startOffset": 0,
                    "totalBytes": 128,
                    "hasEarlier": false
                }))
            ),
            ApplyOutcome::Updated
        );
        let out = state.output_for(0, &key_a, "bg-1").unwrap();
        assert_eq!(out.text.as_ref(), "head line\ntail line\n");
        assert_eq!(out.start_offset, 0);
        assert!(!out.has_earlier);

        // Confirmed stop marks stop_requested and requests a real refresh without faking Stopped.
        state.begin_stop(0, key_a.clone(), "bg-1".into(), 5);
        assert_eq!(
            state.apply_response(
                0,
                5,
                &key_a,
                Ok(json!({
                    "action": "stop",
                    "taskId": "bg-1",
                    "requested": true
                }))
            ),
            ApplyOutcome::RefreshList
        );
        let row = state.row_for(0, &key_a).unwrap();
        assert_eq!(row.tasks[0].status, TaskStatus::Running);
        assert!(row.stop_requested.contains("bg-1"));
    }
}
