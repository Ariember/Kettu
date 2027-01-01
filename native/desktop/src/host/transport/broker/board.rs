//! Native GPUI broker board service (`service: "board"`).
//!
//! Ports `native/desktop/preview/live-board.ts`:
//! - `list`: projects bound session background tasks through strict whitelist
//!   and credential/ANSI sanitization
//! - `output`: reads paginated process/task logs with ownership & permission guards
//! - `stop`: stops owned running background commands with capability & double-stop guards
//! - `cancelSubagent`: verifies descendant ownership and cancels owned subagent sessions
//! - `githubSync`: fetches/caches PR/Issue/Stack status, tracks row watches, and
//!   returns matching AutoFix watches
//! - `autofixToggle` / `autofixRetry`: validates repository ownership & eligibility,
//!   persists `autofix_watches` in `threads.db`, and broadcasts `autofixUpdate` events

mod github;
pub(super) mod live;
use super::*;
use kettu_host_core::desktop::board::{
    self, BoardRequest, GitHubRefKind, ParsedGitHubRefUrl, PullRequestInfo, ReferenceLookup,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

const REF_CACHE_TTL_MS: i64 = 5 * 60_000;
const MAX_REF_CACHE_ENTRIES: usize = 200;

#[derive(Clone, Debug)]
pub(super) enum TaskLogSource {
    Memory { text: String, truncated: bool },
    File(PathBuf),
}

#[derive(Clone, Debug)]
pub(super) enum TaskStopControl {
    CancelFlag(Arc<AtomicBool>),
}

#[derive(Clone, Debug)]
pub(super) struct OwnedTask {
    pub(super) view: Value,
    pub(super) log: Option<TaskLogSource>,
    pub(super) stop: Option<TaskStopControl>,
}

struct CachedEntry<T> {
    at_ms: i64,
    value: T,
}

struct RowWatch {
    session_id: String,
    urls: HashSet<String>,
}

#[derive(Default)]
pub(super) struct State {
    tasks: HashMap<String, Vec<OwnedTask>>,
    stopping: HashSet<(String, String)>,
    cancelling_subagents: HashSet<String>,
    pr_cache: HashMap<String, CachedEntry<PullRequestInfo>>,
    pr_order: VecDeque<String>,
    ref_cache: HashMap<String, CachedEntry<ReferenceLookup>>,
    ref_order: VecDeque<String>,
    watched_by_row: HashMap<usize, RowWatch>,
    sync: Option<github::Worker>,
}

#[allow(dead_code)]
impl State {
    pub(super) fn detach_row(&mut self, row_id: usize) {
        self.watched_by_row.remove(&row_id);
        if let Some(worker) = &self.sync {
            worker.detach(row_id);
        }
    }

    pub(super) fn register_task(&mut self, session_id: &str, task: OwnedTask) {
        let Some(task_id) = task
            .view
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return;
        };
        let list = self.tasks.entry(session_id.to_owned()).or_default();
        if let Some(existing) = list
            .iter_mut()
            .find(|item| item.view.get("id").and_then(Value::as_str) == Some(task_id.as_str()))
        {
            *existing = task;
        } else {
            list.push(task);
        }
    }

    pub(super) fn update_task_status(
        &mut self,
        session_id: &str,
        task_id: &str,
        status: &str,
        ended_at: Option<u64>,
        summary: Option<&str>,
    ) {
        let Some(list) = self.tasks.get_mut(session_id) else {
            return;
        };
        if let Some(task) = list
            .iter_mut()
            .find(|item| item.view.get("id").and_then(Value::as_str) == Some(task_id))
        {
            if let Some(obj) = task.view.as_object_mut() {
                obj.insert("status".to_owned(), Value::String(status.to_owned()));
                obj.insert(
                    "endedAt".to_owned(),
                    ended_at.map_or(Value::Null, Value::from),
                );
                obj.insert(
                    "summary".to_owned(),
                    summary.map_or(Value::Null, |s| Value::String(s.to_owned())),
                );
            }
        }
    }

    pub(super) fn clear_session_tasks(&mut self, session_id: &str) {
        self.tasks.remove(session_id);
    }

    fn cache_pr(&mut self, url: String, pr: PullRequestInfo, now: i64) {
        self.pr_order.retain(|k| k != &url);
        self.pr_order.push_back(url.clone());
        self.pr_cache.insert(
            url,
            CachedEntry {
                at_ms: now,
                value: pr,
            },
        );
        while self.pr_cache.len() > MAX_REF_CACHE_ENTRIES {
            let Some(oldest) = self.pr_order.pop_front() else {
                break;
            };
            self.pr_cache.remove(&oldest);
        }
    }

    fn cache_ref(&mut self, url: String, found: ReferenceLookup, now: i64) -> bool {
        let changed = self
            .ref_cache
            .get(&url)
            .is_none_or(|prev| prev.value != found);
        self.ref_order.retain(|k| k != &url);
        self.ref_order.push_back(url.clone());
        self.ref_cache.insert(
            url,
            CachedEntry {
                at_ms: now,
                value: found,
            },
        );
        while self.ref_cache.len() > MAX_REF_CACHE_ENTRIES {
            let Some(oldest) = self.ref_order.pop_front() else {
                break;
            };
            self.ref_cache.remove(&oldest);
        }
        changed
    }

    fn cached_ref(&self, url: &str, now: i64) -> Option<&ReferenceLookup> {
        let entry = self.ref_cache.get(url)?;
        (now.saturating_sub(entry.at_ms) < REF_CACHE_TTL_MS).then_some(&entry.value)
    }

    fn cached_pr(&self, url: &str) -> Option<&PullRequestInfo> {
        self.pr_cache.get(url).map(|entry| &entry.value)
    }

    fn owned_task(&self, session_id: &str, task_id: &str) -> Option<&OwnedTask> {
        self.tasks
            .get(session_id)?
            .iter()
            .find(|item| item.view.get("id").and_then(Value::as_str) == Some(task_id))
    }

    pub(super) fn merged_tasks(&self, session_id: &str, stored_view: Option<&Value>) -> Vec<Value> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(owned) = self.tasks.get(session_id) {
            for item in owned {
                if let Some(id) = item.view.get("id").and_then(Value::as_str)
                    && seen.insert(id.to_owned())
                {
                    out.push(item.view.clone());
                }
            }
        }
        if let Some(raw) = stored_view
            .and_then(|v| v.get("background"))
            .and_then(Value::as_array)
        {
            for item in raw {
                if let Some(id) = item.get("id").and_then(Value::as_str)
                    && seen.insert(id.to_owned())
                {
                    out.push(item.clone());
                }
            }
        }
        out
    }

    pub(super) fn receive_github_reference(
        &mut self,
        resume: &Resume,
        responses: &Sender<Event>,
        url: &str,
        found: ReferenceLookup,
    ) -> ResultOf<()> {
        let now = now_ms();
        if let ReferenceLookup::Pull(pr) = &found {
            self.cache_pr(url.to_owned(), pr.clone(), now);
        }
        let projected = board::project_reference_lookup(url, &found);
        self.cache_ref(url.to_owned(), found, now);
        self.broadcast_github_update(resume, responses, None, url, &projected)
    }

    pub(super) fn receive_autofix_changed(
        &self,
        resume: &Resume,
        responses: &Sender<Event>,
        watch: &board::AutoFixWatch,
    ) -> ResultOf<()> {
        let projected = board::project_autofix_watch(watch);
        self.broadcast_autofix_update(resume, responses, &watch.pr_url, &projected)
    }

    fn broadcast_github_update(
        &self,
        resume: &Resume,
        responses: &Sender<Event>,
        exclude_row: Option<usize>,
        url: &str,
        projected: &Value,
    ) -> ResultOf<()> {
        for (&row_id, entry) in &self.watched_by_row {
            if exclude_row == Some(row_id) || !entry.urls.contains(url) {
                continue;
            }
            if resume.bound(row_id) != Some(entry.session_id.as_str()) {
                continue;
            }
            emit_board_event(
                responses,
                row_id,
                json!({
                    "action": "githubUpdate",
                    "reference": projected,
                }),
            )?;
        }
        Ok(())
    }

    fn broadcast_autofix_update(
        &self,
        resume: &Resume,
        responses: &Sender<Event>,
        pr_url: &str,
        projected: &Value,
    ) -> ResultOf<()> {
        for (&row_id, entry) in &self.watched_by_row {
            if !entry.urls.contains(pr_url) {
                continue;
            }
            if resume.bound(row_id) != Some(entry.session_id.as_str()) {
                continue;
            }
            emit_board_event(
                responses,
                row_id,
                json!({
                    "action": "autofixUpdate",
                    "watch": projected,
                }),
            )?;
        }
        Ok(())
    }
}

