//! The profile owner is the only thread that commits transcripts. A child may
//! stream on its own thread, but it cannot write the index or publish UI rows.
mod approvals;
mod edits;
mod handoff;
pub(super) use edits::steer_reply;
mod jobs;
mod launch;
mod memory;
mod remote;
mod subsessions;
pub(super) use jobs::Job;
#[cfg(test)]
mod tests;

use super::*;
use crate::host::review::Reply;
use kettu_host_core::desktop::{
    history::live::Projection,
    management::turn::{TurnContent, Writer},
    runtime::{self, Outcome, Turn},
};
use std::sync::mpsc;

struct PlannedTurn {
    turn: Turn,
    routes: runtime::mcp::router::Routes,
    skill_context: Option<String>,
    submission: Option<TurnContent>,
    media: runtime::attachments::Attachments,
    builtin: Option<runtime::builtin::BuiltinMcpServer>,
    job: Option<jobs::Progress>,
}

enum Change {
    Event(runtime::Event),
    End(ResultOf<Outcome>),
}

struct Driver {
    controls: mpsc::Sender<runtime::Input>,
    changes: Receiver<Change>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Driver {
    fn spawn(
        turn: Turn,
        wake: Sender<Next>,
        generation: u64,
        previous: Option<String>,
    ) -> ResultOf<Self> {
        let (controls, input) = mpsc::channel();
        // Bound outstanding agent data even if the broker is finishing a disk
        // operation. Only a small, generation-tagged signal goes on the queue.
        let (output, changes) = bounded(32);
        let worker = thread::Builder::new()
            .name("desktop-turn".into())
            .spawn(move || {
                let publish = |change| -> ResultOf<()> {
                    output.send_blocking(change).map_err(|_| DISCONNECTED)?;
                    wake.try_send(Next::Turn(generation))
                        .map_err(|_| DISCONNECTED)
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    turn.drive_after(previous.as_deref(), input, |event| {
                        publish(Change::Event(event))
                    })
                }))
                .unwrap_or(Err("agent_disconnected"));
                let _ = publish(Change::End(result));
            })
            .map_err(|_| "agent_unavailable")?;
        Ok(Self {
            controls,
            changes,
            worker: Some(worker),
        })
    }

    fn send(&self, input: runtime::Input) -> ResultOf<()> {
        self.controls.send(input).map_err(|_| "agent_disconnected")
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.changes.close();
        let _ = self.controls.send(runtime::Input::Cancel);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Active {
    session: String,
    routes: runtime::mcp::router::Routes,
    id: usize,
    epoch: u32,
    writer: Writer,
    projection: Projection,
    live_start: i64,
    board_started: bool,
    length: usize,
    driver: Option<Driver>,
    waiting: Option<(String, Turn)>,
    // The driver may read a materialized image until its process exits.
    _media: runtime::attachments::Attachments,
    stopped: bool,
    steering: Option<edits::Steering>,
    send_now: Option<String>,
    approvals: approvals::Pending,
    builtin: Option<runtime::builtin::BuiltinMcpServer>,
    job: Option<jobs::Progress>,
}

impl Active {
    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.routes.cancel();
        if let Some(server) = &self.builtin {
            server.cancel();
        }
        if let Some(worker) = &self.driver {
            // Closed controls mean drive has returned. Its queued End still
            // owns settlement, including a timeout racing the reply.
            let _ = worker.send(runtime::Input::Cancel);
        }
    }

    fn bound(&self, resume: &Resume) -> bool {
        resume.bound(self.id) == Some(self.session.as_str())
            && resume.rows[&self.id.to_string()]["epoch"] == self.epoch
    }

    fn publish_start(
        &mut self,
        entries: Vec<Value>,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        self.publish(entries, true, resume, responses)?;
        // A sidebar row outlives its transcript subscription. Send the committed
        // title under the catalog handle even if the user has already left.
        if let Some(title) = self.writer.derived_title()
            && let Some((session, handle)) =
                resume.sessions.iter().find(|(id, _)| *id == self.session)
        {
            emit(
                responses,
                Response {
                    v: VERSION,
                    update: Update::SessionTitle {
                        session: session.clone(),
                        handle: handle.clone(),
                        title: title.to_owned(),
                    },
                },
            )?;
        }
        Ok(())
    }

    fn publish(
        &mut self,
        entries: Vec<Value>,
        running: bool,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        // Usage events can resolve the model, and finish commits queued changes.
        self.projection
            .set_model(self.writer.model.as_deref(), self.writer.effort.as_deref());
        if let Some(frame) = self.projection.apply(entries, running).map_err(committed)? {
            self.length = frame["from"].as_u64().ok_or("snapshot_failed")? as usize
                + frame["messages"].as_array().ok_or("snapshot_failed")?.len();
            if !self.bound(resume) {
                return Ok(());
            }
            emit(
                responses,
                serde_json::from_value(frame).map_err(|_| "snapshot_failed")?,
            )?;
        }
        Ok(())
    }

    fn finish(
        &mut self,
        result: ResultOf<Outcome>,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        revoke_routes(&mut self.routes);
        if let Some(server) = self.builtin.take() {
            // Revoke the turn synchronously. A client still reading its
            // response must not delay approvals in other sessions.
            server.cancel();
            smol::spawn(smol::unblock(move || drop(server))).detach();
        }
        self.driver.take();
        self.waiting.take();
        let changed = self
            .writer
            .finish(result, now_ms() as u64)
            .map_err(committed)?;
        self.publish(changed, false, resume, responses)
    }

    fn handle(
        &mut self,
        request: &Request,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        match request {
            Request::Cancel => {
                self.stop();
                Ok(())
            }
            Request::Choose {
                entry,
                request,
                binding: Some(binding),
                reply: Reply::Option { option, note: None },
            } if !self.stopped
                && self.writer.matches_permission(entry, request)
                && self.projection.permits(entry, request, binding, option) =>
            {
                let worker = self.driver.as_ref().ok_or("conflict")?;
                let changed = self
                    .writer
                    .choose(request, option, now_ms() as u64)
                    .map_err(committed)?;
                worker.send(runtime::Input::Choice {
                    request: request.clone(),
                    option: option.clone(),
                })?;
                self.publish(changed, true, resume, responses)
            }
            Request::Choose { .. } => Err("conflict"),
            _ => Err("session_busy"),
        }
    }
}

