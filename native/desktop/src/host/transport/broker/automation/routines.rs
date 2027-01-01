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
        || (dispatch.allow_subsessions && dispatch.project_path.is_none())
        || !dispatch.read_roots.is_empty()
        || dispatch.requires_delivery
    {
        return Err("operation_restricted");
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
        .ok_or("operation_restricted");
    }
    let Some(level) = dispatch.scope["level"].as_str() else {
        return Err("invalid_request");
    };
    let Some(web) = dispatch.scope["web"].as_bool() else {
        return Err("invalid_request");
    };
    if !matches!(level, "read" | "edit" | "commands") {
        return Err("invalid_request");
    }
    // Legacy scopes require the harness sandbox to enforce the same ceiling
    // natively, including network access.
    match (dispatch.agent_id.as_str(), level, web) {
        ("codex" | "deepseek", "read", false) => Ok("read-only".into()),
        ("codex" | "deepseek", "commands", false) => Ok("workspace-write".into()),
        _ => Err("operation_restricted"),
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
    let options = match &dispatch.options {
        Value::Null => &[][..],
        Value::Array(items) => items.as_slice(),
        _ => return Err("invalid_request"),
    };
    for option in options {
        let Some(id) = option
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Err("invalid_request");
        };
        let target = match id {
            "model" | "model_config" => &mut job.model,
            "effort" | "thought_level" | "reasoning_effort" | "model_reasoning_effort" => {
                &mut job.effort
            }
            _ => return Err("operation_restricted"),
        };
        if target.is_some() {
            return Err("invalid_request");
        }
        let value = option
            .get("value")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
            .ok_or("invalid_request")?;
        *target = Some(value);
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
        schedules::dispatch::check_standalone_delivery(path, data)?;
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
                        "allowSubsessions":dispatch.allow_subsessions,
                        "scope":dispatch.scope,"permissionMode":dispatch.permission_mode,
                    });
                    let result = mode(&dispatch).and_then(|mode| {
                        let job = job(&dispatch, &mode, &reference)?;
                        self.preflight_job(path, &job)?;
                        self.start_job(path, resume, workspace, responses, &job)
                            .map_err(committed)
                    });
                    let session = match result {
                        Ok(session) => session,
                        Err(code) => {
                            let mut outcome = completion(Err(code), false);
                            if dispatch.requires_delivery {
                                outcome.channel_unavailable = true;
                                outcome.error = Some(json!({"message":"bot_channel_unavailable"}));
                                outcome.output = Some(if self.locale() == "zh-CN" {
                                    "Bot 渠道不可用，定时任务未启动，未发送任何消息。".into()
                                } else {
                                    "Bot channel unavailable. The routine did not start and no message was sent.".into()
                                });
                            }
                            let tick =
                                schedules::finish_run(path, &dispatch.run_id, outcome, now_ms())?;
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
                    run_id,
                    session_id,
                    intent,
                    ..
                } => {
                    if let Some(run) = self.automation.runs.get_mut(&session_id)
                        && run.id == run_id
                    {
                        run.deadline = None;
                        if intent == "timed_out" {
                            run.timed_out = true;
                        }
                        self.cancel_job(&session_id)?;
                    } else {
                        return Err("conflict");
                    }
                }
                HostCommand::RefreshAgentLimits { .. } => {
                    // Cached limits are already re-evaluated when a pause expires.
                }
                HostCommand::DeleteSessions {
                    routine_id,
                    session_ids,
                    delete_routine_after,
                } => {
                    if session_ids.iter().any(|id| self.turns.owns(id)) {
                        return Err("session_busy");
                    }
                    let removed =
                        resume
                            .archives
                            .trim_routine_sessions(path, &routine_id, &session_ids)?;
                    resume.sessions.retain(|(s, _)| !removed.contains(s));
                    for session in session_ids {
                        let tick = schedules::record_session_gone(path, &session, now_ms())
                            .map_err(committed)?;
                        notify(responses, "routines", tick.notifications)?;
                        pending.extend(tick.host_commands);
                    }
                    self.search.invalidate();
                    if delete_routine_after {
                        let tick = schedules::complete_routine_delete(path, &routine_id, now_ms())
                            .map_err(committed)?;
                        notify(responses, "routines", tick.notifications)?;
                        pending.extend(tick.host_commands);
                    }
                }
                HostCommand::AnswerRoutineChange { .. } => {
                    return Err("operation_restricted");
                }
            }
        }
        Ok(())
    }

    // Drain running agents whose deadline elapsed without claiming new occurrences.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dispatch() -> RoutineExecutionDispatch {
        RoutineExecutionDispatch {
            run_id: "run-000000000001".into(),
            routine_id: "r-000000000001".into(),
            routine_name: "Check".into(),
            trigger: "schedule".into(),
            scheduled_for: Some(1_000),
            count: 1,
            agent_id: "codex".into(),
            project_path: Some("/work/repo".into()),
            read_roots: Vec::new(),
            bot_id: None,
            inherit_bot_agent: false,
            prompt: "Inspect repo".into(),
            options: json!([]),
            scope: json!({ "level": "read", "web": false }),
            permission_mode: None,
            allow_subsessions: false,
            report_policy: "always".into(),
            time_limit_minutes: 15,
            hold: None,
            started_outside: false,
            requires_delivery: false,
            run: json!({ "id": "run-000000000001", "startedAt": 1_000 }),
        }
    }

    #[test]
    fn mode_resolves_native_scopes_and_rejects_restricted_dispatches() {
        let mut d = sample_dispatch();
        assert_eq!(mode(&d).as_deref(), Ok("read-only"));

        d.scope = json!({ "level": "commands", "web": false });
        assert_eq!(mode(&d).as_deref(), Ok("workspace-write"));

        d.agent_id = "deepseek".into();
        assert_eq!(mode(&d).as_deref(), Ok("workspace-write"));

        // Unsupported legacy scope fails closed with operation_restricted.
        d.scope = json!({ "level": "edit", "web": false });
        assert_eq!(mode(&d), Err("operation_restricted"));

        // Malformed scope fails with invalid_request.
        d.scope = json!({ "level": "unknown", "web": false });
        assert_eq!(mode(&d), Err("invalid_request"));

        // Explicit permission_mode resolves ranked harnesses natively.
        d.agent_id = "claude-code".into();
        d.scope = json!({ "level": "read", "web": false });
        d.permission_mode = Some("accept-edits".into());
        assert_eq!(mode(&d).as_deref(), Ok("acceptEdits"));

        // Restricted flags fail closed with operation_restricted.
        let mut restricted = sample_dispatch();
        restricted.read_roots = vec!["/extra".into()];
        assert_eq!(mode(&restricted), Err("operation_restricted"));

        let mut bot = sample_dispatch();
        bot.bot_id = Some("bot-1".into());
        assert_eq!(mode(&bot), Err("operation_restricted"));

        let mut sub_no_proj = sample_dispatch();
        sub_no_proj.allow_subsessions = true;
        sub_no_proj.project_path = None;
        assert_eq!(mode(&sub_no_proj), Err("operation_restricted"));
    }

    #[test]
    fn job_options_map_model_and_effort_and_reject_invalid_or_unsupported_entries() {
        let reference = json!({ "runId": "run-1", "routineId": "r-000000000001" });
        let mut d = sample_dispatch();
        d.options = json!([
            { "id": "model_config", "value": "gpt-5" },
            { "id": "model_reasoning_effort", "value": "high" }
        ]);
        let built = job(&d, "read-only", &reference).unwrap();
        assert_eq!(built.model, Some("gpt-5"));
        assert_eq!(built.effort, Some("high"));

        // Missing/null options array is treated as empty.
        d.options = Value::Null;
        let empty = job(&d, "read-only", &reference).unwrap();
        assert_eq!(empty.model, None);
        assert_eq!(empty.effort, None);

        // Duplicate effort keys fail with invalid_request.
        d.options = json!([
            { "id": "effort", "value": "low" },
            { "id": "thought_level", "value": "high" }
        ]);
        assert!(matches!(
            job(&d, "read-only", &reference),
            Err("invalid_request")
        ));

        // Empty or non-string value fails with invalid_request.
        d.options = json!([{ "id": "model", "value": "" }]);
        assert!(matches!(
            job(&d, "read-only", &reference),
            Err("invalid_request")
        ));

        // Unsupported option id fails with operation_restricted.
        d.options = json!([{ "id": "fast", "value": true }]);
        assert!(matches!(
            job(&d, "read-only", &reference),
            Err("operation_restricted")
        ));
    }

    #[test]
    fn failed_dispatch_completion_never_marks_succeeded() {
        let failed = completion(Err("operation_restricted"), false);
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.stop_reason.as_deref(), Some("error"));
        assert_eq!(
            failed.error,
            Some(json!({ "message": "operation_restricted" }))
        );

        let timed = completion(Err("cancelled"), true);
        assert_eq!(timed.status, "timed_out");
        assert_eq!(timed.stop_reason, None);
        assert_eq!(timed.error, None);
    }
}