fn emit_board_event(responses: &Sender<Event>, row_id: usize, data: Value) -> ResultOf<()> {
    let frame = serde_json::from_value(json!({
        "v": VERSION,
        "op": "service",
        "id": row_id,
        "service": "board",
        "token": 0,
        "data": data,
    }))
    .map_err(|_| "Invalid local notification")?;
    emit(responses, frame)
}

fn resolve_local_agy_log_file(
    task: &Value,
    session: &board::SessionInfo,
    home: &Path,
) -> Option<PathBuf> {
    if session.acp_session_id.is_empty() || !home.is_absolute() {
        return None;
    }
    let app_data_dirs = ["antigravity-cli", "antigravity"];
    if let Some(raw_log) = task.get("logPath").and_then(Value::as_str) {
        for dir in app_data_dirs {
            if let Some(safe) = board::resolve_safe_agy_task_log_file(
                Path::new(raw_log),
                &session.acp_session_id,
                home,
                dir,
            ) && std::fs::symlink_metadata(&safe).is_ok()
            {
                return Some(safe);
            }
        }
    }
    if let Some(raw_tid) = task.get("taskId").and_then(Value::as_str) {
        for dir in app_data_dirs {
            if let Some(safe) =
                board::agy_task_log_file_from_task_id(raw_tid, &session.acp_session_id, home, dir)
                && std::fs::symlink_metadata(&safe).is_ok()
            {
                return Some(safe);
            }
        }
    }
    if let Some(task_id) = task.get("id").and_then(Value::as_str) {
        for dir in app_data_dirs {
            if let Some(safe) =
                board::agy_task_log_file_from_task_id(task_id, &session.acp_session_id, home, dir)
                && std::fs::symlink_metadata(&safe).is_ok()
            {
                return Some(safe);
            }
        }
    }
    if board::live::is_acp_agy_agent(&session.agent_id)
        && let Some(command) = task
            .get("command")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    {
        let started_at = task.get("startedAt").and_then(Value::as_u64).unwrap_or(0);
        for dir in app_data_dirs {
            if let Some(safe) = board::live::find_agy_task_log_from_transcript(
                &session.acp_session_id,
                command,
                started_at,
                home,
                dir,
            ) && std::fs::symlink_metadata(&safe).is_ok()
            {
                return Some(safe);
            }
        }
    }
    None
}

fn find_persisted_agy_completion(
    task: &Value,
    session: &board::SessionInfo,
    home: &Path,
) -> Option<board::live::AgyTaskCompletion> {
    if !board::live::is_acp_agy_agent(&session.agent_id)
        || session.acp_session_id.is_empty()
        || !home.is_absolute()
    {
        return None;
    }
    let explicit_task_id = task.get("taskId").and_then(Value::as_str).or_else(|| {
        task.get("id").and_then(Value::as_str).filter(|id| {
            id.rsplit('/')
                .next()
                .is_some_and(|s| s.starts_with("task-"))
        })
    });
    let resolved_log = resolve_local_agy_log_file(task, session, home);
    let log_path = task
        .get("logPath")
        .and_then(Value::as_str)
        .map(Path::new)
        .or(resolved_log.as_deref());
    for dir in ["antigravity-cli", "antigravity"] {
        if let Some(done) = board::live::find_agy_task_completion_from_transcript(
            &session.acp_session_id,
            explicit_task_id,
            log_path,
            home,
            dir,
        ) {
            return Some(done);
        }
    }
    None
}

