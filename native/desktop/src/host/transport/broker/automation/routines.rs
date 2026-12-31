use super::*;
use schedules::{HostCommand, RoutineExecutionDispatch, RunCompletion};

pub(super) fn completion(result: ResultOf<&str>, timed_out: bool) -> RunCompletion {
    let status = match result {
        _ if timed_out => "timed_out",
        Ok(_) => "succeeded",
        Err("cancelled") => "cancelled",
        Err(_) => "failed",
    };
    RunCompletion {
        status: status.into(),
        stop_reason: match status {
            "failed" => Some("error".into()),
            "cancelled" => Some("cancelled".into()),
            _ => None,
        },
        output: result.ok().map(str::to_owned),
        error: result
            .err()
            .filter(|_| status == "failed")
            .map(|code| json!({"message":code})),
        ..Default::default()
    }
}

fn mode(dispatch: &RoutineExecutionDispatch) -> ResultOf<String> {
    if dispatch.bot_id.is_some()
        || dispatch.inherit_bot_agent
        || dispatch.started_outside
        || dispatch.hold.as_ref().is_some_and(|h| !h.is_null())
        || dispatch.allow_subsessions
        || !dispatch.read_roots.is_empty()
        || dispatch.requires_delivery
    {
        return Err("needs_host");
    }
    if let Some(level) = dispatch.permission_mode.as_deref() {
        return flow::resolve_step_permission_mode(
            Some(level),
            None,
            None,
            &dispatch.agent_id,
            true,
        )
        .mode
        .ok_or("needs_host");
    }
    // Legacy scopes need the host's per-tool gate unless the harness can
    // enforce the same ceiling on its own, including network access.
    match (
        dispatch.agent_id.as_str(),
        dispatch.scope["level"].as_str(),
        dispatch.scope["web"].as_bool(),
    ) {
        ("codex", Some("read"), Some(false)) => Ok("read-only".into()),
        ("codex", Some("commands"), Some(false)) => Ok("workspace-write".into()),
        _ => Err("needs_host"),
    }
}

fn job<'a>(
    dispatch: &'a RoutineExecutionDispatch,
    mode: &'a str,
    reference: &'a Value,
) -> ResultOf<Job<'a>> {
    let mut job = Job {
        agent: &dispatch.agent_id,
        project: dispatch.project_path.as_deref(),
        prompt: &dispatch.prompt,
        mode: Some(mode),
        routine: Some(reference),
        ..Default::default()
    };
    for option in dispatch.options.as_array().ok_or("needs_host")? {
        let target = match option["id"].as_str() {
            Some("model") => &mut job.model,
            Some("effort" | "thought_level" | "reasoning_effort") => &mut job.effort,
            _ => return Err("needs_host"),
        };
        if target.is_some() {
            return Err("needs_host");
        }
        *target = Some(
            option["value"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or("needs_host")?,
        );
    }
    Ok(job)
}

impl Local {
    pub(in super::super) fn routine_action(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
        data: &Value,
    ) -> ResultOf<Value> {
        let mut action =
            schedules::service_with_host(path, "routines", data, &resume.sessions, now_ms())?;
        if data["action"] == "readRunSession"
            && action.response["sessionId"]
                .as_str()
                .is_some_and(|id| self.automation.runs.contains_key(id))
        {
            action.response["status"] = json!("working");
        }
        notify(responses, "routines", action.notifications)?;
        self.routine_commands(path, resume, workspace, responses, action.host_commands)
            .map_err(committed)?;
        self.reschedule(path);
        Ok(action.response)
    }

    pub(in super::super) fn routine_commands(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
        commands: Vec<HostCommand>,
    ) -> ResultOf<()> {
        // Claims also include queued runs. Only a StartRun transfers execution
        // ownership, including promotions produced by finish_run/cancel_run.
        let mut pending = VecDeque::from(commands);
        while let Some(command) = pending.pop_front() {
            match command {
                HostCommand::StartRun(dispatch) => {
                    let reference = json!({
                        "runId":dispatch.run_id,"routineId":dispatch.routine_id,
                        "trigger":dispatch.trigger,"scheduledFor":dispatch.scheduled_for,
                    });
                    let result = mode(&dispatch).and_then(|mode| {
                        if schedules::dispatch::requires_session_cleanup(
                            path,
                            &dispatch.routine_id,
                        )? {
                            return Err("needs_host");
                        }
                        let job = job(&dispatch, &mode, &reference)?;
                        self.preflight_job(path, &job)?;
                        self.start_job(path, resume, workspace, responses, &job)
                            .map_err(committed)
                    });
                    let session = match result {
                        Ok(session) => session,
                        Err("needs_host") => {
                            self.routine_runs.push(schedules::RoutineClaim {
                                routine_id: dispatch.routine_id,
                                run_id: dispatch.run_id,
                            });
                            continue;
                        }
                        Err(code) => {
                            let tick = schedules::finish_run(
                                path,
                                &dispatch.run_id,
                                completion(Err(code), false),
                                now_ms(),
                            )?;
                            notify(responses, "routines", tick.notifications)?;
                            pending.extend(tick.host_commands);
                            continue;
                        }
                    };
                    let now = now_ms();
                    let started = dispatch.run["startedAt"].as_i64().unwrap_or(now);
                    let deadline =
                        started.saturating_add(dispatch.time_limit_minutes.saturating_mul(60_000));
                    self.automation.runs.insert(
                        session.clone(),
                        Run {
                            id: dispatch.run_id.clone(),
                            deadline: Some(deadline),
                            timed_out: false,
                        },
                    );
                    let events = schedules::record_run_session_created(
                        path,
                        &dispatch.run_id,
                        &session,
                        now,
                    )
                    .and_then(|mut events| {
                        events.extend(schedules::record_run_turn_started(
                            path,
                            &dispatch.run_id,
                            now,
                        )?);
                        Ok(events)
                    });
                    match events {
                        Ok(events) => notify(responses, "routines", events)?,
                        Err(error) => {
                            self.cancel_job(&session)?;
                            return Err(committed(error));
                        }
                    }
                }
                HostCommand::CancelSession {
                    run_id, session_id, ..
                } => {
                    if let Some(run) = self.automation.runs.get_mut(&session_id)
                        && run.id == run_id
                    {
                        run.deadline = None;
                        self.cancel_job(&session_id)?;
                    } else {
                        return Err("conflict");
                    }
                }
                HostCommand::RefreshAgentLimits { .. } => {
                    self.automation.handoff = true;
                }
                HostCommand::DeleteSessions { .. } | HostCommand::AnswerRoutineChange { .. } => {
                    return Err("operation_restricted");
                }
            }
        }
        Ok(())
    }

    pub(in super::super) fn include_queued_runs(&mut self, path: &Path) -> ResultOf<()> {
        if !self.routine_runs.is_empty() {
            self.routine_runs
                .extend(schedules::dispatch::queued_claims(path)?);
        }
        Ok(())
    }

    // During handoff, drain running agents without claiming new occurrences.
    pub(in super::super) fn poll_active_routines(&mut self) -> ResultOf<Option<i64>> {
        let now = now_ms();
        let mut stop = Vec::new();
        for (session, run) in &mut self.automation.runs {
            if run.deadline.is_some_and(|at| at <= now) {
                stop.push(session.clone());
                run.deadline = None;
                run.timed_out = true;
            }
        }
        for session in stop {
            self.cancel_job(&session)?;
        }
        Ok(self
            .automation
            .runs
            .values()
            .filter_map(|r| r.deadline)
            .min())
    }
}
