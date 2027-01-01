//! Native Rust broker adapter for side chat (`Request::SideAsk`, `SideStop`,
//! `SideClear`, `SideUnqueue`) and live Codex running-turn steering + queue
//! priority, matching `native/desktop/preview/side.ts` and
//! `src/agent-host/sessions/side-questions.ts`.
//!
//! Runs side-chat turns on dedicated worker threads through `runtime::Turn`,
//! wakes the broker via `self.turns.wake.try_send(Next::Tick)`, and settles
//! transcript updates and persistence solely on the broker thread via `poll_side`.

use super::*;
use kettu_host_core::desktop::{
    runtime::{self, Outcome, Turn},
    sideagents::{self, BoundSession},
    sidechat::{
        self, PendingBlob, SIDE_ENTRIES, SIDE_QUEUE_MAX, SIDE_STEPS_MAX, SIDE_TEXT_THROTTLE_MS,
        SIDE_TIMEOUT_MS, SessionSideMeta, SideEntry, SideImage, SideImageInput, SideQueuedItem,
        SideSteer, SideStep, StoredSideChat,
    },
};
use std::sync::mpsc;

const MAX_DRAIN_PER_POLL: usize = 256;

enum WorkerMsg {
    Event(runtime::Event),
    End(ResultOf<Outcome>),
}

struct PendingSteer {
    queued_item_id: Option<String>,
    question: String,
    quote: Option<String>,
    images: Vec<SideImage>,
    agent_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    fast: Option<bool>,
}

struct ActiveSideRun {
    entry_id: String,
    agent_id: String,
    model: Option<String>,
    effort: Option<String>,
    fast: Option<bool>,
    controls: mpsc::Sender<runtime::Input>,
    events: Receiver<WorkerMsg>,
    worker: Option<thread::JoinHandle<()>>,
    _temp_images: Option<tempfile::TempDir>,
    can_steer: bool,
    pending_steer: Option<PendingSteer>,
    stopped: bool,
    started_at: Instant,
    last_emit: Instant,
    dirty_text: bool,
}