fn project_registered(resume: &Resume, workspace: &Workspace, project_path: &str) -> bool {
    resume
        .projects
        .iter()
        .any(|(p, _)| workspace::same_workspace_path(p, project_path))
        || workspace
            .directory
            .available_projects(resume)
            .iter()
            .any(|(p, _)| workspace::same_workspace_path(p, project_path))
}

impl Local {
    pub(super) fn board_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        board::parse_row_id(id)?;
        let request = board::parse_request(data)?;

        let (binding, stored_view) = load_binding(path, resume, id)?;
        let Binding {
            session,
            project_path,
            read_only_bot_work,
            ..
        } = binding;
        let session_id = session.id.clone();
        self.board_live
            .sync_session(&mut self.board, &session_id, now_ms() as u64);

        match request {
            BoardRequest::List => {
                let merged = self.board.merged_tasks(&session_id, stored_view.as_ref());
                Ok(board::project_background_tasks(
                    &session_id,
                    &merged,
                    read_only_bot_work,
                    session.archived,
                ))
            }

            BoardRequest::CancelSubagent {
                session_id: target_id,
            } => {
                if session.archived {
                    return Err("session_closed");
                }
                if read_only_bot_work {
                    return Err("operation_restricted");
                }
                if !board::verify_subagent_ownership(path, &session_id, &target_id)? {
                    return Err("operation_restricted");
                }
                if !self.board.cancelling_subagents.insert(target_id.clone()) {
                    return Err("session_busy");
                }
                let result = self.execute_cancel_subagent(path, &target_id);
                self.board.cancelling_subagents.remove(&target_id);
                result?;
                Ok(json!({
                    "action": "cancelSubagent",
                    "sessionId": target_id,
                    "requested": true,
                }))
            }

            BoardRequest::GitHubSync { urls, fresh } => {
                if self.board.busy() {
                    return Err("session_busy");
                }
                // Only cached reads can run here. A failed worker launch must
                // never cause a second attempt on the broker thread.
                let batch = github::Batch::prepare(&self.board, urls, fresh);
                if batch.has_misses() {
                    return Err("request_failed");
                }
                batch.commit(
                    &mut self.board,
                    path,
                    resume,
                    id,
                    &session_id,
                    &project_path,
                    responses,
                )
            }

            BoardRequest::AutoFixToggle { url, enabled } => {
                if session.archived {
                    return Err("session_closed");
                }
                if read_only_bot_work {
                    return Err("operation_restricted");
                }
                if project_path.is_empty() {
                    return Err("operation_restricted");
                }
                if url.kind != GitHubRefKind::Pull {
                    return Err("invalid_request");
                }
                let watch = if !enabled {
                    let existing = board::autofix::get_watch(path, &url.url)?;
                    let registered = project_registered(resume, workspace, &project_path);
                    let matches_existing = existing.as_ref().is_some_and(|w| {
                        workspace::same_workspace_path(&w.project_path, &project_path)
                    });
                    if (!registered && !matches_existing)
                        || (existing.is_some() && !matches_existing)
                    {
                        return Err("operation_restricted");
                    }
                    if let Some(disabled) =
                        board::autofix::disable_existing_watch(path, &url.url, now_ms())?
                    {
                        disabled
                    } else {
                        let pr = match self.board.cached_pr(&url.url).cloned() {
                            Some(pr) => pr,
                            None => {
                                let fetched = board::github::fetch_pull_request(&url)?;
                                self.board
                                    .cache_pr(url.url.clone(), fetched.clone(), now_ms());
                                fetched
                            }
                        };
                        board::autofix::toggle_watch(path, &project_path, &pr, false, now_ms())?
                    }
                } else {
                    if !project_registered(resume, workspace, &project_path) {
                        return Err("operation_restricted");
                    }
                    if !board::github::verify_origin_matches_github_repo(
                        Path::new(&project_path),
                        &url.owner,
                        &url.repo,
                    )? {
                        return Err("invalid_request");
                    }
                    let pr = match self.board.cached_pr(&url.url).cloned() {
                        Some(pr) => pr,
                        None => {
                            let fetched = board::github::fetch_pull_request(&url)?;
                            self.board
                                .cache_pr(url.url.clone(), fetched.clone(), now_ms());
                            fetched
                        }
                    };
                    if !board::is_auto_fix_eligible(&pr) {
                        return Err("operation_restricted");
                    }
                    board::autofix::toggle_watch(path, &project_path, &pr, true, now_ms())?
                };
                self.reschedule(path);
                let projected = board::project_autofix_watch(&watch);
                self.board.broadcast_autofix_update(
                    resume,
                    responses,
                    &watch.pr_url,
                    &projected,
                )?;
                Ok(json!({
                    "action": "autofixToggle",
                    "watch": projected,
                }))
            }

            BoardRequest::AutoFixRetry { url } => {
                if session.archived {
                    return Err("session_closed");
                }
                if read_only_bot_work {
                    return Err("operation_restricted");
                }
                if url.kind != GitHubRefKind::Pull {
                    return Err("invalid_request");
                }
                let existing = board::autofix::get_watch(path, &url.url)?.ok_or("not_found")?;
                if !project_registered(resume, workspace, &existing.project_path) {
                    return Err("operation_restricted");
                }
                if !board::github::verify_origin_matches_github_repo(
                    Path::new(&existing.project_path),
                    &url.owner,
                    &url.repo,
                )? {
                    return Err("invalid_request");
                }
                let watch = board::autofix::retry_watch(path, &url.url, now_ms())?;
                self.reschedule(path);
                let projected = board::project_autofix_watch(&watch);
                self.board.broadcast_autofix_update(
                    resume,
                    responses,
                    &watch.pr_url,
                    &projected,
                )?;
                Ok(json!({
                    "action": "autofixRetry",
                    "watch": projected,
                }))
            }

            BoardRequest::Output {
                task_id,
                before_offset,
                max_bytes,
            } => {
                let mut merged = self.board.merged_tasks(&session_id, stored_view.as_ref());
                let mut task = merged
                    .iter()
                    .find(|item| item.get("id").and_then(Value::as_str) == Some(task_id.as_str()))
                    .cloned()
                    .ok_or("not_found")?;
                if !board::is_output_allowed(&task) {
                    return Err("operation_restricted");
                }
                if self
                    .board
                    .owned_task(&session_id, &task_id)
                    .is_some_and(|t| t.log.is_none())
                    && self
                        .board_live
                        .is_tracked_agy_command(&session_id, &task_id)
                    && self.board_live.reconcile_transcript_now(
                        &mut self.board,
                        &session_id,
                        now_ms() as u64,
                    )
                {
                    merged = self.board.merged_tasks(&session_id, stored_view.as_ref());
                    if let Some(updated) = merged.iter().find(|item| {
                        item.get("id").and_then(Value::as_str) == Some(task_id.as_str())
                    }) {
                        task = updated.clone();
                    }
                }
                let slice = match self
                    .board
                    .owned_task(&session_id, &task_id)
                    .and_then(|t| t.log.as_ref())
                {
                    Some(TaskLogSource::Memory { text, truncated }) => {
                        board::slice_text_as_task_log(text, before_offset, max_bytes, *truncated)
                    }
                    Some(TaskLogSource::File(log_path)) => {
                        board::read_file_log_slice(log_path, before_offset, max_bytes)?
                    }
                    None => {
                        let home = self.board_live.resolve_home();
                        if let Some(log_file) = home
                            .as_deref()
                            .and_then(|h| resolve_local_agy_log_file(&task, &session, h))
                        {
                            board::read_file_log_slice(&log_file, before_offset, max_bytes)?
                        } else if self
                            .board_live
                            .is_tracked_agy_command(&session_id, &task_id)
                            || board::live::is_acp_agy_agent(&session.agent_id)
                        {
                            board::TaskLogSlice {
                                output: String::new(),
                                start_offset: 0,
                                end_offset: 0,
                                total_bytes: 0,
                                has_earlier: false,
                            }
                        } else {
                            return Err("operation_restricted");
                        }
                    }
                };
                board::validate_task_log_slice(&slice, before_offset)?;
                let has_earlier = slice.has_earlier && slice.start_offset > 0;
                let truncated_unpaginatable = slice.has_earlier && slice.start_offset == 0;
                let mut output =
                    board::sanitize_board_text(&slice.output, true, board::MAX_OUTPUT_CHARS);
                if truncated_unpaginatable {
                    output = board::with_truncated_marker(&output, self.locale());
                }
                let mut reply = serde_json::Map::new();
                reply.insert("action".to_owned(), Value::String("output".to_owned()));
                reply.insert("taskId".to_owned(), Value::String(task_id));
                reply.insert("output".to_owned(), Value::String(output));
                reply.insert("startOffset".to_owned(), Value::from(slice.start_offset));
                reply.insert("endOffset".to_owned(), Value::from(slice.end_offset));
                reply.insert("totalBytes".to_owned(), Value::from(slice.total_bytes));
                reply.insert("hasEarlier".to_owned(), Value::Bool(has_earlier));
                if let Some(offset) = before_offset {
                    reply.insert("beforeOffset".to_owned(), Value::from(offset));
                }
                Ok(Value::Object(reply))
            }

            BoardRequest::Stop { task_id } => {
                if self
                    .board_live
                    .is_tracked_agy_command(&session_id, &task_id)
                {
                    self.board_live.reconcile_transcript_now(
                        &mut self.board,
                        &session_id,
                        now_ms() as u64,
                    );
                }
                let merged = self.board.merged_tasks(&session_id, stored_view.as_ref());
                let task = merged
                    .iter()
                    .find(|item| item.get("id").and_then(Value::as_str) == Some(task_id.as_str()))
                    .cloned()
                    .ok_or("not_found")?;
                if session.archived {
                    return Err("session_closed");
                }
                if read_only_bot_work {
                    return Err("operation_restricted");
                }
                if task.get("status").and_then(Value::as_str) != Some("running") {
                    return Err("conflict");
                }
                if !self
                    .board_live
                    .is_tracked_agy_command(&session_id, &task_id)
                    && self
                        .board_live
                        .resolve_home()
                        .as_deref()
                        .and_then(|home| find_persisted_agy_completion(&task, &session, home))
                        .is_some()
                {
                    return Err("conflict");
                }
                let capability = board::background_task_stop_capability(&task);
                if capability == "none" {
                    return Err("operation_restricted");
                }
                let stop_key = (session_id.clone(), task_id.clone());
                if !self.board.stopping.insert(stop_key.clone()) {
                    return Err("session_busy");
                }
                let result = if let Some(res) = self.board_live.request_stop(
                    &mut self.board,
                    &session_id,
                    &task_id,
                    now_ms() as u64,
                ) {
                    res
                } else if let Some(TaskStopControl::CancelFlag(flag)) = self
                    .board
                    .owned_task(&session_id, &task_id)
                    .and_then(|t| t.stop.clone())
                {
                    flag.store(true, Ordering::Release);
                    Ok(())
                } else if capability == "ask_agent" {
                    if self.turns.owns(&session_id) {
                        Err("session_busy")
                    } else {
                        let prompt_text = self
                            .board_live
                            .cancel_prompt(&session_id, &task_id)
                            .unwrap_or_else(|| board::default_cancel_task_prompt(&task));
                        let command = CommandLine {
                            v: VERSION,
                            id,
                            request: Request::Prompt {
                                text: crate::composer::Submission::plain(prompt_text),
                            },
                        };
                        let (_tx, rx) = bounded(1);
                        let mut inbox = Inbox {
                            requests: &rx,
                            responses,
                            queued: VecDeque::new(),
                        };
                        match self.turn_command(path, resume, &command, workspace, &mut inbox) {
                            Some(replies) if replies.is_empty() => Ok(()),
                            _ => Err("prompt_failed"),
                        }
                    }
                } else {
                    // Never kill arbitrary PIDs from logs or persisted metadata without
                    // an owned task handle.
                    Err("operation_restricted")
                };
                self.board.stopping.remove(&stop_key);
                result?;
                Ok(json!({
                    "action": "stop",
                    "taskId": task_id,
                    "capability": capability,
                    "requested": true,
                }))
            }
        }
    }

    fn execute_cancel_subagent(&mut self, path: &Path, target_id: &str) -> ResultOf<()> {
        if self.turns.owns(target_id) {
            return self.turns.cancel_session(target_id);
        }
        if board::is_session_running_in_profile(path, target_id)? {
            return Err("cancel_failed");
        }
        // Target is a verified existing descendant that is not running; matches
        // `SessionManager.cancel` no-op semantics for idle sessions.
        Ok(())
    }
}

