//! Live session board background task state for GPUI `--live` mode.
//! Routes `list`, `output` (tail + earlier page with periodic live polling), and
//! direct `stop` requests through the `"board"` desktop service, validating row,
//! session key, and request token ownership on every response.

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};

use gpui::{Context, Task, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Workbench;

const MAX_COMBINED_OUTPUT_BYTES: usize = 256 * 1024;
const LIVE_OUTPUT_POLL_INTERVAL: Duration = Duration::from_secs(2);
const MAX_SUBAGENT_DEPTH: usize = 8;

/// Walks parent pointers (up to `MAX_SUBAGENT_DEPTH`, with cycle guard) to match
/// `live-board.ts::verifySubagentOwnership` and include nested subagent/worker sessions.
fn collect_descendant_indices<'a>(
    parent_key: &str,
    candidates: impl IntoIterator<Item = (usize, Option<&'a str>, Option<&'a str>, bool)>,
) -> Vec<usize> {
    // Most rows are roots. Only parent links can contribute to a chain.
    let mut parent_of = HashMap::new();
    let mut entries = Vec::new();
    for (row_id, key, parent, archived) in candidates {
        if let (Some(key), Some(parent)) = (key, parent) {
            parent_of.insert(key, parent);
            if !archived && key != parent_key {
                entries.push((row_id, key, parent));
            }
        }
    }
    let mut out = Vec::new();
    for (row_id, child_key, parent) in entries {
        let mut cursor = Some(parent);
        let mut visited = [child_key; MAX_SUBAGENT_DEPTH];
        for depth in 0..MAX_SUBAGENT_DEPTH {
            let Some(p) = cursor else {
                break;
            };
            if p == parent_key {
                out.push(row_id);
                break;
            }
            if visited[..=depth].contains(&p) {
                break;
            }
            visited[depth] = p;
            cursor = parent_of.get(p).copied();
        }
    }
    out
}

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

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScheduleMode {
    Timer,
    Cron,
    Timeout,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskSchedule {
    pub(crate) mode: ScheduleMode,
    #[serde(default)]
    pub(crate) fire_at: Option<u64>,
    #[serde(default)]
    pub(crate) duration_seconds: Option<u64>,
    #[serde(default)]
    pub(crate) cron: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackgroundTask {
    pub(crate) id: String,
    pub(crate) kind: TaskKind,
    pub(crate) title: String,
    pub(crate) command: Option<String>,
    pub(crate) status: TaskStatus,
    #[serde(default)]
    pub(crate) started_at: u64,
    #[serde(default)]
    pub(crate) ended_at: Option<u64>,
    pub(crate) summary: Option<String>,
    pub(crate) entry_anchor: Option<String>,
    pub(crate) stop_capability: StopCapability,
    pub(crate) output_readable: bool,
    #[serde(default)]
    pub(crate) daemon: bool,
    #[serde(default)]
    pub(crate) schedule: Option<TaskSchedule>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TaskOutput {
    pub(crate) text: Arc<str>,
    pub(crate) loaded: bool,
    pub(crate) loading: bool,
    pub(crate) loading_earlier: bool,
    pub(crate) loaded_earlier: bool,
    pub(crate) start_offset: u64,
    pub(crate) total_bytes: u64,
    pub(crate) has_earlier: bool,
    pub(crate) error: Option<String>,
    pub(crate) earlier_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveSubagent {
    pub(crate) row_id: usize,
    pub(crate) session_key: String,
    pub(crate) title: String,
    pub(crate) agent: &'static str,
    pub(crate) running: bool,
    pub(crate) waiting: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GitHubRefStatusKind {
    Pull,
    Issue,
    Stack,
    Unavailable,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GitHubRefStatus {
    pub(crate) kind: GitHubRefStatusKind,
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) number: Option<u64>,
    #[serde(default)]
    pub(crate) state: Option<String>,
    #[serde(default)]
    pub(crate) head: Option<String>,
    #[serde(default)]
    pub(crate) base: Option<String>,
    #[serde(default)]
    pub(crate) additions: u64,
    #[serde(default)]
    pub(crate) deletions: u64,
    #[serde(default)]
    pub(crate) checks_state: Option<String>,
    #[serde(default)]
    pub(crate) checks_passed: u64,
    #[serde(default)]
    pub(crate) checks_failed: u64,
    #[serde(default)]
    pub(crate) checks_pending: u64,
    #[serde(default)]
    pub(crate) review: Option<String>,
    #[serde(default)]
    pub(crate) mergeable: Option<String>,
    #[serde(default)]
    pub(crate) auto_fix_eligible: bool,
    #[serde(default)]
    pub(crate) labels: Vec<String>,
    #[serde(default)]
    pub(crate) comments: u64,
    #[serde(default)]
    pub(crate) closed_by_number: Option<u64>,
    #[serde(default)]
    pub(crate) item_count: u64,
    #[serde(default)]
    pub(crate) unavailable_reason: Option<String>,
    #[serde(default)]
    pub(crate) updated_at: u64,
}

#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutoFixWatchView {
    pub(crate) pr_url: String,
    pub(crate) phase: String,
    #[serde(default)]
    pub(crate) summary: Option<String>,
    #[serde(default)]
    pub(crate) halt_reason: Option<String>,
    #[serde(default)]
    pub(crate) fail_count: u32,
    #[serde(default)]
    pub(crate) attempt_count: u32,
    #[serde(default)]
    pub(crate) updated_at: u64,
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
    pub(crate) stopping: BTreeSet<String>,
    pub(crate) stop_requested: BTreeSet<String>,
    pub(crate) stop_errors: HashMap<String, String>,
    pub(crate) cancelling_subagents: BTreeSet<String>,
    pub(crate) subagent_errors: HashMap<String, String>,
    pub(crate) github_synced_urls: Option<Vec<String>>,
    pub(crate) github_syncing: bool,
    pub(crate) github_refs: HashMap<String, GitHubRefStatus>,
    pub(crate) autofix: HashMap<String, AutoFixWatchView>,
    pub(crate) autofix_pending: BTreeSet<String>,
    pub(crate) autofix_errors: HashMap<String, String>,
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
    CancelSubagent {
        session_id: String,
    },
    GitHubSync {
        urls: Vec<String>,
    },
    AutoFixToggle {
        url: String,
    },
    AutoFixRetry {
        url: String,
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
    poll: Option<(usize, String, Task<()>)>,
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCancelSubagentResponse {
    action: String,
    session_id: String,
    requested: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireGitHubSyncResponse {
    action: String,
    references: Vec<GitHubRefStatus>,
    #[serde(default)]
    watches: Vec<AutoFixWatchView>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAutoFixResponse {
    action: String,
    watch: AutoFixWatchView,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireGitHubPush {
    action: String,
    reference: GitHubRefStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAutoFixPush {
    action: String,
    watch: AutoFixWatchView,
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
            out.earlier_error = None;
        } else {
            out.loading = true;
            out.error = None;
        }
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

    fn begin_cancel_subagent(&mut self, id: usize, key: RowKey, session_id: String, token: u32) {
        let row = self.ensure_row(id, &key);
        row.cancelling_subagents.insert(session_id.clone());
        row.subagent_errors.remove(&session_id);
        self.pending.insert(
            (id, token),
            PendingRequest {
                key,
                kind: PendingKind::CancelSubagent { session_id },
            },
        );
    }

    fn begin_github_sync(&mut self, id: usize, key: RowKey, urls: Vec<String>, token: u32) {
        let row = self.ensure_row(id, &key);
        row.github_syncing = true;
        self.pending.insert(
            (id, token),
            PendingRequest {
                key,
                kind: PendingKind::GitHubSync { urls },
            },
        );
    }

    fn begin_autofix_toggle(&mut self, id: usize, key: RowKey, url: String, token: u32) {
        let row = self.ensure_row(id, &key);
        row.autofix_pending.insert(url.clone());
        row.autofix_errors.remove(&url);
        self.pending.insert(
            (id, token),
            PendingRequest {
                key,
                kind: PendingKind::AutoFixToggle { url },
            },
        );
    }

    fn begin_autofix_retry(&mut self, id: usize, key: RowKey, url: String, token: u32) {
        let row = self.ensure_row(id, &key);
        row.autofix_pending.insert(url.clone());
        row.autofix_errors.remove(&url);
        self.pending.insert(
            (id, token),
            PendingRequest {
                key,
                kind: PendingKind::AutoFixRetry { url },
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
        if token == 0 {
            let Ok(value) = result else {
                return ApplyOutcome::Ignored;
            };
            let is_github = value.get("action").and_then(Value::as_str) == Some("githubUpdate");
            let is_autofix = value.get("action").and_then(Value::as_str) == Some("autofixUpdate");
            let row = self.ensure_row(id, current_key);
            if is_github {
                if let Ok(push) = serde_json::from_value::<WireGitHubPush>(value)
                    && push.action == "githubUpdate"
                {
                    row.github_refs
                        .insert(push.reference.url.clone(), push.reference);
                    return ApplyOutcome::Updated;
                }
            } else if is_autofix
                && let Ok(push) = serde_json::from_value::<WireAutoFixPush>(value)
                && push.action == "autofixUpdate"
            {
                row.autofix.insert(push.watch.pr_url.clone(), push.watch);
                return ApplyOutcome::Updated;
            }
            return ApplyOutcome::Ignored;
        }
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
                                out.loaded_earlier = true;
                                out.earlier_error = None;
                            } else {
                                out.text = Arc::from(resp.output);
                                out.start_offset = resp.start_offset;
                                out.total_bytes = resp.total_bytes;
                                out.has_earlier = resp.has_earlier && resp.start_offset > 0;
                                out.loaded_earlier = false;
                                out.error = None;
                            }
                            out.loaded = true;
                            ApplyOutcome::Updated
                        }
                        _ => {
                            if before_offset.is_some() {
                                out.earlier_error = Some("request_failed".into());
                            } else {
                                out.error = Some("request_failed".into());
                            }
                            ApplyOutcome::Updated
                        }
                    },
                    Err(code) => {
                        if before_offset.is_some() {
                            out.earlier_error = Some(code);
                        } else {
                            out.error = Some(code);
                        }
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
            PendingKind::CancelSubagent { session_id } => {
                row.cancelling_subagents.remove(&session_id);
                match result {
                    Ok(value) => {
                        match serde_json::from_value::<WireCancelSubagentResponse>(value) {
                            Ok(resp)
                                if resp.action == "cancelSubagent"
                                    && resp.session_id == session_id
                                    && resp.requested =>
                            {
                                row.subagent_errors.remove(&session_id);
                                ApplyOutcome::Updated
                            }
                            _ => {
                                row.subagent_errors
                                    .insert(session_id, "request_failed".into());
                                ApplyOutcome::Updated
                            }
                        }
                    }
                    Err(code) => {
                        row.subagent_errors.insert(session_id, code);
                        ApplyOutcome::Updated
                    }
                }
            }
            PendingKind::GitHubSync { urls } => {
                row.github_syncing = false;
                row.github_synced_urls = Some(urls);
                match result {
                    Ok(value) => match serde_json::from_value::<WireGitHubSyncResponse>(value) {
                        Ok(resp) if resp.action == "githubSync" => {
                            for reference in resp.references {
                                row.github_refs.insert(reference.url.clone(), reference);
                            }
                            for watch in resp.watches {
                                row.autofix.insert(watch.pr_url.clone(), watch);
                            }
                            ApplyOutcome::Updated
                        }
                        _ => ApplyOutcome::Updated,
                    },
                    Err(_) => ApplyOutcome::Updated,
                }
            }
            PendingKind::AutoFixToggle { url } => {
                row.autofix_pending.remove(&url);
                match result {
                    Ok(value) => match serde_json::from_value::<WireAutoFixResponse>(value) {
                        Ok(resp) if resp.action == "autofixToggle" => {
                            row.autofix.insert(resp.watch.pr_url.clone(), resp.watch);
                            row.autofix_errors.remove(&url);
                            ApplyOutcome::Updated
                        }
                        _ => {
                            row.autofix_errors.insert(url, "request_failed".into());
                            ApplyOutcome::Updated
                        }
                    },
                    Err(code) => {
                        row.autofix_errors.insert(url, code);
                        ApplyOutcome::Updated
                    }
                }
            }
            PendingKind::AutoFixRetry { url } => {
                row.autofix_pending.remove(&url);
                match result {
                    Ok(value) => match serde_json::from_value::<WireAutoFixResponse>(value) {
                        Ok(resp) if resp.action == "autofixRetry" => {
                            row.autofix.insert(resp.watch.pr_url.clone(), resp.watch);
                            row.autofix_errors.remove(&url);
                            ApplyOutcome::Updated
                        }
                        _ => {
                            row.autofix_errors.insert(url, "request_failed".into());
                            ApplyOutcome::Updated
                        }
                    },
                    Err(code) => {
                        row.autofix_errors.insert(url, code);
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
            self.board.sync_subagents(Vec::new());
            return;
        }
        let Some(key) = self.live_board_row_key(id) else {
            return;
        };
        // Project real child/subagent sessions (including nested descendants up to depth 8).
        let mut children = Vec::new();
        if let Some(parent_key) = key.session_key.as_deref() {
            let descendant_ids = collect_descendant_indices(
                parent_key,
                self.sessions.iter().enumerate().map(|(row_id, candidate)| {
                    (
                        row_id,
                        candidate.live.session_key(),
                        candidate.live.parent_key(),
                        row_id == id || candidate.archived,
                    )
                }),
            );
            for row_id in descendant_ids {
                let candidate = &self.sessions[row_id];
                let Some(child_key) = candidate.live.session_key() else {
                    continue;
                };
                children.push(LiveSubagent {
                    row_id,
                    session_key: child_key.to_owned(),
                    title: if candidate.title.trim().is_empty() {
                        self.theme.tr("Subagent", "子智能体").to_owned()
                    } else {
                        candidate.title.clone()
                    },
                    agent: candidate.agent,
                    running: candidate.running,
                    waiting: candidate.waiting,
                });
            }
        }
        self.board.sync_subagents(children);

        let digest = session.host_info.background_digest.clone();
        if (!self.native_host() || digest.is_some())
            && self.live_board.needs_list_sync(id, &key, &digest)
            && let Some(token) = self.send_service("board", id, json!({ "action": "list" }), cx)
        {
            self.live_board.begin_list(id, key.clone(), digest, token);
        }

        // Sync live GitHub PR/Issue/Stack status & AutoFix watches for canonical references in the board.
        let urls = self.board.github_reference_urls();
        if !self.native_host() && !urls.is_empty() {
            let needs_github = self
                .live_board
                .row_for(id, &key)
                .is_none_or(|r| !r.github_syncing && r.github_synced_urls.as_ref() != Some(&urls));
            if needs_github {
                self.refresh_board_github(id, urls, false, cx);
            }
        }
    }

    pub(crate) fn cancel_board_subagent(
        &mut self,
        id: usize,
        subagent_session_key: String,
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
        if self
            .live_board
            .row_for(id, &key)
            .is_some_and(|r| r.cancelling_subagents.contains(&subagent_session_key))
        {
            return;
        }
        let Some(token) = self.send_service(
            "board",
            id,
            json!({
                "action": "cancelSubagent",
                "sessionId": subagent_session_key,
            }),
            cx,
        ) else {
            return;
        };
        self.live_board
            .begin_cancel_subagent(id, key, subagent_session_key, token);
        cx.notify();
    }

    pub(crate) fn refresh_board_github(
        &mut self,
        id: usize,
        urls: Vec<String>,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() || urls.is_empty() {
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
        if self
            .live_board
            .row_for(id, &key)
            .is_some_and(|r| r.github_syncing)
        {
            return;
        }
        let Some(token) = self.send_service(
            "board",
            id,
            json!({
                "action": "githubSync",
                "urls": urls,
                "fresh": fresh,
            }),
            cx,
        ) else {
            return;
        };
        self.live_board.begin_github_sync(id, key, urls, token);
        cx.notify();
    }

    pub(crate) fn toggle_board_autofix(
        &mut self,
        id: usize,
        url: String,
        enabled: bool,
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
        if self
            .live_board
            .row_for(id, &key)
            .is_some_and(|r| r.autofix_pending.contains(&url))
        {
            return;
        }
        let Some(token) = self.send_service(
            "board",
            id,
            json!({
                "action": "autofixToggle",
                "url": url,
                "enabled": enabled,
            }),
            cx,
        ) else {
            return;
        };
        self.live_board.begin_autofix_toggle(id, key, url, token);
        cx.notify();
    }

    pub(crate) fn retry_board_autofix(&mut self, id: usize, url: String, cx: &mut Context<Self>) {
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
        if self
            .live_board
            .row_for(id, &key)
            .is_some_and(|r| r.autofix_pending.contains(&url))
        {
            return;
        }
        let Some(token) = self.send_service(
            "board",
            id,
            json!({
                "action": "autofixRetry",
                "url": url,
            }),
            cx,
        ) else {
            return;
        };
        self.live_board.begin_autofix_retry(id, key, url, token);
        cx.notify();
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
        if !session.live.current() {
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

    pub(crate) fn ensure_board_task_poll(
        &mut self,
        id: usize,
        task_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            self.live_board.poll = None;
            return;
        }
        if self
            .live_board
            .poll
            .as_ref()
            .is_some_and(|(row_id, active_task, _)| *row_id == id && *active_task == task_id)
        {
            return;
        }
        let Some(key) = self.live_board_row_key(id) else {
            self.live_board.poll = None;
            return;
        };
        let pollable = self
            .live_board
            .row_for(id, &key)
            .and_then(|row| row.tasks.iter().find(|t| t.id == task_id))
            .is_some_and(|t| t.status == TaskStatus::Running && t.output_readable);
        if !pollable {
            self.live_board.poll = None;
            return;
        }
        let poll_task_id = task_id.clone();
        let task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(LIVE_OUTPUT_POLL_INTERVAL)
                    .await;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        if this.active != id || this.live.is_none() || !this.services_ready() {
                            this.live_board.poll = None;
                            return false;
                        }
                        let watching = this.board.expanded_bg.as_deref()
                            == Some(poll_task_id.as_str())
                            || this.board.is_log_watching(&poll_task_id);
                        if !watching {
                            this.live_board.poll = None;
                            return false;
                        }
                        let Some(key) = this.live_board_row_key(id) else {
                            this.live_board.poll = None;
                            return false;
                        };
                        let Some(row) = this.live_board.row_for(id, &key) else {
                            this.live_board.poll = None;
                            return false;
                        };
                        let still_running = row
                            .tasks
                            .iter()
                            .find(|t| t.id == poll_task_id)
                            .is_some_and(|t| t.status == TaskStatus::Running && t.output_readable);
                        if !still_running {
                            this.live_board.poll = None;
                            return false;
                        }
                        let preserve_earlier = row
                            .outputs
                            .get(&poll_task_id)
                            .is_some_and(|o| o.loaded_earlier);
                        if !preserve_earlier {
                            this.request_board_task_output(
                                id,
                                poll_task_id.clone(),
                                None,
                                true,
                                cx,
                            );
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
        self.live_board.poll = Some((id, task_id, task));
    }

    pub(crate) fn stop_board_task_poll(&mut self) {
        self.live_board.poll = None;
    }

    pub(crate) fn stop_board_task(&mut self, id: usize, task_id: String, cx: &mut Context<Self>) {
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
        if row.stopping.contains(&task_id) {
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

        // Fresh list response populates tasks (including schedule/timing metadata) and clears loading.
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
                    "startedAt": 1000,
                    "endedAt": null,
                    "summary": null,
                    "entryAnchor": "abc",
                    "stopCapability": "process_tree",
                    "outputReadable": true,
                    "daemon": true
                }, {
                    "id": "bg-timer",
                    "kind": "timer",
                    "title": "Reminder",
                    "command": null,
                    "status": "running",
                    "startedAt": 1000,
                    "endedAt": null,
                    "summary": null,
                    "entryAnchor": null,
                    "stopCapability": "ask_agent",
                    "outputReadable": false,
                    "daemon": false,
                    "schedule": {
                        "mode": "timer",
                        "fireAt": 61000,
                        "durationSeconds": 60
                    }
                }]
            })),
        );
        assert_eq!(outcome, ApplyOutcome::Updated);
        assert!(!state.needs_list_sync(0, &key_a, &digest));
        let tasks = &state.row_for(0, &key_a).unwrap().tasks;
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].started_at, 1000);
        assert_eq!(
            tasks[1].schedule.as_ref().unwrap().mode,
            ScheduleMode::Timer
        );
        assert_eq!(tasks[1].schedule.as_ref().unwrap().fire_at, Some(61000));

        // Tail output followed by earlier page prepends cleanly; earlier errors stay isolated from tail errors.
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
        state.begin_output(0, key_a.clone(), "bg-1".into(), Some(64), 30);
        assert_eq!(
            state.apply_response(0, 30, &key_a, Err("request_failed".into())),
            ApplyOutcome::Updated
        );
        let failed_earlier = state.output_for(0, &key_a, "bg-1").unwrap();
        assert_eq!(failed_earlier.error, None);
        assert_eq!(
            failed_earlier.earlier_error.as_deref(),
            Some("request_failed")
        );
        assert!(!failed_earlier.loaded_earlier);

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
        assert!(out.loaded_earlier);
        assert_eq!(out.earlier_error, None);

        // Direct stop marks stop_requested and requests a real refresh without faking Stopped.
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

        // Subagent cancel, GitHub sync, AutoFix toggle/retry, and token-0 pushes update row state.
        state.begin_cancel_subagent(0, key_a.clone(), "child-1".into(), 6);
        assert_eq!(
            state.apply_response(
                0,
                6,
                &key_a,
                Ok(json!({
                    "action": "cancelSubagent",
                    "sessionId": "child-1",
                    "requested": true
                }))
            ),
            ApplyOutcome::Updated
        );
        assert!(
            !state
                .row_for(0, &key_a)
                .unwrap()
                .cancelling_subagents
                .contains("child-1")
        );

        let pr_url = "https://github.com/Fox/Kettu/pull/42".to_owned();
        state.begin_github_sync(0, key_a.clone(), vec![pr_url.clone()], 7);
        assert_eq!(
            state.apply_response(
                0,
                7,
                &key_a,
                Ok(json!({
                    "action": "githubSync",
                    "references": [{
                        "kind": "pull",
                        "url": pr_url,
                        "title": "Fix terminal",
                        "number": 42,
                        "state": "open",
                        "head": "feat/term",
                        "base": "main",
                        "additions": 20,
                        "deletions": 5,
                        "checksState": "failing",
                        "checksPassed": 2,
                        "checksFailed": 1,
                        "checksPending": 0,
                        "autoFixEligible": true
                    }],
                    "watches": []
                }))
            ),
            ApplyOutcome::Updated
        );
        let synced_pr = state
            .row_for(0, &key_a)
            .unwrap()
            .github_refs
            .get(&pr_url)
            .unwrap();
        assert_eq!(synced_pr.title.as_deref(), Some("Fix terminal"));
        assert!(synced_pr.auto_fix_eligible);

        state.begin_autofix_toggle(0, key_a.clone(), pr_url.clone(), 8);
        assert_eq!(
            state.apply_response(
                0,
                8,
                &key_a,
                Ok(json!({
                    "action": "autofixToggle",
                    "watch": {
                        "prUrl": pr_url,
                        "phase": "watching",
                        "summary": "Watching CI",
                        "failCount": 0,
                        "attemptCount": 0,
                        "updatedAt": 100
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(
            state
                .row_for(0, &key_a)
                .unwrap()
                .autofix
                .get(&pr_url)
                .unwrap()
                .phase,
            "watching"
        );

        // Token-0 autofix push updates phase cleanly.
        assert_eq!(
            state.apply_response(
                0,
                0,
                &key_a,
                Ok(json!({
                    "action": "autofixUpdate",
                    "watch": {
                        "prUrl": pr_url,
                        "phase": "fixing",
                        "summary": "Fixing failed check",
                        "failCount": 1,
                        "attemptCount": 1,
                        "updatedAt": 200
                    }
                }))
            ),
            ApplyOutcome::Updated
        );
        assert_eq!(
            state
                .row_for(0, &key_a)
                .unwrap()
                .autofix
                .get(&pr_url)
                .unwrap()
                .phase,
            "fixing"
        );
    }

    #[test]
    fn collects_nested_descendant_subagents_and_breaks_cycles() {
        let found = collect_descendant_indices(
            "root",
            [
                (0, Some("root"), None, true),
                (1, Some("child-1"), Some("root"), false),
                (2, Some("grand-1"), Some("child-1"), false),
                (3, Some("archived-child"), Some("root"), true),
                (4, Some("foreign"), Some("other-root"), false),
                (5, Some("cycle-a"), Some("cycle-b"), false),
                (6, Some("cycle-b"), Some("cycle-a"), false),
                (7, Some("grand-2"), Some("archived-child"), false),
                (8, Some("unrelated"), None, false),
            ],
        );
        assert_eq!(found, vec![1, 2, 7]);
    }
}