pub(super) fn revoke_routes(routes: &mut runtime::mcp::router::Routes) {
    if !routes.is_empty() {
        routes.cancel();
        let routes = std::mem::take(routes);
        smol::spawn(smol::unblock(move || drop(routes))).detach();
    }
}

pub(super) struct Turns {
    pub(super) router: runtime::mcp::router::Pool,
    next: u64,
    running: HashMap<u64, Active>,
    pub(super) wake: Sender<Next>,
    pub(super) pending: Receiver<Next>,
}

impl Default for Turns {
    fn default() -> Self {
        let (wake, pending) = async_channel::unbounded();
        Self {
            router: Default::default(),
            next: 0,
            running: HashMap::new(),
            wake,
            pending,
        }
    }
}

fn committed(error: &'static str) -> &'static str {
    // Committed operations must report a stable code to the initiating client.
    // Filesystem or child-process diagnostics are not part of the wire format.
    if !error.is_empty()
        && error.len() <= 64
        && error
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        error
    } else {
        "request_failed"
    }
}

fn failure(command: &CommandLine, reason: &'static str) -> ResultOf<Response> {
    let (action, epoch, entry) = match &command.request {
        Request::Create { epoch, .. } => ("create", Some(*epoch), None),
        Request::Retry { epoch } => ("retry", Some(*epoch), None),
        Request::Cancel => ("cancel", None, None),
        Request::Choose { entry, .. } => ("choose", None, Some(entry)),
        Request::Resume => ("resume", None, None),
        Request::Queue { .. } => ("queue", None, None),
        Request::Unqueue { entry } => ("unqueue", None, Some(entry)),
        Request::SendNow { entry } => ("sendnow", None, Some(entry)),
        Request::Open { epoch, .. } => ("open", Some(*epoch), None),
        Request::Page => ("page", None, None),
        _ => ("prompt", None, None),
    };
    serde_json::from_value(json!({
        "v":VERSION, "op":"failure", "action":action, "id":command.id,
        "epoch":epoch,"entry":entry,"error":reason,
        "token":match &command.request {Request::Queue{token,..}=>Some(*token),_=>None}
    }))
    .map_err(|_| "snapshot_failed")
}