impl ActiveSideRun {
    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.can_steer = false;
        let _ = self.controls.send(runtime::Input::Cancel);
    }

    fn join_worker(&mut self) {
        self.events.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for ActiveSideRun {
    fn drop(&mut self) {
        self.stop();
        self.join_worker();
    }
}

struct SessionSideState {
    own_agent_id: String,
    route: String,
    stored: StoredSideChat,
    saved: StoredSideChat,
    queue: VecDeque<SideQueuedItem>,
    cleared: Option<Vec<SideEntry>>,
    active: Option<ActiveSideRun>,
}

impl SessionSideState {
    fn save(
        &mut self,
        path: &Path,
        session: &str,
        replacement: Option<&StoredSideChat>,
        blobs: &[PendingBlob],
        now: i64,
    ) -> ResultOf<()> {
        let next = replacement.unwrap_or(&self.stored);
        sidechat::persist_side_chat_cas(
            path,
            session,
            &self.own_agent_id,
            &self.saved,
            next,
            blobs,
            now,
        )?;
        self.saved.clone_from(next);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct State {
    sessions: HashMap<String, SessionSideState>,
}

impl State {
    pub(super) fn busy(&self) -> bool {
        self.sessions.values().any(|s| s.active.is_some())
    }

    pub(super) fn owns(&self, session: &str) -> bool {
        self.sessions
            .get(session)
            .is_some_and(|s| s.active.is_some() || !s.queue.is_empty())
    }

    #[cfg(test)]
    fn has_queued(&self, session_id: &str, entry: &str) -> bool {
        self.sessions
            .get(session_id)
            .is_some_and(|s| s.queue.iter().any(|item| item.id == entry))
    }

    #[allow(dead_code)]
    pub(super) fn invalidate_session(&mut self, session_id: &str) {
        if let Some(mut state) = self.sessions.remove(session_id) {
            state.queue.clear();
            state.cleared = None;
            if let Some(mut active) = state.active.take() {
                active.stop();
                active.join_worker();
            }
        }
    }

    #[allow(dead_code)]
    pub(super) fn shutdown(&mut self) {
        for (_, mut state) in self.sessions.drain() {
            state.queue.clear();
            if let Some(mut active) = state.active.take() {
                active.stop();
                active.join_worker();
            }
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct SidePlan {
    turn: Turn,
    temp_images: Option<tempfile::TempDir>,
    route: String,
    saw: Option<sidechat::SideSaw>,
}

fn bound_row_for(resume: &Resume, session_id: &str) -> Option<(usize, u32)> {
    if !resume.has_session(session_id) {
        return None;
    }
    resume.rows.iter().find_map(|(k, row)| {
        if row["op"] == "open" && row["session"] == session_id {
            let id = k.parse::<usize>().ok()?;
            let epoch = u32::try_from(row["epoch"].as_u64()?).ok()?;
            (epoch > 0).then_some((id, epoch))
        } else {
            None
        }
    })
}

fn row_epoch(resume: &Resume, id: usize) -> Option<u32> {
    let row = resume.rows.get(&id.to_string())?;
    if row["op"] != "open" {
        return None;
    }
    let epoch = u32::try_from(row["epoch"].as_u64()?).ok()?;
    (epoch > 0).then_some(epoch)
}

fn side_ack(id: usize, epoch: u32, token: u32, ok: bool) -> Response {
    Response {
        v: VERSION,
        update: Update::SideAck {
            id,
            epoch: Some(epoch),
            token,
            ok,
        },
    }
}

fn side_failure(action: &str, id: usize, token: u32, error: &'static str) -> Option<Response> {
    serde_json::from_value(json!({
        "v": VERSION,
        "op": "failure",
        "action": action,
        "id": id,
        "token": token,
        "error": error,
    }))
    .ok()
}

fn build_side_response(id: usize, epoch: u32, state: &SessionSideState) -> ResultOf<Response> {
    let can_steer = state.active.as_ref().is_some_and(|run| run.can_steer);
    let queue_slice: Vec<SideQueuedItem> = state.queue.iter().cloned().collect();
    let chat = sidechat::project_wire_chat(
        &state.stored,
        &state.own_agent_id,
        &state.route,
        &queue_slice,
        can_steer,
    );
    serde_json::from_value(json!({
        "v": VERSION,
        "op": "side",
        "id": id,
        "epoch": epoch,
        "chat": chat,
    }))
    .map_err(|_| "snapshot_failed")
}

fn side_mode_for(agent_id: &str) -> Option<&'static str> {
    match sidechat::agent_harness(agent_id) {
        "codex" => Some("read-only"),
        "antigravity" => Some("default"),
        _ => None,
    }
}

fn refusal_option_id(options: &[Value]) -> String {
    for opt in options {
        let kind = opt.get("kind").and_then(Value::as_str).unwrap_or("");
        if matches!(kind, "reject_once" | "reject_always")
            && let Some(id) = opt
                .get("id")
                .and_then(Value::as_str)
                .or_else(|| opt.get("optionId").and_then(Value::as_str))
        {
            return id.to_owned();
        }
    }
    for opt in options {
        if let Some(id) = opt
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| opt.get("optionId").and_then(Value::as_str))
            && matches!(id, "cancel" | "decline" | "dismiss" | "reject_permissions")
        {
            return id.to_owned();
        }
    }
    "cancel".to_owned()
}

fn infer_step_kind(title: &str) -> &'static str {
    let lower = title.to_ascii_lowercase();
    if lower.contains("read") || lower.contains("view") || lower.contains("open") {
        "read"
    } else if lower.contains("search")
        || lower.contains("grep")
        || lower.contains("find")
        || lower.contains("web")
    {
        "search"
    } else if lower.contains("run") || lower.contains("exec") || lower.contains("shell") {
        "run"
    } else {
        "other"
    }
}

fn convert_wire_images(images: &[crate::sidechat::SideImageInput]) -> Vec<SideImageInput> {
    images
        .iter()
        .map(|img| SideImageInput {
            mime_type: img.mime_type.clone(),
            data: img.data.clone(),
            blob: img.blob.clone(),
            name: img.name.clone(),
            thumb: img.thumb.clone(),
        })
        .collect()
}

fn spawn_side_worker(
    turn: Turn,
    wake: Sender<Next>,
) -> ResultOf<(
    mpsc::Sender<runtime::Input>,
    Receiver<WorkerMsg>,
    thread::JoinHandle<()>,
)> {
    let (controls_tx, controls_rx) = mpsc::channel();
    let worker_controls = controls_tx.clone();
    let (output_tx, output_rx) = bounded(64);
    let handle = thread::Builder::new()
        .name("desktop-sidechat".into())
        .spawn(move || {
            let publish = |msg: WorkerMsg| -> ResultOf<()> {
                output_tx.send_blocking(msg).map_err(|_| DISCONNECTED)?;
                let _ = wake.try_send(Next::Tick);
                Ok(())
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                turn.drive(controls_rx, |event| match event {
                    runtime::Event::Permission {
                        request, options, ..
                    } => {
                        let option = refusal_option_id(&options);
                        let _ = worker_controls.send(runtime::Input::Choice { request, option });
                        Ok(())
                    }
                    other => publish(WorkerMsg::Event(other)),
                })
            }))
            .unwrap_or(Err("agent_disconnected"));
            let _ = publish(WorkerMsg::End(result));
        })
        .map_err(|_| "agent_unavailable")?;
    Ok((controls_tx, output_rx, handle))
}

fn apply_steer_accepted(
    state: &mut SessionSideState,
    entry_id: &str,
    pending: PendingSteer,
) -> bool {
    if let Some(qid) = &pending.queued_item_id
        && let Some(pos) = state.queue.iter().position(|item| item.id == *qid)
    {
        state.queue.remove(pos);
    }
    let Some(entry) = state.stored.entries.iter_mut().find(|e| e.id == entry_id) else {
        return false;
    };
    let steer_id = sidechat::new_side_id().unwrap_or_else(|_| format!("steer-{}", now_ms()));
    entry.steers.push(SideSteer {
        id: steer_id,
        question: pending.question,
        quote: pending.quote,
        images: pending.images,
        at: now_ms(),
    });
    true
}

fn apply_steer_fallback(state: &mut SessionSideState, pending: PendingSteer) -> bool {
    if let Some(qid) = &pending.queued_item_id {
        if let Some(pos) = state.queue.iter().position(|item| item.id == *qid) {
            if pos > 0
                && let Some(item) = state.queue.remove(pos)
            {
                state.queue.push_front(item);
            }
            return true;
        }
        return false;
    }
    if state.queue.len() >= SIDE_QUEUE_MAX {
        return false;
    }
    let id = sidechat::new_side_id().unwrap_or_else(|_| format!("q-{}", now_ms()));
    state.queue.push_back(SideQueuedItem {
        id,
        question: pending.question,
        quote: pending.quote,
        images: pending.images,
        agent_id: pending.agent_id,
        model: pending.model,
        effort: pending.effort,
        fast: pending.fast,
        queued_at: now_ms(),
    });
    true
}

fn move_queue_item_to_front(queue: &mut VecDeque<SideQueuedItem>, entry: &str) -> bool {
    let Some(pos) = queue.iter().position(|item| item.id == entry) else {
        return false;
    };
    if pos > 0
        && let Some(item) = queue.remove(pos)
    {
        queue.push_front(item);
    }
    true
}

fn apply_worker_stream_event(state: &mut SessionSideState, event: runtime::Event) -> (bool, bool) {
    let mut emit_side = false;
    let mut persist = false;
    let Some((active_entry_id, stopped)) = state
        .active
        .as_ref()
        .map(|a| (a.entry_id.clone(), a.stopped))
    else {
        return (false, false);
    };

    match event {
        runtime::Event::TurnRef(_) => {
            if let Some(active) = state.active.as_mut()
                && !active.stopped
                && sidechat::is_codex_agent(&active.agent_id)
                && !active.can_steer
            {
                active.can_steer = true;
                emit_side = true;
            }
        }
        runtime::Event::Text(delta) => {
            if !stopped && !delta.is_empty() {
                if let Some(entry) = state
                    .stored
                    .entries
                    .iter_mut()
                    .find(|e| e.id == active_entry_id)
                {
                    if entry.answer.chars().count() < sidechat::SIDE_ANSWER_STORE_CHARS {
                        entry.answer.push_str(&delta);
                        if entry.answer.chars().count() > sidechat::SIDE_ANSWER_STORE_CHARS {
                            entry.answer = sidechat::cut_stored_answer(&entry.answer);
                        }
                    }
                    if let Some(active) = state.active.as_mut() {
                        active.dirty_text = true;
                        if active.last_emit.elapsed()
                            >= Duration::from_millis(SIDE_TEXT_THROTTLE_MS)
                        {
                            active.last_emit = Instant::now();
                            active.dirty_text = false;
                            emit_side = true;
                        }
                    }
                }
            }
        }
        runtime::Event::Tool { title, .. } => {
            if !stopped && !title.trim().is_empty() {
                if let Some(entry) = state
                    .stored
                    .entries
                    .iter_mut()
                    .find(|e| e.id == active_entry_id)
                    && entry.steps.len() < SIDE_STEPS_MAX
                {
                    entry.steps.push(SideStep {
                        kind: infer_step_kind(&title).to_owned(),
                        title,
                    });
                }
            }
        }
        runtime::Event::SteerResult(accepted) => {
            let pending = state
                .active
                .as_mut()
                .and_then(|active| active.pending_steer.take());
            if let Some(pending) = pending {
                if accepted {
                    if apply_steer_accepted(state, &active_entry_id, pending) {
                        persist = true;
                        emit_side = true;
                    }
                } else if apply_steer_fallback(state, pending) {
                    emit_side = true;
                }
            }
        }
        runtime::Event::Session(_)
        | runtime::Event::BoardUpdate(_)
        | runtime::Event::FileChanges { .. }
        | runtime::Event::Reasoning(_)
        | runtime::Event::Permission { .. }
        | runtime::Event::Usage(_) => {}
    }

    (emit_side, persist)
}

impl Local {
    fn resolve_own_route(&self, path: &Path, agent_id: &str) -> String {
        let harness = sidechat::agent_harness(agent_id);
        let version = if matches!(harness, "antigravity" | "junie") {
            agents::overview(path, &self.registered_agents()).and_then(|overview| {
                overview
                    .get("agents")?
                    .as_array()?
                    .iter()
                    .find(|a| a.get("id").and_then(Value::as_str) == Some(agent_id))?
                    .get("version")?
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
        } else {
            None
        };
        sidechat::side_route_of(agent_id, version.as_deref()).to_owned()
    }

    fn verify_allowed_borrowed_agent(
        &self,
        path: &Path,
        bound: &BoundSession,
        requested: &str,
    ) -> ResultOf<bool> {
        if !sideagents::is_allowed_side_agent(requested) || requested == bound.own_agent_id {
            return Ok(false);
        }
        let reply = sideagents::list_agents_for_bound(path, &self.registered_agents(), bound)?;
        let Some(list) = reply.get("agents").and_then(Value::as_array) else {
            return Ok(false);
        };
        let count = list
            .iter()
            .filter(|item| item.get("agentId").and_then(Value::as_str) == Some(requested))
            .count();
        Ok(count == 1)
    }

    fn agent_supports_images(&self, path: &Path, agent_id: &str) -> bool {
        let Some(list) = self
            .agents
            .as_ref()
            .and_then(|v| v.get("agents"))
            .and_then(Value::as_array)
        else {
            if let Ok(frame) = agents::agents(path, &self.registered_agents())
                && let Some(items) = frame.get("agents").and_then(Value::as_array)
                && let Some(found) = items
                    .iter()
                    .find(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
            {
                return found.pointer("/capabilities/prompt/image") != Some(&Value::Bool(false));
            }
            return true;
        };
        list.iter()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
            .is_none_or(|found| {
                found.pointer("/capabilities/prompt/image") != Some(&Value::Bool(false))
            })
    }

    fn ensure_session_side<'a>(
        &'a mut self,
        path: &Path,
        meta: &SessionSideMeta,
    ) -> &'a mut SessionSideState {
        let route = self.resolve_own_route(path, &meta.bound.own_agent_id);
        let state = self
            .sidechat
            .sessions
            .entry(meta.bound.session_id.clone())
            .or_insert_with(|| SessionSideState {
                own_agent_id: meta.bound.own_agent_id.clone(),
                route: route.clone(),
                stored: meta.stored.clone(),
                saved: meta.saved.clone(),
                queue: VecDeque::new(),
                cleared: None,
                active: None,
            });
        state.own_agent_id = meta.bound.own_agent_id.clone();
        state.route = route;
        state
    }

    fn side_launch(
        &self,
        path: &Path,
        meta: &SessionSideMeta,
        answering: &str,
        model: Option<&str>,
    ) -> ResultOf<agents::TurnLaunch> {
        let own = answering == meta.bound.own_agent_id;
        let recorded = own.then_some(meta.config_model.as_deref()).flatten();
        let requested = model.or(recorded);
        let selected = if own && meta.has_provider {
            let account = recorded
                .and_then(|s| s.strip_prefix("kettu-provider:"))
                .and_then(|s| s.split_once('/'))
                .map(|(provider, _)| provider)
                .ok_or("provider_mismatch")?;
            let model = requested.ok_or("invalid_model")?;
            if let Some(encoded) = model.strip_prefix("kettu-provider:") {
                if encoded.split_once('/').is_none_or(|(id, _)| id != account) {
                    return Err("provider_mismatch");
                }
                Some(model.to_owned())
            } else {
                Some(format!("kettu-provider:{account}/{model}"))
            }
        } else {
            requested.map(str::to_owned)
        };
        agents::launch_turn(
            path,
            &self.registered_agents(),
            answering,
            selected.as_deref(),
            side_mode_for(answering),
            None,
            !own,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_side_run(
        &self,
        path: &Path,
        meta: &SessionSideMeta,
        own_route: &str,
        answering: &str,
        earlier: &[SideEntry],
        question: &str,
        quote: Option<&str>,
        images: &[SideImage],
        pending_blobs: &[PendingBlob],
        model: Option<&str>,
        effort: Option<&str>,
    ) -> ResultOf<SidePlan> {
        let mode = side_mode_for(answering);
        let launch = self.side_launch(path, meta, answering, model)?;

        let is_own = answering == meta.bound.own_agent_id;
        let entry_route = if is_own && own_route != "none" {
            own_route
        } else {
            "hidden"
        };

        let carried = sidechat::load_carried_context(path, &meta.bound.session_id)?;
        let history = sidechat::side_history(earlier);
        let q_text = sidechat::question_text(question, quote);
        let (cwd, prompt_text, saw) =
            if entry_route == "codex" && meta.cwd.is_absolute() && meta.cwd.is_dir() {
                (
                    meta.cwd.clone(),
                    sidechat::codex_side_prompt(carried.text.as_deref(), &q_text, &history),
                    Some(sidechat::copy_saw(&carried, None)),
                )
            } else {
                let dir = sidechat::hidden_work_dir(path)?;
                (
                    dir,
                    sidechat::hidden_prompt(carried.text.as_deref(), &q_text, &history),
                    Some(sidechat::copy_saw(&carried, None)),
                )
            };

        let (image_paths, temp_images) =
            sidechat::materialize_side_images(path, &meta.bound.session_id, images, pending_blobs)?;

        let resolved_effort = effort
            .map(str::to_owned)
            .or_else(|| is_own.then(|| meta.config_effort.clone()).flatten());

        let turn = Turn {
            agent: answering.to_owned(),
            environment: launch.environment,
            provider: launch.provider,
            program: launch.program,
            args: launch.args,
            cwd,
            resume: None,
            model: launch.model,
            mode: mode.map(str::to_owned),
            effort: resolved_effort,
            text: prompt_text,
            images: image_paths,
            files: Vec::new(),
            mcp_servers: Vec::new(),
        };
        turn.validate()?;

        Ok(SidePlan {
            turn,
            temp_images,
            route: entry_route.to_owned(),
            saw,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn start_side_question(
        &mut self,
        path: &Path,
        meta: &SessionSideMeta,
        own_route: &str,
        answering: &str,
        new_answer_agent: Option<String>,
        question: String,
        quote: Option<String>,
        images: Vec<SideImage>,
        pending_blobs: &[PendingBlob],
        model: Option<String>,
        effort: Option<String>,
        fast: Option<bool>,
    ) -> ResultOf<()> {
        let earlier = self
            .sidechat
            .sessions
            .get(&meta.bound.session_id)
            .map(|s| s.stored.entries.clone())
            .unwrap_or_else(|| meta.stored.entries.clone());

        let plan = self.plan_side_run(
            path,
            meta,
            own_route,
            answering,
            &earlier,
            &question,
            quote.as_deref(),
            &images,
            pending_blobs,
            model.as_deref(),
            effort.as_deref(),
        )?;

        let entry_id = sidechat::new_side_id()?;
        let now = now_ms();
        let entry = SideEntry {
            id: entry_id.clone(),
            question,
            quote,
            images,
            agent_id: answering.to_owned(),
            model: model.clone(),
            answered_model: None,
            effort: effort.clone(),
            fast,
            route: plan.route,
            status: "answering".to_owned(),
            answer: String::new(),
            steps: Vec::new(),
            steers: Vec::new(),
            saw: plan.saw,
            error: None,
            asked_at: now,
            answered_at: None,
        };

        // Persist the question and its attachments before granting the worker
        // access to them. A rejected write must not send a question.
        let previous = self.ensure_session_side(path, meta).stored.clone();
        let mut stored = previous.clone();
        stored.answer_agent = new_answer_agent;
        stored.entries.push(entry);
        if stored.entries.len() > SIDE_ENTRIES {
            let drop_count = stored.entries.len() - SIDE_ENTRIES;
            stored.entries.drain(0..drop_count);
        }
        self.ensure_session_side(path, meta).save(
            path,
            &meta.bound.session_id,
            Some(&stored),
            pending_blobs,
            now,
        )?;
        let (controls, events, worker) = match spawn_side_worker(plan.turn, self.turns.wake.clone())
        {
            Ok(run) => run,
            Err(error) => {
                self.ensure_session_side(path, meta).save(
                    path,
                    &meta.bound.session_id,
                    Some(&previous),
                    &[],
                    now,
                )?;
                return Err(error);
            }
        };
        let state = self.ensure_session_side(path, meta);
        state.cleared = None;
        state.stored = stored;
        state.active = Some(ActiveSideRun {
            entry_id,
            agent_id: answering.to_owned(),
            model,
            effort,
            fast,
            controls,
            events,
            worker: Some(worker),
            _temp_images: plan.temp_images,
            can_steer: false,
            pending_steer: None,
            stopped: false,
            started_at: Instant::now(),
            last_emit: Instant::now(),
            dirty_text: false,
        });

        Ok(())
    }

    fn emit_side_if_bound(
        &self,
        resume: &Resume,
        session_id: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let Some((row_id, epoch)) = bound_row_for(resume, session_id) else {
            return Ok(());
        };
        let Some(state) = self.sidechat.sessions.get(session_id) else {
            return Ok(());
        };
        let frame = build_side_response(row_id, epoch, state)?;
        emit(responses, frame)
    }

    fn settle_side_run(
        &mut self,
        path: &Path,
        resume: &Resume,
        session_id: &str,
        outcome: ResultOf<Outcome>,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let (persisted, should_drain) = {
            let Some(state) = self.sidechat.sessions.get_mut(session_id) else {
                return Ok(());
            };
            let Some(mut run) = state.active.take() else {
                return Ok(());
            };
            run.join_worker();
            let stopped = run.stopped || matches!(outcome, Ok(Outcome::Cancelled));

            let unresolved = run.pending_steer.is_some();
            if let Some(pending) = run.pending_steer.take()
                && !stopped
            {
                let _ = apply_steer_fallback(state, pending);
            }

            if let Some(entry) = state
                .stored
                .entries
                .iter_mut()
                .find(|e| e.id == run.entry_id)
            {
                entry.answer = sidechat::cut_stored_answer(&entry.answer);
                entry.answered_at = Some(now_ms());
                if stopped {
                    entry.status = "stopped".to_owned();
                    entry.error = None;
                } else {
                    match outcome {
                        Ok(Outcome::Completed) => {
                            if entry.answer.trim().is_empty() {
                                entry.status = "failed".to_owned();
                                entry.error =
                                    Some(format!("{} returned no answer.", entry.agent_id));
                            } else {
                                entry.status = "answered".to_owned();
                                entry.error = None;
                            }
                        }
                        Ok(Outcome::Cancelled) => {
                            entry.status = "stopped".to_owned();
                            entry.error = None;
                        }
                        Err(reason) => {
                            entry.status = "failed".to_owned();
                            entry.error = Some(reason.to_owned());
                        }
                    }
                }
            }

            // No acknowledgement means the agent may already have accepted it.
            // Keep the item visible until an explicit user action.
            let should_drain = !stopped && !unresolved && !state.queue.is_empty();
            (
                state.save(path, session_id, None, &[], now_ms()),
                should_drain,
            )
        };

        if let Err(error) = persisted {
            if let Some(entry) = self
                .sidechat
                .sessions
                .get_mut(session_id)
                .and_then(|state| state.stored.entries.last_mut())
            {
                entry.status = "failed".to_owned();
                entry.error = Some(error.into());
            }
            self.sideagents
                .complete_steer(session_id, Err(error), responses)?;
            return self.emit_side_if_bound(resume, session_id, responses);
        }
        self.emit_side_if_bound(resume, session_id, responses)?;

        if should_drain {
            if let Some(reason) = self.drain_side_queue(path, resume, session_id, responses)? {
                eprintln!("Side question remains queued: {reason}");
            }
        }
        Ok(())
    }

    fn drain_side_queue(
        &mut self,
        path: &Path,
        resume: &Resume,
        session_id: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<Option<&'static str>> {
        let next = {
            let Some(state) = self.sidechat.sessions.get(session_id) else {
                return Ok(None);
            };
            if state.active.is_some() {
                return Ok(None);
            }
            state.queue.front().cloned()
        };
        let Some(next) = next else {
            return Ok(None);
        };

        let started = (|| -> ResultOf<()> {
            let meta = sidechat::load_session_side_meta(path, session_id)?;
            if meta.rewound {
                return Err("session_busy");
            }
            let own_route = self.resolve_own_route(path, &meta.bound.own_agent_id);
            let stored_answer_agent = self
                .sidechat
                .sessions
                .get(session_id)
                .and_then(|s| s.stored.answer_agent.clone())
                .or_else(|| meta.stored.answer_agent.clone());

            let answering = match next.agent_id.as_deref() {
                Some(agent) if agent != meta.bound.own_agent_id => {
                    if !self.verify_allowed_borrowed_agent(path, &meta.bound, agent)? {
                        return Err("agent_unavailable");
                    }
                    agent.to_owned()
                }
                Some(agent) => {
                    if own_route == "none" {
                        return Err("agent_unavailable");
                    }
                    agent.to_owned()
                }
                None => {
                    if own_route == "none" {
                        let Some(saved) = stored_answer_agent.as_deref() else {
                            return Err("agent_unavailable");
                        };
                        if !self.verify_allowed_borrowed_agent(path, &meta.bound, saved)? {
                            return Err("agent_unavailable");
                        }
                        saved.to_owned()
                    } else {
                        meta.bound.own_agent_id.clone()
                    }
                }
            };
            let new_answer_agent = if own_route == "none" {
                Some(answering.clone())
            } else {
                stored_answer_agent
            };

            self.start_side_question(
                path,
                &meta,
                &own_route,
                &answering,
                new_answer_agent,
                next.question,
                next.quote,
                next.images,
                &[],
                next.model,
                next.effort,
                next.fast,
            )
        })();

        if started.is_ok()
            && let Some(state) = self.sidechat.sessions.get_mut(session_id)
        {
            state.queue.pop_front();
        }
        self.emit_side_if_bound(resume, session_id, responses)?;
        Ok(started.err())
    }

    /// Handles `Request::SideAsk`, `Request::SideStop`, `Request::SideClear`,
    /// and `Request::SideUnqueue` natively on the broker thread.
    pub(super) fn side_command(
        &mut self,
        path: &Path,
        resume: &Resume,
        command: &CommandLine,
        responses: &Sender<Event>,
    ) -> Option<Vec<Response>> {
        let (op_name, token) = match &command.request {
            Request::SideAsk { token, .. } => ("sideask", *token),
            Request::SideStop { token } => ("sidestop", *token),
            Request::SideClear { token, .. } => ("sideclear", *token),
            Request::SideUnqueue { token, .. } => ("sideunqueue", *token),
            _ => return None,
        };
        let id = command.id;
        let Some(session_id) = resume.bound(id).map(str::to_owned) else {
            return side_failure(op_name, id, token, "session_not_started").map(|f| vec![f]);
        };
        let Some(epoch) = row_epoch(resume, id) else {
            return side_failure(op_name, id, token, "session_not_started").map(|f| vec![f]);
        };
        if token == 0 {
            return Some(vec![side_ack(id, epoch, token, false)]);
        }

        let meta = match sidechat::load_session_side_meta(path, &session_id) {
            Ok(meta) => meta,
            Err("request_failed" | "invalid_thread") => {
                return side_failure(op_name, id, token, "request_failed").map(|f| vec![f]);
            }
            Err(_) => return Some(vec![side_ack(id, epoch, token, false)]),
        };

        if matches!(
            command.request,
            Request::SideStop { .. } | Request::SideClear { undo: false, .. }
        ) {
            let _ = self
                .sideagents
                .complete_steer(&session_id, Err("cancelled"), responses);
        }
        match &command.request {
            Request::SideAsk {
                question,
                quote,
                images,
                agent,
                model,
                effort,
                fast,
                mode,
                ..
            } => self.handle_side_ask(
                path,
                &meta,
                id,
                epoch,
                token,
                question,
                quote.as_deref(),
                images,
                agent.as_deref(),
                model.as_deref(),
                effort.as_deref(),
                *fast,
                mode.as_deref(),
            ),
            Request::SideStop { .. } => Some(self.handle_side_stop(path, &meta, id, epoch, token)),
            Request::SideClear { undo, .. } => {
                Some(self.handle_side_clear(path, &meta, id, epoch, token, *undo))
            }
            Request::SideUnqueue { entry, .. } => {
                Some(self.handle_side_unqueue(path, &meta, id, epoch, token, entry))
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_side_ask(
        &mut self,
        path: &Path,
        meta: &SessionSideMeta,
        id: usize,
        epoch: u32,
        token: u32,
        question: &str,
        quote: Option<&str>,
        raw_images: &[crate::sidechat::SideImageInput],
        agent: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
        fast: Option<bool>,
        mode: Option<&str>,
    ) -> Option<Vec<Response>> {
        let image_inputs = convert_wire_images(raw_images);
        if sidechat::validate_ask_inputs(question, quote, &image_inputs, model, effort, mode)
            .is_err()
        {
            return Some(vec![side_ack(id, epoch, token, false)]);
        }

        let session_id = meta.bound.session_id.as_str();
        let own_agent_id = meta.bound.own_agent_id.as_str();
        let own_route = self.resolve_own_route(path, own_agent_id);
        let current_answer_agent = self
            .sidechat
            .sessions
            .get(session_id)
            .and_then(|s| s.stored.answer_agent.clone())
            .or_else(|| meta.stored.answer_agent.clone());

        let (borrowed, answering) = match agent {
            Some(requested) => {
                if !sideagents::is_allowed_side_agent(requested) {
                    return Some(vec![side_ack(id, epoch, token, false)]);
                }
                if requested == own_agent_id {
                    if own_route == "none" {
                        return Some(vec![side_ack(id, epoch, token, false)]);
                    }
                    (false, own_agent_id.to_owned())
                } else {
                    match self.verify_allowed_borrowed_agent(path, &meta.bound, requested) {
                        Ok(true) => (true, requested.to_owned()),
                        Ok(false) | Err(_) => return Some(vec![side_ack(id, epoch, token, false)]),
                    }
                }
            }
            None => {
                if own_route == "none" {
                    let Some(saved) = current_answer_agent.as_deref() else {
                        return Some(vec![side_ack(id, epoch, token, false)]);
                    };
                    match self.verify_allowed_borrowed_agent(path, &meta.bound, saved) {
                        Ok(true) => (true, saved.to_owned()),
                        Ok(false) | Err(_) => return Some(vec![side_ack(id, epoch, token, false)]),
                    }
                } else if current_answer_agent
                    .as_deref()
                    .is_some_and(|saved| saved != own_agent_id)
                {
                    return Some(vec![side_ack(id, epoch, token, false)]);
                } else {
                    (false, own_agent_id.to_owned())
                }
            }
        };

        if !image_inputs.is_empty() && !self.agent_supports_images(path, &answering) {
            return Some(vec![side_ack(id, epoch, token, false)]);
        }

        if meta.rewound {
            return side_failure("sideask", id, token, "session_busy").map(|f| vec![f]);
        }

        if self.side_launch(path, meta, &answering, model).is_err() {
            return Some(vec![side_ack(id, epoch, token, false)]);
        }

        let Ok((resolved_images, pending_blobs)) =
            sidechat::resolve_side_images(path, session_id, &image_inputs, question, quote)
        else {
            return Some(vec![side_ack(id, epoch, token, false)]);
        };

        let new_answer_agent = if own_route == "none" {
            Some(answering.clone())
        } else {
            current_answer_agent
        };

        let state = self.ensure_session_side(path, meta);

        // If a side run is already active on this session, either live-steer Codex or enqueue.
        if state.active.is_some() {
            let steered = {
                let active = state.active.as_mut().expect("active run present");
                let same_target = answering == active.agent_id
                    && model == active.model.as_deref()
                    && effort == active.effort.as_deref()
                    && fast == active.fast;

                if mode == Some("steer")
                    && active.can_steer
                    && state.queue.len() < SIDE_QUEUE_MAX
                    && same_target
                    && !active.stopped
                    && active.pending_steer.is_none()
                    && resolved_images.is_empty()
                {
                    let steer_text = sidechat::question_text(question, quote);
                    if active
                        .controls
                        .send(runtime::Input::Steer(steer_text))
                        .is_ok()
                    {
                        active.pending_steer = Some(PendingSteer {
                            queued_item_id: None,
                            question: question.to_owned(),
                            quote: quote.map(str::to_owned),
                            images: resolved_images.clone(),
                            agent_id: borrowed.then_some(answering.clone()),
                            model: model.map(str::to_owned),
                            effort: effort.map(str::to_owned),
                            fast,
                        });
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if steered {
                state.cleared = None;
                return Some(vec![side_ack(id, epoch, token, true)]);
            }

            // An unacknowledged direct steer needs one queue slot on rejection.
            let reserved = state
                .active
                .as_ref()
                .and_then(|run| run.pending_steer.as_ref())
                .is_some_and(|pending| pending.queued_item_id.is_none());
            if state.queue.len() + usize::from(reserved) >= SIDE_QUEUE_MAX {
                return Some(vec![side_ack(id, epoch, token, false)]);
            }
            if !pending_blobs.is_empty()
                && state
                    .save(path, session_id, None, &pending_blobs, now_ms())
                    .is_err()
            {
                return Some(vec![side_ack(id, epoch, token, false)]);
            }
            let Ok(item_id) = sidechat::new_side_id() else {
                return Some(vec![side_ack(id, epoch, token, false)]);
            };
            state.queue.push_back(SideQueuedItem {
                id: item_id,
                question: question.to_owned(),
                quote: quote.map(str::to_owned),
                images: resolved_images,
                agent_id: borrowed.then_some(answering),
                model: model.map(str::to_owned),
                effort: effort.map(str::to_owned),
                fast,
                queued_at: now_ms(),
            });
            state.cleared = None;
            let mut out = Vec::with_capacity(2);
            if let Ok(frame) = build_side_response(id, epoch, state) {
                out.push(frame);
            }
            out.push(side_ack(id, epoch, token, true));
            return Some(out);
        }

        // Start a new side-chat run immediately.
        match self.start_side_question(
            path,
            meta,
            &own_route,
            &answering,
            new_answer_agent,
            question.to_owned(),
            quote.map(str::to_owned),
            resolved_images,
            &pending_blobs,
            model.map(str::to_owned),
            effort.map(str::to_owned),
            fast,
        ) {
            Ok(()) => {
                let mut out = Vec::with_capacity(2);
                if let Some(state) = self.sidechat.sessions.get(session_id)
                    && let Ok(frame) = build_side_response(id, epoch, state)
                {
                    out.push(frame);
                }
                out.push(side_ack(id, epoch, token, true));
                Some(out)
            }
            Err(reason) => side_failure("sideask", id, token, reason).map(|f| vec![f]),
        }
    }

    fn handle_side_stop(
        &mut self,
        path: &Path,
        meta: &SessionSideMeta,
        id: usize,
        epoch: u32,
        token: u32,
    ) -> Vec<Response> {
        let state = self.ensure_session_side(path, meta);
        let has_answering = state.stored.entries.iter().any(|e| e.status == "answering");
        if state.queue.is_empty() && state.active.is_none() && !has_answering {
            return vec![side_ack(id, epoch, token, false)];
        }
        if let Some(active) = state.active.as_mut() {
            active.pending_steer = None;
            active.stop();
        } else if has_answering {
            let now = now_ms();
            let mut stopped = state.stored.clone();
            for entry in &mut stopped.entries {
                if entry.status == "answering" {
                    entry.status = "stopped".to_owned();
                    entry.answered_at = Some(now);
                }
            }
            if state
                .save(path, &meta.bound.session_id, Some(&stopped), &[], now)
                .is_err()
            {
                return vec![side_ack(id, epoch, token, false)];
            }
            state.stored = stopped;
        }
        state.queue.clear();
        let mut out = Vec::with_capacity(2);
        if let Ok(frame) = build_side_response(id, epoch, state) {
            out.push(frame);
        }
        out.push(side_ack(id, epoch, token, true));
        out
    }

    fn handle_side_clear(
        &mut self,
        path: &Path,
        meta: &SessionSideMeta,
        id: usize,
        epoch: u32,
        token: u32,
        undo: bool,
    ) -> Vec<Response> {
        let state = self.ensure_session_side(path, meta);
        if undo {
            let Some(cleared) = state.cleared.as_ref() else {
                return vec![side_ack(id, epoch, token, false)];
            };
            let mut restored = state.stored.clone();
            restored.entries.splice(0..0, cleared.iter().cloned());
            if restored.entries.len() > SIDE_ENTRIES {
                let drop_count = restored.entries.len() - SIDE_ENTRIES;
                restored.entries.drain(0..drop_count);
            }
            if state
                .save(path, &meta.bound.session_id, Some(&restored), &[], now_ms())
                .is_err()
            {
                return vec![side_ack(id, epoch, token, false)];
            }
            state.cleared = None;
            state.stored = restored;
            let mut out = Vec::with_capacity(2);
            if let Ok(frame) = build_side_response(id, epoch, state) {
                out.push(frame);
            }
            out.push(side_ack(id, epoch, token, true));
            return out;
        }

        if state.stored.entries.is_empty() && state.queue.is_empty() && state.active.is_none() {
            return vec![side_ack(id, epoch, token, false)];
        }

        if !state.stored.entries.is_empty() {
            let now = now_ms();
            let cleared = StoredSideChat {
                answer_agent: state.stored.answer_agent.clone(),
                entries: Vec::new(),
            };
            if state
                .save(path, &meta.bound.session_id, Some(&cleared), &[], now)
                .is_err()
            {
                return vec![side_ack(id, epoch, token, false)];
            }
            let snapshot: Vec<SideEntry> = state
                .stored
                .entries
                .drain(..)
                .map(|mut e| {
                    if e.status == "answering" {
                        e.status = "stopped".to_owned();
                        e.answered_at = Some(now);
                    }
                    e
                })
                .collect();
            state.cleared = Some(snapshot);
        }
        state.queue.clear();
        if let Some(active) = state.active.as_mut() {
            active.pending_steer = None;
            active.stop();
        }

        let mut out = Vec::with_capacity(2);
        if let Ok(frame) = build_side_response(id, epoch, state) {
            out.push(frame);
        }
        out.push(side_ack(id, epoch, token, true));
        out
    }

    fn handle_side_unqueue(
        &mut self,
        path: &Path,
        meta: &SessionSideMeta,
        id: usize,
        epoch: u32,
        token: u32,
        entry: &str,
    ) -> Vec<Response> {
        if !sideagents::is_valid_side_identifier(entry) {
            return vec![side_ack(id, epoch, token, false)];
        }
        let state = self.ensure_session_side(path, meta);
        let being_steered = state.active.as_ref().is_some_and(|run| {
            run.pending_steer
                .as_ref()
                .is_some_and(|p| p.queued_item_id.as_deref() == Some(entry))
        });
        if being_steered {
            return vec![side_ack(id, epoch, token, false)];
        }
        let Some(pos) = state.queue.iter().position(|item| item.id == entry) else {
            return vec![side_ack(id, epoch, token, false)];
        };
        state.queue.remove(pos);
        let mut out = Vec::with_capacity(2);
        if let Ok(frame) = build_side_response(id, epoch, state) {
            out.push(frame);
        }
        out.push(side_ack(id, epoch, token, true));
        out
    }

    /// Polls all running side-chat worker threads on broker ticks, applying
    /// streaming text, steer results, completion settlement, and queue draining.
    pub(super) fn poll_side(
        &mut self,
        path: &Path,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let active_sessions: Vec<String> = self
            .sidechat
            .sessions
            .iter()
            .filter_map(|(sid, state)| state.active.is_some().then(|| sid.clone()))
            .collect();

        for session_id in active_sessions {
            let mut finished: Option<ResultOf<Outcome>> = None;
            let mut emit_side = false;
            let mut persist = false;
            let mut hit_drain_cap = false;
            let mut steer_result = None;

            if let Some(state) = self.sidechat.sessions.get_mut(&session_id) {
                if let Some(active) = state.active.as_mut()
                    && !active.stopped
                    && active.started_at.elapsed() >= Duration::from_millis(SIDE_TIMEOUT_MS)
                {
                    active.stop();
                }

                let mut drained = 0usize;
                loop {
                    if drained >= MAX_DRAIN_PER_POLL {
                        hit_drain_cap = true;
                        break;
                    }
                    let next_msg = {
                        let Some(active) = state.active.as_ref() else {
                            break;
                        };
                        active.events.try_recv()
                    };
                    match next_msg {
                        Ok(WorkerMsg::Event(event)) => {
                            drained += 1;
                            if let runtime::Event::SteerResult(accepted) = &event
                                && state
                                    .active
                                    .as_ref()
                                    .and_then(|run| run.pending_steer.as_ref())
                                    .is_some_and(|p| p.queued_item_id.is_some())
                            {
                                steer_result = Some(if *accepted { "steered" } else { "queued" });
                            }
                            let (e, p) = apply_worker_stream_event(state, event);
                            emit_side |= e;
                            persist |= p;
                        }
                        Ok(WorkerMsg::End(outcome)) => {
                            finished = Some(outcome);
                            break;
                        }
                        Err(async_channel::TryRecvError::Empty) => {
                            if let Some(active) = state.active.as_mut()
                                && active.dirty_text
                                && active.last_emit.elapsed()
                                    >= Duration::from_millis(SIDE_TEXT_THROTTLE_MS)
                            {
                                active.last_emit = Instant::now();
                                active.dirty_text = false;
                                emit_side = true;
                            }
                            break;
                        }
                        Err(async_channel::TryRecvError::Closed) => {
                            finished = Some(Err("agent_disconnected"));
                            break;
                        }
                    }
                }
            }

            if hit_drain_cap {
                let _ = self.turns.wake.try_send(Next::Tick);
            }

            let ended = finished.is_some();
            if let Some(outcome) = finished {
                self.settle_side_run(path, resume, &session_id, outcome, responses)?;
            } else {
                if persist
                    && let Some(state) = self.sidechat.sessions.get_mut(&session_id)
                    && let Err(reason) = state.save(path, &session_id, None, &[], now_ms())
                {
                    if let Some(active) = state.active.as_ref() {
                        let _ = active.controls.send(runtime::Input::Cancel);
                    }
                    self.sideagents
                        .complete_steer(&session_id, Err(reason), responses)?;
                    self.settle_side_run(path, resume, &session_id, Err(reason), responses)?;
                    continue;
                }
                if emit_side {
                    self.emit_side_if_bound(resume, &session_id, responses)?;
                }
            }
            if let Some(result) = steer_result {
                self.sideagents
                    .complete_steer(&session_id, Ok(result), responses)?;
            } else if ended {
                self.sideagents
                    .complete_steer(&session_id, Err("sendnow_failed"), responses)?;
            }
        }

        Ok(())
    }

    /// Steers a queued side-chat item into the active Codex side-chat turn when
    /// compatible, or prioritizes it to the front of the queue (and drains if idle).
    /// Called by `broker/sideagents.rs` under its per-session single-flight lock.
    pub(super) fn steer_side_entry(
        &mut self,
        path: &Path,
        resume: &Resume,
        defer_reply: bool,
        bound: &BoundSession,
        entry: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<Option<&'static str>> {
        let session_id = bound.session_id.as_str();
        let (item, can_live_steer) = {
            let state = self.sidechat.sessions.get(session_id).ok_or("conflict")?;
            if state.own_agent_id != bound.own_agent_id {
                return Err("conflict");
            }
            let item = state
                .queue
                .iter()
                .find(|q| q.id == entry)
                .cloned()
                .ok_or("conflict")?;
            if let Some(agent_id) = item.agent_id.as_deref()
                && !sideagents::is_allowed_side_agent(agent_id)
            {
                return Err("operation_restricted");
            }
            let item_agent = item.agent_id.as_deref().unwrap_or_else(|| {
                if state.route == "none" {
                    state
                        .stored
                        .answer_agent
                        .as_deref()
                        .unwrap_or(&bound.own_agent_id)
                } else {
                    &bound.own_agent_id
                }
            });
            if state
                .active
                .as_ref()
                .is_some_and(|run| run.pending_steer.is_some())
            {
                return Err("session_busy");
            }
            let live_ok = state.active.as_ref().is_some_and(|run| {
                run.can_steer
                    && !run.stopped
                    && item.images.is_empty()
                    && item_agent == run.agent_id
                    && item.model == run.model
                    && item.effort == run.effort
                    && item.fast == run.fast
            });
            (item, live_ok)
        };

        if can_live_steer {
            if !defer_reply {
                return Err("session_busy");
            }
            let run = self
                .sidechat
                .sessions
                .get_mut(session_id)
                .and_then(|state| state.active.as_mut())
                .ok_or("conflict")?;
            let text = sidechat::question_text(&item.question, item.quote.as_deref());
            if run.controls.send(runtime::Input::Steer(text)).is_ok() {
                run.pending_steer = Some(PendingSteer {
                    queued_item_id: Some(entry.into()),
                    question: item.question,
                    quote: item.quote,
                    images: item.images,
                    agent_id: item.agent_id,
                    model: item.model,
                    effort: item.effort,
                    fast: item.fast,
                });
                return Ok(None);
            }
        }

        // Not live-steerable: move to front for queue priority and drain if idle.
        let is_idle = {
            let state = self
                .sidechat
                .sessions
                .get_mut(session_id)
                .ok_or("conflict")?;
            if !move_queue_item_to_front(&mut state.queue, entry) {
                return Err("conflict");
            }
            state.active.is_none()
        };
        self.emit_side_if_bound(resume, session_id, responses)?;
        if is_idle
            && let Some(reason) = self.drain_side_queue(path, resume, session_id, responses)?
        {
            return Err(reason);
        }
        Ok(Some("queued"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const PNG_BYTES: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R',
    ];
    const SECRET: &str = "sk-broker-sidechat-secret-1234567890abcdef";

    fn make_stub_exe(dir: &Path, name: &str) -> PathBuf {
        let filename = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        let path = dir.join(filename);
        fs::write(&path, b"stub").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        path
    }

    struct Harness {
        local: Local,
        resume: Resume,
        workspace: Workspace,
        responses: Sender<Event>,
        events: Receiver<Event>,
        path: PathBuf,
        _lock: ProfileLock,
        _parent: tempfile::TempDir,
    }

    impl Harness {
        fn new(sessions: Value) -> Self {
            let parent = tempfile::tempdir().unwrap();
            let path = resolve_profile(Some(parent.path()), false).unwrap();
            let lock = ProfileLock::acquire(&path).unwrap();
            fs::create_dir_all(path.join("state")).unwrap();
            fs::write(
                path.join("state/sessions.json"),
                serde_json::to_vec(&json!({
                    "version": 1,
                    "sessions": sessions,
                }))
                .unwrap(),
            )
            .unwrap();

            let bins = parent.path().join("bins");
            fs::create_dir_all(&bins).unwrap();
            let codex_exe = make_stub_exe(&bins, "codex");
            let opencode_exe = make_stub_exe(&bins, "opencode");

            let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
            local.raw["version"] = json!(1);
            local.raw["detected"] = json!(["codex", "opencode"]);
            local.raw["agentBinaries"] = json!({
                "codex": codex_exe,
                "opencode": opencode_exe,
            });

            let resume = Resume::new(None);
            let (responses, events) = async_channel::unbounded();
            let workspace = Workspace::new(&responses, Workspace::terminals(&responses));
            Self {
                local,
                resume,
                workspace,
                responses,
                events,
                path,
                _lock: lock,
                _parent: parent,
            }
        }

        fn bind(&mut self, row_id: usize, session_id: &str, epoch: u32) {
            if !self.resume.has_session(session_id) {
                self.resume
                    .sessions
                    .push((session_id.to_owned(), format!("handle-{session_id}")));
            }
            self.resume.rows.insert(
                row_id.to_string(),
                json!({ "op": "open", "session": session_id, "epoch": epoch }),
            );
        }

        fn send(&mut self, id: usize, request: Request) -> Option<Vec<Response>> {
            let cmd = CommandLine {
                v: VERSION,
                id,
                request,
            };
            self.local
                .side_command(&self.path, &self.resume, &cmd, &self.responses)
        }

        fn install_active_run(
            &mut self,
            session_id: &str,
            agent_id: &str,
            entry_id: &str,
            can_steer: bool,
        ) -> (mpsc::Receiver<runtime::Input>, Sender<WorkerMsg>) {
            let (ctrl_tx, ctrl_rx) = mpsc::channel();
            let (ev_tx, ev_rx) = bounded(32);
            let route = sidechat::side_route_of(agent_id, None).to_owned();
            let state = self
                .local
                .sidechat
                .sessions
                .entry(session_id.to_owned())
                .or_insert_with(|| SessionSideState {
                    own_agent_id: agent_id.to_owned(),
                    route: route.clone(),
                    stored: StoredSideChat::default(),
                    saved: StoredSideChat::default(),
                    queue: VecDeque::new(),
                    cleared: None,
                    active: None,
                });
            state.stored.entries.push(SideEntry {
                id: entry_id.to_owned(),
                question: "Initial question".to_owned(),
                quote: None,
                images: Vec::new(),
                agent_id: agent_id.to_owned(),
                model: None,
                answered_model: None,
                effort: None,
                fast: None,
                route,
                status: "answering".to_owned(),
                answer: String::new(),
                steps: Vec::new(),
                steers: Vec::new(),
                saw: None,
                error: None,
                asked_at: 1000,
                answered_at: None,
            });
            state.active = Some(ActiveSideRun {
                entry_id: entry_id.to_owned(),
                agent_id: agent_id.to_owned(),
                model: None,
                effort: None,
                fast: None,
                controls: ctrl_tx,
                events: ev_rx,
                worker: None,
                _temp_images: None,
                can_steer,
                pending_steer: None,
                stopped: false,
                started_at: Instant::now(),
                last_emit: Instant::now() - Duration::from_secs(1),
                dirty_text: false,
            });
            (ctrl_rx, ev_tx)
        }
    }

    fn user_session(id: &str, agent: &str) -> Value {
        json!({
            "id": id,
            "agentId": agent,
            "origin": "user",
            "projectPath": "/workspace/repo",
            "acpSessionId": "acp-1",
            "createdAt": 1_700_000_000_000i64,
            "updatedAt": 1_700_000_001_000i64,
            "archivedAt": null,
            "parentId": null
        })
    }

    #[test]
    fn unbound_and_invalid_requests_fail_closed_with_exact_wire_frames() {
        let mut archived = user_session("sess-arch", "codex");
        archived["archivedAt"] = json!(1_700_000_005_000i64);
        let mut h = Harness::new(json!([
            user_session("sess-1", "codex"),
            archived,
            user_session("sess-fake", "fake-agent"),
        ]));

        // Unbound row yields Failure with session_not_started.
        let replies = h
            .send(
                1,
                Request::SideAsk {
                    token: 7,
                    question: "hi".into(),
                    quote: None,
                    images: Vec::new(),
                    agent: None,
                    model: None,
                    effort: None,
                    fast: None,
                    mode: None,
                },
            )
            .unwrap();
        assert_eq!(replies.len(), 1);
        assert!(matches!(replies[0].update, Update::Failure(_)));

        // Bound user session rejects empty question, bad mode, token=0, invalid image.
        h.bind(1, "sess-1", 3);
        let ack_empty = h
            .send(
                1,
                Request::SideAsk {
                    token: 8,
                    question: "   ".into(),
                    quote: None,
                    images: Vec::new(),
                    agent: None,
                    model: None,
                    effort: None,
                    fast: None,
                    mode: None,
                },
            )
            .unwrap();
        assert!(matches!(
            ack_empty[0].update,
            Update::SideAck {
                id: 1,
                epoch: Some(3),
                token: 8,
                ok: false
            }
        ));

        let ack_mode = h
            .send(
                1,
                Request::SideAsk {
                    token: 9,
                    question: "hi".into(),
                    quote: None,
                    images: Vec::new(),
                    agent: None,
                    model: None,
                    effort: None,
                    fast: None,
                    mode: Some("invalid".into()),
                },
            )
            .unwrap();
        assert!(matches!(
            ack_mode[0].update,
            Update::SideAck {
                token: 9,
                ok: false,
                ..
            }
        ));

        // Archived and fake sessions reject with ok=false.
        h.bind(2, "sess-arch", 1);
        let ack_arch = h.send(2, Request::SideStop { token: 10 }).unwrap();
        assert!(matches!(
            ack_arch[0].update,
            Update::SideAck {
                id: 2,
                token: 10,
                ok: false,
                ..
            }
        ));

        h.bind(3, "sess-fake", 1);
        let ack_fake = h.send(3, Request::SideStop { token: 11 }).unwrap();
        assert!(matches!(
            ack_fake[0].update,
            Update::SideAck {
                id: 3,
                token: 11,
                ok: false,
                ..
            }
        ));
    }

    #[test]
    fn unacknowledged_side_steer_is_never_automatically_replayed() {
        let mut h = Harness::new(json!([user_session("sess-1", "codex")]));
        h.bind(1, "sess-1", 4);
        let (controls, events) = h.install_active_run("sess-1", "codex", "entry-1", true);
        let frames = h
            .send(
                1,
                Request::SideAsk {
                    token: 7,
                    question: "A follow-up".into(),
                    quote: None,
                    images: Vec::new(),
                    agent: None,
                    model: None,
                    effort: None,
                    fast: None,
                    mode: Some("queue".into()),
                },
            )
            .unwrap();
        let Update::Side { chat, .. } = &frames[0].update else {
            panic!("expected queue")
        };
        let key = &chat.queue[0].id;
        let request = json!({"action":"steer","entry":key});
        assert!(
            h.local
                .start_side_steer(&h.path, &h.resume, 1, 9, &request, &h.responses)
        );
        assert_eq!(
            controls.try_recv().unwrap(),
            runtime::Input::Steer("A follow-up".into())
        );
        events
            .send_blocking(WorkerMsg::End(Ok(Outcome::Completed)))
            .unwrap();
        h.local.poll_side(&h.path, &h.resume, &h.responses).unwrap();
        assert!(h.local.sidechat.has_queued("sess-1", key));
        assert!(!h.local.sidechat.busy());
        assert!(matches!(
            h.events.try_recv().unwrap().unwrap().update,
            Update::Side { .. }
        ));
        let Update::Service(reply) = h.events.try_recv().unwrap().unwrap().update else {
            panic!("expected failure")
        };
        assert_eq!(reply.service_reply(), (9, Err("sendnow_failed".into())));
    }

    #[test]
    fn codex_live_steer_fallback_queue_priority_and_poll_settlement() {
        let mut h = Harness::new(json!([user_session("sess-1", "codex")]));
        h.bind(1, "sess-1", 4);
        let (ctrl_rx, ev_tx) = h.install_active_run("sess-1", "codex", "entry-1", false);
        assert!(h.local.sidechat.busy());

        // TurnRef enables canSteer on Codex and poll_side emits updated Side frame.
        ev_tx
            .send_blocking(WorkerMsg::Event(runtime::Event::TurnRef("turn-1".into())))
            .unwrap();
        ev_tx
            .send_blocking(WorkerMsg::Event(runtime::Event::Text(format!(
                "Draft {SECRET}"
            ))))
            .unwrap();
        h.local.poll_side(&h.path, &h.resume, &h.responses).unwrap();

        let emitted = h.events.try_recv().unwrap().unwrap();
        let Update::Side { id, epoch, chat } = emitted.update else {
            panic!("expected Update::Side");
        };
        assert_eq!(id, 1);
        assert_eq!(epoch, Some(4));
        assert!(chat.can_steer);
        assert_eq!(chat.entries.len(), 1);
        assert!(!chat.entries[0].answer.contains(SECRET));

        // Direct SideAsk with mode="steer" sends Input::Steer to Codex worker.
        let ack = h
            .send(
                1,
                Request::SideAsk {
                    token: 20,
                    question: "Focus on auth.rs".into(),
                    quote: Some("line 42".into()),
                    images: Vec::new(),
                    agent: None,
                    model: None,
                    effort: None,
                    fast: None,
                    mode: Some("steer".into()),
                },
            )
            .unwrap();
        assert!(matches!(
            ack[0].update,
            Update::SideAck {
                token: 20,
                ok: true,
                ..
            }
        ));
        assert_eq!(
            ctrl_rx.try_recv().unwrap(),
            runtime::Input::Steer("> line 42\n\nFocus on auth.rs".into())
        );

        // SteerResult(true) appends SideSteer to active entry and emits Update::Side.
        ev_tx
            .send_blocking(WorkerMsg::Event(runtime::Event::SteerResult(true)))
            .unwrap();
        h.local.poll_side(&h.path, &h.resume, &h.responses).unwrap();
        let steered_ev = h.events.try_recv().unwrap().unwrap();
        let Update::Side { chat, .. } = steered_ev.update else {
            panic!("expected Update::Side");
        };
        assert_eq!(chat.entries[0].steers.len(), 1);
        assert_eq!(chat.entries[0].steers[0].question, "Focus on auth.rs");

        // Queue two follow-up items (one different model so it cannot live-steer, one matching).
        let q1_frames = h
            .send(
                1,
                Request::SideAsk {
                    token: 21,
                    question: "Queued first".into(),
                    quote: None,
                    images: Vec::new(),
                    agent: None,
                    model: Some("gpt-5-mini".into()),
                    effort: None,
                    fast: None,
                    mode: Some("queue".into()),
                },
            )
            .unwrap();
        assert_eq!(q1_frames.len(), 2);
        let q1_id = match &q1_frames[0].update {
            Update::Side { chat, .. } => chat.queue[0].id.clone(),
            _ => panic!("expected Side frame"),
        };

        let q2_frames = h
            .send(
                1,
                Request::SideAsk {
                    token: 22,
                    question: "Queued second".into(),
                    quote: None,
                    images: Vec::new(),
                    agent: None,
                    model: None,
                    effort: None,
                    fast: None,
                    mode: Some("queue".into()),
                },
            )
            .unwrap();
        let q2_id = match &q2_frames[0].update {
            Update::Side { chat, .. } => chat.queue[1].id.clone(),
            _ => panic!("expected Side frame"),
        };

        // Steering q1 (different model) falls back to queue priority (moves/keeps at front).
        let steer_q1 = h
            .local
            .sideagents_service(
                &h.path,
                &mut h.resume,
                1,
                &json!({"action": "steer", "entry": q1_id}),
                &mut h.workspace,
                &h.responses,
            )
            .unwrap();
        assert_eq!(steer_q1["outcome"], "queued");
        let _ = h.events.try_recv();

        // Service replies settle through poll_side; the broker stays responsive.
        let request = json!({"action":"steer","entry":q2_id});
        assert!(
            h.local
                .start_side_steer(&h.path, &h.resume, 1, 31, &request, &h.responses)
        );
        assert_eq!(
            ctrl_rx.try_recv().unwrap(),
            runtime::Input::Steer("Queued second".into())
        );
        assert!(h.events.try_recv().is_err());
        assert!(
            h.local
                .start_side_steer(&h.path, &h.resume, 1, 32, &request, &h.responses)
        );
        let Update::Service(f) = h.events.try_recv().unwrap().unwrap().update else {
            panic!("expected busy")
        };
        assert_eq!(f.service_reply(), (32, Err("session_busy".into())));
        assert!(ctrl_rx.try_recv().is_err());
        ev_tx
            .send_blocking(WorkerMsg::Event(runtime::Event::SteerResult(false)))
            .unwrap();
        h.local.poll_side(&h.path, &h.resume, &h.responses).unwrap();
        let Update::Side { chat, .. } = h.events.try_recv().unwrap().unwrap().update else {
            panic!("expected queue")
        };
        assert_eq!(chat.queue[0].id, q2_id);
        let Update::Service(f) = h.events.try_recv().unwrap().unwrap().update else {
            panic!("expected queued")
        };
        assert_eq!(
            f.service_reply(),
            (
                31,
                Ok(json!({"action":"steer","entry":q2_id,"outcome":"queued"}))
            )
        );
        {
            let first = h
                .local
                .sidechat
                .sessions
                .get_mut("sess-1")
                .unwrap()
                .queue
                .front_mut()
                .unwrap();
            first.agent_id = Some("fake-agent".into());
        }
        assert_eq!(
            h.local.sideagents_service(
                &h.path,
                &mut h.resume,
                1,
                &request,
                &mut h.workspace,
                &h.responses
            ),
            Err("operation_restricted")
        );
        h.local
            .sidechat
            .sessions
            .get_mut("sess-1")
            .unwrap()
            .queue
            .front_mut()
            .unwrap()
            .agent_id = None;
        assert!(
            h.local
                .start_side_steer(&h.path, &h.resume, 1, 33, &request, &h.responses)
        );
        assert_eq!(
            ctrl_rx.try_recv().unwrap(),
            runtime::Input::Steer("Queued second".into())
        );
        ev_tx
            .send_blocking(WorkerMsg::Event(runtime::Event::SteerResult(true)))
            .unwrap();
        h.local.poll_side(&h.path, &h.resume, &h.responses).unwrap();
        assert!(!h.local.sidechat.has_queued("sess-1", &q2_id));
        assert!(matches!(
            h.events.try_recv().unwrap().unwrap().update,
            Update::Side { .. }
        ));
        let Update::Service(f) = h.events.try_recv().unwrap().unwrap().update else {
            panic!("expected steered")
        };
        assert_eq!(
            f.service_reply(),
            (
                33,
                Ok(json!({"action":"steer","entry":q2_id,"outcome":"steered"}))
            )
        );

        // Unqueue q1 works, and unqueuing missing id returns ok=false.
        let unq = h
            .send(
                1,
                Request::SideUnqueue {
                    token: 23,
                    entry: q1_id.clone(),
                },
            )
            .unwrap();
        assert!(matches!(
            unq.last().unwrap().update,
            Update::SideAck {
                token: 23,
                ok: true,
                ..
            }
        ));
        let unq_miss = h
            .send(
                1,
                Request::SideUnqueue {
                    token: 24,
                    entry: q1_id,
                },
            )
            .unwrap();
        assert!(matches!(
            unq_miss[0].update,
            Update::SideAck {
                token: 24,
                ok: false,
                ..
            }
        ));

        // Worker End settles entry as answered and clears busy().
        ev_tx
            .send_blocking(WorkerMsg::End(Ok(Outcome::Completed)))
            .unwrap();
        h.local.poll_side(&h.path, &h.resume, &h.responses).unwrap();
        assert!(!h.local.sidechat.busy());
        let done_ev = h.events.try_recv().unwrap().unwrap();
        let Update::Side { chat, .. } = done_ev.update else {
            panic!("expected final Side frame");
        };
        assert_eq!(chat.entries[0].status, crate::sidechat::Status::Answered);
        assert!(!chat.can_steer);
    }

    #[test]
    fn stop_clear_and_undo_lifecycle_and_image_queue_validation() {
        let mut h = Harness::new(json!([user_session("sess-1", "codex")]));
        h.bind(1, "sess-1", 2);
        let (ctrl_rx, _ev_tx) = h.install_active_run("sess-1", "codex", "entry-1", true);

        // Queue an image-bearing question while running -> persisted to blobs & queued.
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, PNG_BYTES);
        let queued = h
            .send(
                1,
                Request::SideAsk {
                    token: 30,
                    question: "Look at image".into(),
                    quote: None,
                    images: vec![crate::sidechat::SideImageInput {
                        mime_type: "image/png".into(),
                        data: Some(b64),
                        blob: None,
                        name: Some("pic.png".into()),
                        thumb: None,
                    }],
                    agent: None,
                    model: None,
                    effort: None,
                    fast: None,
                    mode: Some("steer".into()), // images fall back to queue rather than dropping
                },
            )
            .unwrap();
        assert_eq!(queued.len(), 2);
        assert!(matches!(
            queued[1].update,
            Update::SideAck {
                token: 30,
                ok: true,
                ..
            }
        ));

        // SideStop cancels active worker and clears queue.
        let stopped = h.send(1, Request::SideStop { token: 31 }).unwrap();
        assert!(matches!(
            stopped.last().unwrap().update,
            Update::SideAck {
                token: 31,
                ok: true,
                ..
            }
        ));
        assert_eq!(ctrl_rx.try_recv().unwrap(), runtime::Input::Cancel);
        assert!(h.local.sidechat.sessions["sess-1"].queue.is_empty());

        // SideClear empties entries and saves undo snapshot; undo restores with status=stopped.
        let cleared = h
            .send(
                1,
                Request::SideClear {
                    token: 32,
                    undo: false,
                },
            )
            .unwrap();
        assert!(matches!(
            cleared[0].update,
            Update::Side { ref chat, .. } if chat.entries.is_empty()
        ));
        assert!(matches!(
            cleared[1].update,
            Update::SideAck {
                token: 32,
                ok: true,
                ..
            }
        ));

        let undone = h
            .send(
                1,
                Request::SideClear {
                    token: 33,
                    undo: true,
                },
            )
            .unwrap();
        assert!(matches!(
            undone[0].update,
            Update::Side { ref chat, .. }
                if chat.entries.len() == 1
                    && chat.entries[0].status == crate::sidechat::Status::Stopped
        ));
        assert!(matches!(
            undone[1].update,
            Update::SideAck {
                token: 33,
                ok: true,
                ..
            }
        ));

        // Second undo fails because undo buffer was consumed.
        let undone_again = h
            .send(
                1,
                Request::SideClear {
                    token: 34,
                    undo: true,
                },
            )
            .unwrap();
        assert!(matches!(
            undone_again[0].update,
            Update::SideAck {
                token: 34,
                ok: false,
                ..
            }
        ));
    }
}