#[derive(PartialEq)]
struct Binding {
    session: board::SessionInfo,
    epoch: Value,
    project_path: String,
    read_only_bot_work: bool,
}

fn load_binding(path: &Path, resume: &Resume, id: usize) -> ResultOf<(Binding, Option<Value>)> {
    let session_id = resume.bound(id).ok_or("session_not_started")?.to_owned();
    let session = board::load_session_info(path, &session_id)?.ok_or("session_not_started")?;
    let stored_view = board::load_stored_session_view(path, &session_id)?;

    if let Some(view_id) = stored_view
        .as_ref()
        .and_then(|v| v.get("id"))
        .and_then(Value::as_str)
        && view_id != session_id
    {
        return Err("conflict");
    }

    let effective_origin = stored_view
        .as_ref()
        .and_then(|v| v.get("origin"))
        .and_then(Value::as_str)
        .unwrap_or(session.origin.as_str());
    let effective_bot = stored_view
        .as_ref()
        .and_then(|v| v.get("bot"))
        .filter(|v| v.is_object())
        .or(session.bot.as_ref());
    let read_only_bot_work = board::is_read_only_bot_work(Some(effective_origin), effective_bot);
    let project_path = stored_view
        .as_ref()
        .and_then(|v| v.get("projectPath"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or(session.project_path.as_deref())
        .unwrap_or("")
        .to_owned();
    let epoch = resume
        .rows
        .get(&id.to_string())
        .ok_or("session_not_started")?["epoch"]
        .clone();
    Ok((
        Binding {
            session,
            epoch,
            project_path,
            read_only_bot_work,
        },
        stored_view,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct BoardBroker {
        local: Local,
        resume: Resume,
        workspace: Workspace,
        responses: Sender<Event>,
        events: Receiver<Event>,
        project: PathBuf,
        path: PathBuf,
        _lock: ProfileLock,
        _parent: tempfile::TempDir,
    }

    impl BoardBroker {
        fn new(sessions: Value) -> Self {
            let parent = tempfile::tempdir().unwrap();
            let project = parent.path().join("repo");
            fs::create_dir_all(project.join(".git")).unwrap();
            fs::write(
                project.join(".git/config"),
                "[remote \"origin\"]\n\turl = https://github.com/Fox/Kettu.git\n",
            )
            .unwrap();
            let path = resolve_profile(Some(parent.path()), false).unwrap();
            let lock = ProfileLock::acquire(&path).unwrap();
            fs::create_dir_all(path.join("state")).unwrap();
            fs::write(
                path.join("state/projects.json"),
                serde_json::to_vec(&json!({
                    "version": 1,
                    "projects": [{
                        "path": project,
                        "name": "Kettu",
                        "addedAt": 100,
                        "lastOpenedAt": 100
                    }]
                }))
                .unwrap(),
            )
            .unwrap();
            fs::write(
                path.join("state/sessions.json"),
                serde_json::to_vec(&json!({
                    "version": 1,
                    "sessions": sessions
                }))
                .unwrap(),
            )
            .unwrap();
            let local = Local::load(Target::Live { zh: false }, &path).unwrap();
            let (responses, events) = async_channel::unbounded();
            let mut resume = Resume::new(None);
            resume
                .projects
                .push((project.to_string_lossy().into_owned(), "p1".into()));
            for entry in sessions.as_array().into_iter().flatten() {
                if let Some(id) = entry["id"].as_str() {
                    resume.sessions.push((id.to_owned(), format!("h-{id}")));
                }
            }
            let workspace = Workspace::new(&responses, Workspace::terminals(&responses));
            Self {
                local,
                resume,
                workspace,
                responses,
                events,
                project,
                path,
                _lock: lock,
                _parent: parent,
            }
        }

        fn bind_row(&mut self, row_id: usize, session_id: &str) {
            self.resume.rows.insert(
                row_id.to_string(),
                json!({ "op": "open", "id": row_id, "epoch": 1, "session": session_id }),
            );
        }

        fn call(&mut self, row_id: usize, data: Value) -> ResultOf<Value> {
            self.local.board_service(
                &self.path,
                &mut self.resume,
                row_id,
                &data,
                &mut self.workspace,
                &self.responses,
            )
        }
    }

    #[test]
    fn list_output_pagination_and_stop_enforce_ownership_and_permissions() {
        let secret = "sk-live-secret-token-1234567890abcdef";
        let sessions = json!([
            {
                "id": "session-1",
                "projectPath": "",
                "origin": "user",
                "parentId": null,
                "archivedAt": null,
                "agentId": "codex",
                "acpSessionId": "acp-1"
            },
            {
                "id": "bot-private",
                "projectPath": "",
                "origin": "bot_work",
                "bot": { "botId": "b1", "role": "work", "visibility": "bot_private" },
                "parentId": null,
                "archivedAt": null,
                "agentId": "codex",
                "acpSessionId": "acp-2"
            },
            {
                "id": "archived-1",
                "projectPath": "",
                "origin": "user",
                "parentId": null,
                "archivedAt": 9999,
                "agentId": "codex",
                "acpSessionId": "acp-3"
            }
        ]);
        let mut broker = BoardBroker::new(sessions);
        // Unbound row fails with session_not_started.
        assert_eq!(
            broker.call(0, json!({"action": "list"})),
            Err("session_not_started")
        );

        broker.bind_row(0, "session-1");
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let log_text = format!(
            "{}\n\x1b[31mError\x1b[0m API_KEY={secret}\nAuthorization: Bearer supersecrettokenvalue\n",
            "x".repeat(1500)
        );
        broker.local.board.register_task(
            "session-1",
            OwnedTask {
                view: json!({
                    "id": "bg-1",
                    "kind": "shell",
                    "title": "\x1b[32mDev server\x1b[0m",
                    "command": format!("pnpm dev --token {secret}"),
                    "status": "running",
                    "startedAt": 1000,
                    "endedAt": null,
                    "summary": null,
                    "entryId": "entry-1",
                    "stopCapability": "process_tree",
                    "outputReadable": true,
                    "daemon": true
                }),
                log: Some(TaskLogSource::Memory {
                    text: log_text,
                    truncated: false,
                }),
                stop: Some(TaskStopControl::CancelFlag(cancel_flag.clone())),
            },
        );
        broker.local.board.register_task(
            "session-1",
            OwnedTask {
                view: json!({
                    "id": "bg-sched",
                    "kind": "other",
                    "title": "Cron check",
                    "status": "running",
                    "startedAt": 900,
                    "endedAt": null,
                    "summary": null,
                    "stopCapability": "ask_agent",
                    "outputReadable": true,
                    "schedule": { "mode": "cron", "cron": "0 * * * *" }
                }),
                log: None,
                stop: None,
            },
        );

        let list = broker.call(0, json!({"action": "list"})).unwrap();
        assert_eq!(list["action"], "list");
        assert_eq!(list["totalTasks"], 2);
        assert_eq!(list["tasks"][0]["id"], "bg-1");
        assert_eq!(list["tasks"][0]["title"], "Dev server");
        assert!(!list.to_string().contains(secret));
        assert_eq!(list["tasks"][1]["kind"], "cron");
        assert_eq!(list["tasks"][1]["outputReadable"], false);

        // Output reads tail, strips ANSI, masks secrets, never leaks logPath, supports pagination.
        let tail = broker
            .call(
                0,
                json!({"action": "output", "taskId": "bg-1", "maxBytes": 1024}),
            )
            .unwrap();
        assert_eq!(tail["action"], "output");
        assert!(tail.get("logPath").is_none());
        assert_eq!(tail["hasEarlier"], true);
        let out_str = tail["output"].as_str().unwrap();
        assert!(!out_str.contains(secret));
        assert!(!out_str.contains("supersecrettokenvalue"));
        assert!(!out_str.contains('\x1b'));
        assert!(out_str.contains("API_KEY=[REDACTED]"));

        let start_offset = tail["startOffset"].as_u64().unwrap();
        let prev = broker
            .call(
                0,
                json!({
                    "action": "output",
                    "taskId": "bg-1",
                    "beforeOffset": start_offset,
                    "maxBytes": 2048
                }),
            )
            .unwrap();
        assert_eq!(prev["startOffset"], 0);
        assert_eq!(prev["hasEarlier"], false);
        assert_eq!(prev["beforeOffset"], start_offset);

        // Forged taskId and scheduled output are rejected.
        assert_eq!(
            broker.call(0, json!({"action": "output", "taskId": "forged"})),
            Err("not_found")
        );
        assert_eq!(
            broker.call(0, json!({"action": "output", "taskId": "bg-sched"})),
            Err("operation_restricted")
        );

        // Stop cancels owned task and blocks confirmed: false.
        assert_eq!(
            broker.call(
                0,
                json!({"action": "stop", "taskId": "bg-1", "confirmed": false})
            ),
            Err("operation_restricted")
        );
        let stopped = broker
            .call(0, json!({"action": "stop", "taskId": "bg-1"}))
            .unwrap();
        assert_eq!(
            stopped,
            json!({
                "action": "stop",
                "taskId": "bg-1",
                "capability": "process_tree",
                "requested": true
            })
        );
        assert!(cancel_flag.load(Ordering::Acquire));

        // bot_private is watch-only (read ok, stop blocked); archived denies stop with session_closed.
        broker.bind_row(1, "bot-private");
        broker.local.board.register_task(
            "bot-private",
            OwnedTask {
                view: json!({
                    "id": "bg-bot",
                    "kind": "shell",
                    "title": "Bot task",
                    "status": "running",
                    "startedAt": 1000,
                    "endedAt": null,
                    "summary": null,
                    "stopCapability": "native",
                    "outputReadable": true
                }),
                log: Some(TaskLogSource::Memory {
                    text: "hello\n".into(),
                    truncated: false,
                }),
                stop: Some(TaskStopControl::CancelFlag(Arc::new(AtomicBool::new(
                    false,
                )))),
            },
        );
        let bot_list = broker.call(1, json!({"action": "list"})).unwrap();
        assert_eq!(bot_list["tasks"][0]["stopCapability"], "none");
        assert!(
            broker
                .call(1, json!({"action": "output", "taskId": "bg-bot"}))
                .is_ok()
        );
        assert_eq!(
            broker.call(1, json!({"action": "stop", "taskId": "bg-bot"})),
            Err("operation_restricted")
        );

        broker.bind_row(2, "archived-1");
        broker.local.board.register_task(
            "archived-1",
            OwnedTask {
                view: json!({
                    "id": "bg-arch",
                    "kind": "shell",
                    "title": "Old task",
                    "status": "running",
                    "startedAt": 1000,
                    "endedAt": null,
                    "summary": null,
                    "stopCapability": "native",
                    "outputReadable": true
                }),
                log: None,
                stop: None,
            },
        );
        assert_eq!(
            broker.call(2, json!({"action": "stop", "taskId": "bg-arch"})),
            Err("session_closed")
        );
    }

    #[test]
    fn github_sync_cannot_publish_across_a_reopened_row() {
        let mut broker =
            BoardBroker::new(json!([{"id":"session-1","origin":"user","agentId":"codex"}]));
        broker.bind_row(0, "session-1");
        let url = "https://github.com/Fox/Kettu/pull/42";
        let (binding, _) = load_binding(&broker.path, &broker.resume, 0).unwrap();
        broker.local.board.sync = Some(github::Worker::completed(
            0,
            binding,
            board::parse_github_ref_url_str(url).unwrap(),
        ));
        assert_eq!(
            broker.call(0, json!({"action":"githubSync","urls":[url],"fresh":true})),
            Err("session_busy")
        );
        broker.resume.rows.get_mut("0").unwrap()["epoch"] = json!(2);
        broker
            .local
            .poll_board(&broker.path, &broker.resume, &broker.responses)
            .unwrap();
        let Update::Service(frame) = broker.events.try_recv().unwrap().unwrap().update else {
            panic!("missing sync reply")
        };
        assert_eq!(frame.service_reply(), (7, Err("conflict".to_owned())));
        assert!(!broker.local.board.busy());
        assert!(broker.local.board.watched_by_row.is_empty());
        assert!(broker.local.board.ref_cache.is_empty());
    }

    #[test]
    fn cancel_subagent_and_autofix_broadcast_events_to_watched_rows() {
        let mut broker = BoardBroker::new(json!([]));
        let proj = broker.project.to_string_lossy().into_owned();
        let sessions = json!([
            {
                "id": "root-1",
                "projectPath": proj,
                "origin": "user",
                "parentId": null,
                "archivedAt": null,
                "agentId": "codex",
                "acpSessionId": "acp-r"
            },
            {
                "id": "child-1",
                "projectPath": proj,
                "origin": "subagent",
                "parentId": "root-1",
                "archivedAt": null,
                "agentId": "codex",
                "acpSessionId": "acp-c"
            },
            {
                "id": "foreign-1",
                "projectPath": proj,
                "origin": "subagent",
                "parentId": "other-root",
                "archivedAt": null,
                "agentId": "codex",
                "acpSessionId": "acp-f"
            }
        ]);
        fs::write(
            broker.path.join("state/sessions.json"),
            serde_json::to_vec(&json!({"version": 1, "sessions": sessions})).unwrap(),
        )
        .unwrap();
        for sid in ["root-1", "child-1", "foreign-1"] {
            broker
                .resume
                .sessions
                .push((sid.into(), format!("h-{sid}")));
        }
        broker.bind_row(0, "root-1");

        // Subagent cancel checks parent ownership strictly.
        assert_eq!(
            broker.call(
                0,
                json!({"action": "cancelSubagent", "sessionId": "foreign-1"})
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            broker.call(
                0,
                json!({"action": "cancelSubagent", "sessionId": "root-1"})
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            broker
                .call(
                    0,
                    json!({"action": "cancelSubagent", "sessionId": "child-1"})
                )
                .unwrap(),
            json!({
                "action": "cancelSubagent",
                "sessionId": "child-1",
                "requested": true
            })
        );

        // Seed PR cache & watched row, then exercise autofixToggle + autofixRetry + token-0 events.
        let pr_url = "https://github.com/Fox/Kettu/pull/42".to_owned();
        let pr = PullRequestInfo {
            url: pr_url.clone(),
            owner: "Fox".into(),
            repo: "Kettu".into(),
            number: 42,
            title: "Fix board".into(),
            state: "open".into(),
            cross_repository: false,
            head: "feat/board".into(),
            base: "main".into(),
            head_oid: Some("abc123".into()),
            checks_state: "failing".into(),
            checks_passed: 2,
            checks_failed: 1,
            checks_pending: 0,
            checks_runs_count: 3,
            review: None,
            mergeable: "clean".into(),
            additions: 10,
            deletions: 2,
            updated_at: 5000,
        };
        broker.local.board.cache_pr(pr_url.clone(), pr, now_ms());
        broker.local.board.watched_by_row.insert(
            0,
            RowWatch {
                session_id: "root-1".into(),
                urls: HashSet::from([pr_url.clone()]),
            },
        );

        let toggled = broker
            .call(
                0,
                json!({"action": "autofixToggle", "url": pr_url, "enabled": true}),
            )
            .unwrap();
        assert_eq!(toggled["action"], "autofixToggle");
        assert_eq!(toggled["watch"]["phase"], "watching");

        // Token-0 autofixUpdate event was emitted to watched row 0.
        let ev = broker.events.try_recv().unwrap().unwrap();
        assert!(matches!(ev.update, Update::Service(_)));

        let retried = broker
            .call(0, json!({"action": "autofixRetry", "url": pr_url}))
            .unwrap();
        assert_eq!(retried["action"], "autofixRetry");
        assert_eq!(retried["watch"]["phase"], "watching");
        assert!(broker.events.try_recv().is_ok());

        let disabled = broker
            .call(
                0,
                json!({"action": "autofixToggle", "url": pr_url, "enabled": false}),
            )
            .unwrap();
        assert_eq!(disabled["watch"]["phase"], "idle");
    }

    #[test]
    fn output_stop_cancel_subagent_and_autofix_return_domain_errors_without_fallback() {
        let mut broker = BoardBroker::new(json!([]));
        let proj = broker.project.to_string_lossy().into_owned();
        let other_proj = broker._parent.path().join("other-repo");
        fs::create_dir_all(other_proj.join(".git")).unwrap();
        let home = tempfile::tempdir().unwrap();
        let acp_sid = "acp-persisted";
        let sessions = json!([
            {
                "id": "codex-1",
                "projectPath": proj,
                "origin": "user",
                "parentId": null,
                "archivedAt": null,
                "agentId": "codex",
                "acpSessionId": ""
            },
            {
                "id": "child-running",
                "projectPath": proj,
                "origin": "subagent",
                "parentId": "codex-1",
                "archivedAt": null,
                "agentId": "codex",
                "acpSessionId": ""
            },
            {
                "id": "agy-persisted",
                "projectPath": other_proj.to_string_lossy(),
                "origin": "user",
                "parentId": null,
                "archivedAt": null,
                "agentId": "antigravity",
                "acpSessionId": acp_sid
            }
        ]);
        fs::write(
            broker.path.join("state/sessions.json"),
            serde_json::to_vec(&json!({"version": 1, "sessions": sessions})).unwrap(),
        )
        .unwrap();
        for sid in ["codex-1", "child-running", "agy-persisted"] {
            broker
                .resume
                .sessions
                .push((sid.into(), format!("h-{sid}")));
        }
        broker
            .local
            .board_live
            .set_home_override(home.path().to_path_buf());
        broker.bind_row(0, "codex-1");
        broker.bind_row(1, "agy-persisted");

        // Non-agy task without an owned log or stop handle returns operation_restricted.
        broker.local.board.register_task(
            "codex-1",
            OwnedTask {
                view: json!({
                    "id": "bg-unowned",
                    "kind": "shell",
                    "title": "External task",
                    "status": "running",
                    "startedAt": 1000,
                    "endedAt": null,
                    "summary": null,
                    "stopCapability": "native",
                    "outputReadable": true
                }),
                log: None,
                stop: None,
            },
        );
        assert_eq!(
            broker.call(0, json!({"action": "output", "taskId": "bg-unowned"})),
            Err("operation_restricted")
        );
        assert_eq!(
            broker.call(0, json!({"action": "stop", "taskId": "bg-unowned"})),
            Err("operation_restricted")
        );

        // ask_agent stop with no live thread/agent returns prompt_failed (never fakes success).
        broker.local.board.register_task(
            "codex-1",
            OwnedTask {
                view: json!({
                    "id": "bg-cron",
                    "kind": "other",
                    "title": "Nightly check",
                    "status": "running",
                    "startedAt": 1000,
                    "endedAt": null,
                    "summary": null,
                    "stopCapability": "ask_agent",
                    "outputReadable": false,
                    "schedule": { "mode": "cron", "cron": "0 * * * *" }
                }),
                log: None,
                stop: None,
            },
        );
        assert_eq!(
            broker.call(0, json!({"action": "stop", "taskId": "bg-cron"})),
            Err("prompt_failed")
        );

        // Persisted agy task resolves its safe log from transcript.jsonl and reconciles completion.
        let safe_log = board::agy_task_log_file_from_task_id(
            "acp-persisted/task-99",
            acp_sid,
            home.path(),
            "antigravity-cli",
        )
        .unwrap();
        fs::create_dir_all(safe_log.parent().unwrap()).unwrap();
        fs::write(&safe_log, "persisted ok\n").unwrap();
        let transcript = home
            .path()
            .join(".gemini/antigravity-cli/brain")
            .join(acp_sid)
            .join(".system_generated/logs/transcript.jsonl");
        fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let log_url = format!(
            "file:///{}",
            safe_log
                .to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        fs::write(
            &transcript,
            format!(
                "{}\n{}\n",
                json!({
                    "content": format!("Task Description: cargo watch\ntask id: acp-persisted/task-99\nTask logs are available at: {log_url}")
                }),
                json!({
                    "content": "Task id \"acp-persisted/task-99\" finished with result:\nCommand exited with code 0.\n"
                }),
            ),
        )
        .unwrap();
        broker.local.board.register_task(
            "agy-persisted",
            OwnedTask {
                view: json!({
                    "id": "call-persisted",
                    "kind": "shell",
                    "title": "Watch",
                    "command": "cargo watch",
                    "status": "running",
                    "startedAt": 1000,
                    "endedAt": null,
                    "summary": null,
                    "stopCapability": "process_tree",
                    "outputReadable": true
                }),
                log: None,
                stop: None,
            },
        );
        let agy_out = broker
            .call(1, json!({"action": "output", "taskId": "call-persisted"}))
            .unwrap();
        assert_eq!(agy_out["output"], "persisted ok\n");
        assert_eq!(
            broker.call(1, json!({"action": "stop", "taskId": "call-persisted"})),
            Err("conflict")
        );

        // Unowned running subagent recorded in running-sessions.json returns cancel_failed.
        fs::write(
            broker.path.join("state/running-sessions.json"),
            serde_json::to_vec(&json!({"version": 1, "sessions": ["child-running"]})).unwrap(),
        )
        .unwrap();
        assert_eq!(
            broker.call(
                0,
                json!({"action": "cancelSubagent", "sessionId": "child-running"})
            ),
            Err("cancel_failed")
        );

        // AutoFix disable works offline from threads.db even with empty PR cache,
        // while cross-project disable and non-PR retry are rejected.
        let pr_url = "https://github.com/Fox/Kettu/pull/77".to_owned();
        let pr = PullRequestInfo {
            url: pr_url.clone(),
            owner: "Fox".into(),
            repo: "Kettu".into(),
            number: 77,
            title: "Offline autofix".into(),
            state: "open".into(),
            cross_repository: false,
            head: "feat/af".into(),
            base: "main".into(),
            head_oid: Some("112233".into()),
            checks_state: "failing".into(),
            checks_passed: 0,
            checks_failed: 1,
            checks_pending: 0,
            checks_runs_count: 1,
            review: None,
            mergeable: "clean".into(),
            additions: 1,
            deletions: 1,
            updated_at: 9000,
        };
        broker.local.board.cache_pr(pr_url.clone(), pr, now_ms());
        let enabled = broker
            .call(
                0,
                json!({"action": "autofixToggle", "url": pr_url, "enabled": true}),
            )
            .unwrap();
        assert_eq!(enabled["watch"]["phase"], "watching");

        assert_eq!(
            broker.call(
                0,
                json!({"action": "autofixRetry", "url": "https://github.com/Fox/Kettu/issues/77"})
            ),
            Err("invalid_request")
        );

        // Different unregistered project cannot disable another project's watch.
        assert_eq!(
            broker.call(
                1,
                json!({"action": "autofixToggle", "url": pr_url, "enabled": false})
            ),
            Err("operation_restricted")
        );

        // Clearing PR cache still allows disabling the existing watch offline.
        broker.local.board.pr_cache.clear();
        let disabled = broker
            .call(
                0,
                json!({"action": "autofixToggle", "url": pr_url, "enabled": false}),
            )
            .unwrap();
        assert_eq!(disabled["watch"]["phase"], "idle");
    }
}