impl Turns {
    fn start(
        &mut self,
        mut writer: Writer,
        plan: PlannedTurn,
        id: usize,
        epoch: u32,
        session: &str,
        base: usize,
        more: bool,
        waiting: Option<String>,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if self.owns(session) {
            return Err("session_busy");
        }
        self.next = self.next.checked_add(1).ok_or("request_failed")?;
        let generation = self.next;
        let live_start = writer.next_position();
        let PlannedTurn {
            mut turn,
            routes,
            skill_context,
            submission,
            media,
            builtin,
            job,
        } = plan;
        routes.activate(session, &turn.cwd)?;
        let now = now_ms() as u64;
        let mut changed = match submission {
            Some(content) => writer.start_with_content(&turn.text, now, content),
            None => writer.start(&turn.text, now),
        }
        .map_err(committed)?;
        if let Some(context) = skill_context {
            turn.text = format!("{context}\n{}", turn.text);
        }
        // Recovered entries belong to the already projected prefix. Only
        // the new user message and subsequent events form the live suffix.
        changed.retain(|item| matches!(item["kind"].as_str(), Some("user" | "takeover")));
        let mut active = Active {
            session: session.to_owned(),
            routes,
            id,
            epoch,
            writer,
            length: base,
            live_start,
            board_started: false,
            projection: Projection::new(session, id, epoch, base, more),
            driver: None,
            waiting: None,
            stopped: false,
            steering: None,
            send_now: None,
            approvals: Default::default(),
            _media: media,
            builtin,
            job,
        };
        if let Err(error) = active.publish_start(changed, resume, responses) {
            active
                .writer
                .finish(Err(error), now_ms() as u64)
                .map_err(committed)?;
            return Err(error);
        }
        if let Some(folder) = waiting {
            active.waiting = Some((folder, turn));
        } else {
            match Driver::spawn(
                turn,
                self.wake.clone(),
                generation,
                active.writer.previous_turn.clone(),
            ) {
                Ok(driver) => active.driver = Some(driver),
                Err(error) => {
                    active.finish(Err(error), resume, responses)?;
                    return Err(error);
                }
            }
        }
        self.running.insert(generation, active);
        Ok(())
    }

    pub(super) fn interactive_job(&self, session: &str) -> bool {
        self.running
            .values()
            .any(|a| a.session == session && a.job.as_ref().is_some_and(|j| !j.bot))
    }

    pub(super) fn grant(&self, generation: u64) -> Option<(&str, &str, bool, Option<&str>)> {
        let active = self.running.get(&generation)?;
        (active.builtin.is_some() && !active.stopped && active.driver.is_some()).then_some((
            active.session.as_str(),
            active.writer.agent.as_str(),
            active.job.is_some(),
            active.writer.mode.as_deref(),
        ))
    }

    pub(super) fn set_plan(
        &mut self,
        generation: u64,
        items: &[Value],
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let active = self.running.get_mut(&generation).ok_or("session_closed")?;
        let plan = active.writer.set_plan(items, now_ms() as u64)?;
        let frame = active
            .projection
            .set_task_plan(plan, active.length)
            .map_err(committed)?;
        if active.bound(resume) {
            emit(
                responses,
                serde_json::from_value(frame).map_err(|_| "snapshot_failed")?,
            )?;
        }
        let done = items
            .iter()
            .filter(|item| item["status"] == "completed")
            .count();
        let next = items
            .iter()
            .find(|item| item["status"] == "in_progress")
            .or_else(|| items.iter().find(|item| item["status"] == "pending"))
            .map(|item| &item["content"]);
        Ok(json!({"done":done,"total":items.len(),"next":next}))
    }

    pub(super) fn tool_ports(&self) -> impl Iterator<Item = u16> + '_ {
        self.running
            .values()
            .filter_map(|a| a.builtin.as_ref().map(|s| s.port()))
    }

    pub(super) fn routed_ports(&self) -> impl Iterator<Item = u16> + '_ {
        self.running.values().flat_map(|a| a.routes.ports())
    }

    pub(super) fn mcp_link(&self, session: &str, id: &str) -> Option<runtime::mcp::router::Link> {
        self.running
            .values()
            .find(|a| a.session == session && !a.stopped && a.driver.is_some())?
            .routes
            .link(id)
    }

    pub(super) fn busy(&self) -> bool {
        !self.running.is_empty()
    }

    pub(super) fn cancel_session(&mut self, session: &str) -> ResultOf<()> {
        let active = self
            .running
            .values_mut()
            .find(|a| a.session == session)
            .ok_or("not_found")?;
        active.stop();
        Ok(())
    }

    pub(super) fn owns(&self, session: &str) -> bool {
        self.running.values().any(|a| a.session == session)
    }

    pub(super) fn shutdown(&mut self) -> ResultOf<()> {
        for active in self.running.values_mut() {
            active.stop();
        }
        let mut result = Ok(());
        for (_, mut active) in self.running.drain() {
            active.builtin.take();
            active.driver.take();
            if let Err(error) = active.writer.finish(Err("interrupted"), now_ms() as u64) {
                result = Err(committed(error));
            }
        }
        result
    }
}

impl Drop for Turns {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

impl Local {
    pub(super) fn turn_command(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        command: &CommandLine,
        workspace: &mut Workspace,
        inbox: &mut Inbox,
    ) -> Option<Vec<Response>> {
        let result = self.dispatch_turn(path, resume, command, workspace, inbox);
        match result {
            Ok(()) => Some(Vec::new()),
            Err(error) => Some(vec![
                failure(command, committed(error)).expect("typed failure frame"),
            ]),
        }
    }

    fn dispatch_turn(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        command: &CommandLine,
        workspace: &mut Workspace,
        inbox: &mut Inbox,
    ) -> ResultOf<()> {
        if let Request::Retry { epoch } = &command.request {
            return self.retry_turn(path, resume, command.id, *epoch, inbox.responses);
        }
        if matches!(
            command.request,
            Request::Queue { .. }
                | Request::Unqueue { .. }
                | Request::SendNow { .. }
                | Request::Resume
        ) {
            return self
                .queue_command(path, resume, command, inbox.responses)
                .map_err(committed);
        }
        if matches!(command.request, Request::Open { .. } | Request::Page) {
            return self
                .reopen_turn(path, resume, command, workspace, inbox.responses)
                .map_err(committed);
        }
        if let Some((&generation, active)) = self
            .turns
            .running
            .iter_mut()
            .find(|(_, a)| a.id == command.id && a.bound(resume))
        {
            if let Some(decision) =
                active.answer_action(&command.request, resume, inbox.responses)?
            {
                decision.run(self, path, resume, workspace, inbox.responses);
                return Ok(());
            }
            active.handle(&command.request, resume, inbox.responses)?;
            if active.job.is_some() && matches!(command.request, Request::Choose { .. }) {
                let session = active.session.clone();
                return self
                    .automation_permission(path, inbox.responses, &session, false)
                    .map_err(committed);
            }
            if active.stopped && active.waiting.is_some() {
                self.settle_turn(
                    generation,
                    Ok(Outcome::Cancelled),
                    path,
                    resume,
                    workspace,
                    inbox.responses,
                )?;
            }
            return Ok(());
        }
        match &command.request {
            Request::Create { .. } => self.create(path, resume, command, workspace, inbox),
            Request::Prompt { .. } => self.prompt(path, resume, command, inbox.responses),
            Request::Choose { .. } => Err("conflict"),
            Request::Cancel => Err("session_closed"),
            _ => Err("unsupported_op"),
        }
    }

    fn reopen_turn(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        command: &CommandLine,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let id = command.id;
        let key = id.to_string();
        let (session, epoch, before) = match &command.request {
            Request::Open { session, epoch } => (session.as_str(), *epoch, None),
            Request::Page => {
                let session = resume.bound(id).ok_or("invalid_session_id")?;
                let epoch = resume.rows[&key]["epoch"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or("invalid_session_id")?;
                (
                    session,
                    epoch,
                    Some(*self.older.get(&id).ok_or("not_found")?),
                )
            }
            _ => return Err("invalid_request"),
        };
        let active = self
            .turns
            .running
            .values_mut()
            .find(|a| a.session == session)
            .ok_or("session_closed")?;
        if epoch == 0 || (active.id != id && active.bound(resume)) {
            return Err("invalid_session_id");
        }
        let page = active
            .projection
            .reattach(path, id, epoch, active.live_start, before)?;
        let frames = self.replay(id, page).ok_or("snapshot_failed")?;
        let active = self
            .turns
            .running
            .values_mut()
            .find(|a| a.session == session)
            .ok_or("session_closed")?;
        active.id = id;
        active.epoch = epoch;
        active.length = self.lengths[&id];
        if before.is_none() {
            self.draft_agents.remove(&id);
            self.worktrees.detach(id);
            workspace.bind(id, Some(session));
            resume.rows.insert(
                key,
                serde_json::to_value(command).map_err(|_| "request_failed")?,
            );
        }
        for response in frames {
            emit(responses, response)?;
        }
        Ok(())
    }

    pub(super) fn turn_event(
        &mut self,
        generation: u64,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let Some(active) = self.turns.running.get_mut(&generation) else {
            return Ok(());
        };
        if active
            .job
            .as_ref()
            .and_then(|j| j.child_cancel.as_ref())
            .is_some_and(|c| c.is_cancelled())
        {
            active.stop();
        }
        let Some(driver) = &active.driver else {
            return Ok(());
        };
        let outcome = match driver.changes.try_recv() {
            Ok(Change::Event(runtime::Event::SteerResult(accepted))) => {
                return active.finish_steer(path, resume, responses, accepted);
            }
            Ok(Change::Event(event)) => {
                if matches!(&event, runtime::Event::Permission { .. })
                    && active.writer.is_limit_continuation()
                    && !active.bound(resume)
                {
                    return self.settle_turn(
                        generation,
                        Err("permission_denied"),
                        path,
                        resume,
                        workspace,
                        responses,
                    );
                }
                if matches!(&event, runtime::Event::Permission { request, .. } if request.trim().starts_with(approvals::PREFIX))
                {
                    return self.settle_turn(
                        generation,
                        Err("invalid_request"),
                        path,
                        resume,
                        workspace,
                        responses,
                    );
                }
                let permission =
                    matches!(event, runtime::Event::Permission { .. }) && active.job.is_some();
                if permission
                    && active
                        .job
                        .as_ref()
                        .is_some_and(|j| j.bot || j.child_reply.is_some())
                {
                    return self.settle_turn(
                        generation,
                        Err("permission_denied"),
                        path,
                        resume,
                        workspace,
                        responses,
                    );
                }
                if matches!(
                    &event,
                    runtime::Event::Session(_) | runtime::Event::BoardUpdate(_)
                ) && kettu_host_core::desktop::board::live::is_acp_agy_agent(
                    &active.writer.agent,
                ) {
                    let now = now_ms() as u64;
                    if !active.board_started {
                        self.board_live.on_turn_started(
                            &mut self.board,
                            &active.session,
                            &active.writer.agent,
                            active.writer.resume.as_deref(),
                            now,
                        );
                        active.board_started = true;
                    }
                    if let runtime::Event::BoardUpdate(update) = &event {
                        self.board_live.observe_acp_update(
                            &mut self.board,
                            &active.session,
                            &active.writer.agent,
                            update,
                            true,
                            now,
                        );
                    } else {
                        self.board_live.observe_runtime_event(
                            &mut self.board,
                            &active.session,
                            &active.writer.agent,
                            &event,
                            now,
                        );
                    }
                }
                if let Some(job) = &mut active.job {
                    job.record(&event);
                }
                match active
                    .writer
                    .apply(&event, now_ms() as u64)
                    .and_then(|entries| active.publish(entries, true, resume, responses))
                {
                    Ok(()) if permission => {
                        let session = active.session.clone();
                        return self.automation_permission(path, responses, &session, true);
                    }
                    Ok(()) => return Ok(()),
                    Err(reason) => Err(committed(reason)),
                }
            }
            Ok(Change::End(outcome)) => outcome,
            Err(_) => Err("agent_disconnected"),
        };
        self.settle_turn(generation, outcome, path, resume, workspace, responses)
    }

    fn settle_turn(
        &mut self,
        generation: u64,
        outcome: ResultOf<Outcome>,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let Some(mut active) = self.turns.running.remove(&generation) else {
            return Ok(());
        };
        self.sync_device_rows(path, resume, responses);
        let outcome = if active.stopped {
            Ok(Outcome::Cancelled)
        } else {
            outcome
        };
        let completed = outcome == Ok(Outcome::Completed);
        if active.board_started {
            self.board_live.on_turn_ended(
                &mut self.board,
                &active.session,
                !completed,
                now_ms() as u64,
            );
            active
                .writer
                .background_tasks(self.board.merged_tasks(&active.session, None));
        }
        let result = match outcome {
            Ok(Outcome::Completed) => Ok(()),
            Ok(Outcome::Cancelled) => Err("cancelled"),
            Err(reason) => Err(reason),
        };
        for linked in self.turns.running.values_mut() {
            if linked
                .job
                .as_ref()
                .and_then(|j| j.routine.as_ref())
                .is_some_and(|r| r["parentSessionId"] == active.session)
            {
                linked.stop();
            }
        }
        // An agent can exit after consuming a steer but before acknowledging it.
        // Preserve the queued copy for the user without dispatching it twice.
        let unacknowledged = active.steering.is_some();
        active.finish_steer(path, resume, responses, false)?;
        let changed_controls = active.writer.has_pending_controls();
        active.finish(outcome, resume, responses)?;
        if let Some(record) = active.writer.take_usage_record() {
            self.record_usage(path, record, responses)?;
        }
        self.insights
            .notify_stale(&active.session, true, true, responses)?;
        // Completion may immediately start the next turn on this binding.
        if active.bound(resume) {
            self.lengths.insert(active.id, active.length);
            if changed_controls && active.job.is_none() {
                self.refresh_edit(path, resume, active.id, responses)?;
            }
            // A timer is authorized for one continuation. It must not launch
            // a second turn with the interactive set of MCP tools.
            let advance = completed && !active.writer.is_limit_continuation();
            if active.job.is_none() && !unacknowledged && (advance || active.send_now.is_some()) {
                self.advance_queue(
                    path,
                    resume,
                    active.id,
                    active.send_now.as_deref(),
                    responses,
                )?;
            }
        }
        if let Some(job) = active.job.take() {
            let result = result.and_then(|_| job.output());
            if let Some(reply) = &job.child_reply {
                let _ = reply.send(result.map(
                    |text| json!({"session_id":active.session,"status":"completed","result":text}),
                ));
            } else if job.bot {
                self.webhook_finished(path, resume, workspace, responses, &active.session, result)?;
            } else {
                self.automation_finished(
                    path,
                    resume,
                    workspace,
                    responses,
                    &active.session,
                    result,
                )?;
            }
        }
        if completed {
            self.star_changed(path, responses, true)?;
        }
        let mut catalog = self.refresh_directory(path, resume, workspace, false);
        if let Some(row) = catalog["sessions"]
            .as_array_mut()
            .and_then(|rows| rows.iter_mut().find(|row| row["id"] == active.session))
            && let Some((_, handle)) = resume.sessions.iter().find(|(id, _)| id == &active.session)
        {
            row["handle"] = json!(handle);
            let session = serde_json::from_value(row.take()).map_err(|_| "snapshot_failed")?;
            emit(
                responses,
                Response {
                    v: VERSION,
                    update: Update::Summary { session },
                },
            )?;
        }
        Ok(())
    }

    pub(super) fn resume_setup(
        &mut self,
        folder: &str,
        ready: bool,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if self.worktrees.setup_running(folder) {
            return Ok(());
        }
        let Some((&generation, active)) = self.turns.running.iter_mut().find(|(_, active)| {
            active
                .waiting
                .as_ref()
                .is_some_and(|(root, _)| workspace::same_workspace_path(root, folder))
        }) else {
            return Ok(());
        };
        let (_, turn) = active.waiting.take().ok_or("request_failed")?;
        let error = if ready {
            match Driver::spawn(
                turn,
                self.turns.wake.clone(),
                generation,
                active.writer.previous_turn.clone(),
            ) {
                Ok(driver) => {
                    active.driver = Some(driver);
                    return Ok(());
                }
                Err(error) => error,
            }
        } else {
            "worktree_setup_failed"
        };
        self.settle_turn(generation, Err(error), path, resume, workspace, responses)
    }
}
