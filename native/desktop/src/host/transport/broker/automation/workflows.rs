use super::*;
use flow::{AgentDispatch, ExecutionAction, ExecutionOutcome};
use kettu_host_core::desktop::{artifacts, jobs};

impl Automation {
    fn reference(&self, path: &Path, step: &AgentDispatch) -> ResultOf<Value> {
        if let Some(session) = &step.resume_session_id {
            if let Some(binding) = self.references.get(session) {
                if binding.source["taskId"] != step.task_id
                    || binding.source["stepId"] != step.step_id
                {
                    return Err("operation_restricted");
                }
                return Ok(binding.source.clone());
            }
            return flow::session_source(path, &step.task_id, &step.step_id, session)?
                .ok_or("conflict");
        }
        Ok(json!({
            "taskId":step.task_id, "stepId":step.step_id, "roundId":step.round_id,
            "stepName":step.step_name, "round":step.round_n, "titleLocked":true,
        }))
    }
}

fn job<'a>(step: &'a AgentDispatch, reference: &'a Value) -> ResultOf<Job<'a>> {
    // Never inherit a CLI's unrestricted default for unattended work.
    let mode = match step.mode.as_deref() {
        Some(mode) if !step.read_only || mode == "read-only" => mode,
        None if !step.read_only && step.permission_level.is_none() => {
            flow::default_safe_step_mode(&step.agent_id).ok_or("operation_restricted")?
        }
        None if step.read_only
            && matches!(
                flow::default_safe_step_mode(&step.agent_id),
                Some("read-only")
            ) =>
        {
            "read-only"
        }
        _ => return Err("operation_restricted"),
    };
    Ok(Job {
        agent: &step.agent_id,
        project: Some(step.cwd.to_str().ok_or("project_unavailable")?),
        session: step.resume_session_id.as_deref(),
        model: step.model.as_deref(),
        mode: Some(mode),
        effort: step.effort.as_deref(),
        prompt: &step.prompt,
        mcp: &step.required_mcp,
        skills: &step.required_skills,
        task: Some(reference),
        ..Default::default()
    })
}

fn followup<'a>(
    binding: &'a Binding,
    task: &str,
    session: &'a str,
    text: &'a str,
) -> ResultOf<Job<'a>> {
    let reference = &binding.source;
    if reference["taskId"] != task {
        return Err("operation_restricted");
    }
    Ok(Job {
        session: Some(session),
        prompt: text,
        task: Some(reference),
        mcp: &binding.mcp,
        skills: &binding.skills,
        ..Default::default()
    })
}

impl Local {
    pub(in super::super) fn recover_workflows(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let tasks = flow::restart_tasks(path)?;
        let mut bindings = HashMap::new();
        for task in &tasks {
            for (session, step) in &task.sessions {
                if bindings
                    .insert(
                        session.clone(),
                        Binding {
                            round: step.round.clone(),
                            source: step.source.clone(),
                            skills: step.skills.clone(),
                            mcp: step.mcp.clone(),
                        },
                    )
                    .is_some()
                {
                    return Err("conflict");
                }
            }
        }
        let report = flow::recover_on_restart(
            path,
            &self.registered_agents(),
            flow::RecoveryOptions::default(),
            now_ms(),
        )?;
        if report.skipped_remote != 0 {
            return Err("operation_restricted");
        }
        self.automation.references = bindings;
        self.automation
            .tasks
            .extend(tasks.iter().map(|t| t.id.clone()));
        for task in tasks {
            let actions = report
                .actions
                .iter()
                .filter(|a| match a {
                    ExecutionAction::DispatchAgent(step) => step.task_id == task.id,
                    ExecutionAction::CancelSession { task_id, .. }
                    | ExecutionAction::SendMessage { task_id, .. }
                    | ExecutionAction::PersistDocument { task_id, .. } => task_id == &task.id,
                })
                .cloned()
                .collect();
            self.apply_workflow(
                path,
                resume,
                workspace,
                responses,
                ExecutionOutcome {
                    task_id: task.id,
                    status: "running".to_owned(),
                    actions,
                    events: vec![],
                    reply: Value::Null,
                },
            )
            .map_err(committed)?;
        }
        self.reschedule(path);
        Ok(())
    }

    pub(in super::super) fn execute_workflow(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
        service: &str,
        data: &Value,
    ) -> ResultOf<Value> {
        if service == "tasks"
            && matches!(
                data["action"].as_str(),
                Some("promptStepSession" | "cancelStepSession")
            )
        {
            return self.control_step(path, resume, workspace, responses, data);
        }
        let now = now_ms();
        let raw = self.registered_agents();
        let preview =
            flow::preview_execute(path, &raw, service, data, now)?.ok_or("unsupported_op")?;
        for action in &preview.actions {
            match action {
                ExecutionAction::DispatchAgent(step) => {
                    let source = self.automation.reference(path, step)?;
                    self.preflight_job(path, &job(step, &source)?)?;
                }
                ExecutionAction::SendMessage {
                    task_id,
                    session_id,
                    text,
                    round_id,
                } => {
                    let source = self
                        .automation
                        .references
                        .get(session_id)
                        .ok_or("conflict")?;
                    if source.round != *round_id {
                        return Err("conflict");
                    }
                    self.preflight_job(path, &followup(source, task_id, session_id, text)?)?;
                }
                ExecutionAction::CancelSession {
                    task_id,
                    round_id,
                    session_id,
                } => {
                    if self.turns.owns(session_id) && !self.owns_step(session_id, task_id, round_id)
                    {
                        return Err("operation_restricted");
                    }
                }
                ExecutionAction::PersistDocument {
                    task_id,
                    round_id,
                    session_id,
                    project_path,
                    title,
                    content,
                    ..
                } => {
                    let source = self
                        .automation
                        .references
                        .get(session_id)
                        .ok_or("conflict")?;
                    if source.source["taskId"] != *task_id || source.round != *round_id {
                        return Err("operation_restricted");
                    }
                    let project = project_path.to_str().ok_or("project_unavailable")?;
                    flow::verify_project_authorized(path, &resume.projects, project)?;
                    if title.trim().is_empty() || content.trim().is_empty() {
                        return Err("invalid_request");
                    }
                }
            }
        }

        let outcome = flow::try_execute(path, &raw, service, data, now)?.ok_or("unsupported_op")?;
        let start = outcome.reply.clone();
        let mut view = self
            .apply_workflow(path, resume, workspace, responses, outcome)
            .map_err(committed)?;
        self.reschedule(path);
        if service == "workflows" || data["action"] == "overviewStep" {
            return Ok(start);
        }
        view["action"] = data["action"].clone();
        Ok(view)
    }

    fn control_step(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
        data: &Value,
    ) -> ResultOf<Value> {
        let request = flow::parse_step_session(data)?;
        let session = request.session;
        let task = request.task;
        let binding = self
            .automation
            .references
            .get(&session)
            .ok_or("not_found")?
            .clone();
        if binding.source["taskId"] != task || !self.automation.tasks.contains(&task) {
            return Err("operation_restricted");
        }
        let round = &binding.round;
        let Some(text) = request.text else {
            if !self.owns_step(&session, &task, round) {
                return Err("conflict");
            }
            self.cancel_job(&session)?;
            let view = self
                .publish_task(path, Some(resume), responses, &task)
                .map_err(committed)?;
            return Ok(
                json!({"action":"cancelStepSession","taskId":task,"sessionId":session,"revision":view["revision"]}),
            );
        };
        if !flow::is_active_step_session(path, &session)? {
            return Err("conflict");
        }
        let job = followup(&binding, &task, &session, &text)?;
        let started = self.start_job(path, resume, workspace, responses, &job)?;
        self.bind_step(path, &task, round, started, false, true)
            .map_err(committed)?;
        self.publish_task(path, Some(resume), responses, &task)
            .map_err(committed)?;
        let (mut view, _) = jobs::broker_tasks(
            path,
            &json!({"action":"readStepSession","taskId":task,"sessionId":session}),
            Some(&resume.projects),
            self.locale(),
            now_ms(),
            &self.automation.tasks,
        )
        .map_err(committed)?;
        view["action"] = json!("promptStepSession");
        view["status"] = json!("working");
        Ok(view)
    }

    fn owns_step(&self, session: &str, task: &str, round: &str) -> bool {
        self.automation
            .steps
            .get(session)
            .is_some_and(|step| step.task == task && step.round == round)
    }

    pub(super) fn publish_task(
        &self,
        path: &Path,
        resume: Option<&Resume>,
        responses: &Sender<Event>,
        task: &str,
    ) -> ResultOf<Value> {
        let data = json!({"action":"get","taskId":task});
        let (view, _) = jobs::broker_tasks(
            path,
            &data,
            resume.map(|r| r.projects.as_slice()),
            self.locale(),
            now_ms(),
            &self.automation.tasks,
        )?;
        notify(
            responses,
            "tasks",
            vec![json!({
                "event":"changed","revision":view["revision"],"task":view["task"],
            })],
        )?;
        Ok(view)
    }

    pub(super) fn apply_workflow(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
        outcome: ExecutionOutcome,
    ) -> ResultOf<Value> {
        let task = outcome.task_id;
        let mut status = outcome.status;
        let mut pending = VecDeque::from(outcome.actions);
        while let Some(action) = pending.pop_front() {
            let follow = match action {
                ExecutionAction::CancelSession {
                    task_id,
                    round_id,
                    session_id,
                } => {
                    if self.owns_step(&session_id, &task_id, &round_id) {
                        self.cancel_job(&session_id)?;
                        // The engine already stopped this round. Its delayed
                        // completion must not advance the replacement round.
                        self.automation.steps.remove(&session_id);
                    }
                    continue;
                }
                ExecutionAction::DispatchAgent(step) => {
                    let launched = self.automation.reference(path, &step).and_then(|source| {
                        let job = job(&step, &source)?;
                        let session = self.start_job(path, resume, workspace, responses, &job)?;
                        Ok((session, source))
                    });
                    match launched {
                        Ok((session, source)) => {
                            self.automation.references.insert(
                                session.clone(),
                                Binding {
                                    source,
                                    skills: step.required_skills.clone(),
                                    mcp: step.required_mcp.clone(),
                                    round: step.round_id.clone(),
                                },
                            );
                            self.bind_step(path, &task, &step.round_id, session, true, false)?;
                            continue;
                        }
                        Err(code) => flow::fail_dispatch(
                            path,
                            &self.raw,
                            &task,
                            &step.round_id,
                            committed(code),
                            now_ms(),
                        )?,
                    }
                }
                ExecutionAction::SendMessage {
                    round_id,
                    session_id,
                    text,
                    ..
                } => {
                    let binding = self
                        .automation
                        .references
                        .get(&session_id)
                        .cloned()
                        .ok_or("conflict")?;
                    if binding.round != round_id {
                        return Err("conflict");
                    }
                    let job = followup(&binding, &task, &session_id, &text)?;
                    match self.start_job(path, resume, workspace, responses, &job) {
                        Ok(session) => {
                            self.bind_step(path, &task, &round_id, session, false, false)?;
                            continue;
                        }
                        Err(code) => flow::fail_dispatch(
                            path,
                            &self.raw,
                            &task,
                            &round_id,
                            committed(code),
                            now_ms(),
                        )?,
                    }
                }
                ExecutionAction::PersistDocument {
                    round_id,
                    session_id,
                    project_path,
                    title,
                    content,
                    outcome,
                    note,
                    deliverables,
                    ..
                } => {
                    // Job sessions are deliberately hidden from the user session catalog.
                    let source = self
                        .automation
                        .references
                        .get(&session_id)
                        .ok_or("conflict")?;
                    if source.source["taskId"] != task || source.round != round_id {
                        return Err("operation_restricted");
                    }
                    match artifacts::create_step_document(
                        path,
                        project_path.to_str().ok_or("project_unavailable")?,
                        &session_id,
                        &title,
                        &content,
                        &resume.projects,
                        &[(session_id.clone(), String::new())],
                    ) {
                        Ok(artifact_id) => {
                            notify(responses, "artifacts", vec![json!({"event":"changed"})])?;
                            flow::report_step(
                                path,
                                &self.raw,
                                &task,
                                &round_id,
                                flow::StepReportInput {
                                    document: Some(flow::DocumentRef {
                                        artifact_id,
                                        version: 1,
                                        title,
                                    }),
                                    outcome,
                                    note,
                                    deliverables,
                                    question: None,
                                },
                                now_ms(),
                            )?
                        }
                        Err(code) => flow::record_turn_ended(
                            path,
                            &self.raw,
                            &task,
                            &round_id,
                            flow::TurnOutcome {
                                error: Some(committed(code).into()),
                                ..Default::default()
                            },
                            now_ms(),
                        )?,
                    }
                }
            };
            status = follow.status;
            pending.extend(follow.actions);
        }
        if status == "running" {
            self.automation.tasks.insert(task.clone());
        } else {
            self.automation.tasks.remove(&task);
            self.automation
                .references
                .retain(|_, binding| binding.source["taskId"] != task);
        }
        self.publish_task(path, Some(resume), responses, &task)
    }

    fn bind_step(
        &mut self,
        path: &Path,
        task: &str,
        round: &str,
        session: String,
        new: bool,
        by_user: bool,
    ) -> ResultOf<()> {
        let now = now_ms();
        let bound = if new {
            flow::begin_dispatch(path, task, round, &session, now).map(|_| ())
        } else {
            Ok(())
        };
        if let Err(error) =
            bound.and_then(|_| flow::record_turn_started(path, task, round, by_user, now))
        {
            self.cancel_job(&session)?;
            return Err(committed(error));
        }
        self.automation.steps.insert(
            session,
            Step {
                task: task.to_owned(),
                round: round.to_owned(),
                waiting: false,
                reported: false,
                by_user,
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dispatch(agent_id: &str, mode: Option<&str>, read_only: bool) -> AgentDispatch {
        AgentDispatch {
            task_id: "t-1".into(),
            round_id: "r-1".into(),
            step_id: "plan".into(),
            step_name: "Plan".into(),
            round_n: 1,
            agent_id: agent_id.into(),
            model: None,
            effort: None,
            mode: mode.map(str::to_owned),
            permission_level: None,
            full_access: false,
            read_only,
            cwd: PathBuf::from("/workspace"),
            resume_session_id: None,
            is_followup: false,
            prompt: "Run step".into(),
            role: None,
            required_mcp: vec![],
            required_skills: vec![],
            structured_report: true,
            interactive: false,
        }
    }

    #[test]
    fn job_mode_resolution_enforces_safe_defaults_and_read_only() {
        let reference = json!({ "taskId": "t-1", "stepId": "plan" });

        let codex = sample_dispatch("codex", None, false);
        assert_eq!(job(&codex, &reference).unwrap().mode, Some("read-only"));

        let claude = sample_dispatch("claude-code", None, false);
        assert_eq!(job(&claude, &reference).unwrap().mode, Some("default"));

        let droid = sample_dispatch("droid", None, false);
        assert_eq!(job(&droid, &reference).unwrap().mode, Some("normal"));

        let claude_ro = sample_dispatch("claude-code", None, true);
        assert_eq!(
            job(&claude_ro, &reference).err().expect("forbidden job"),
            "operation_restricted"
        );

        let codex_ro_bad = sample_dispatch("codex", Some("workspace-write"), true);
        assert_eq!(
            job(&codex_ro_bad, &reference).err().expect("forbidden job"),
            "operation_restricted"
        );

        let unknown = sample_dispatch("fake-agent", None, false);
        assert_eq!(
            job(&unknown, &reference).err().expect("forbidden job"),
            "operation_restricted"
        );
    }

    #[test]
    fn automation_reference_uses_persisted_session_source_and_enforces_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(
            state_dir.join("sessions.json"),
            serde_json::to_string(&json!({
                "version": 1,
                "sessions": [{
                    "id": "s-saved",
                    "origin": "task",
                    "archivedAt": Value::Null,
                    "task": { "taskId": "t-1", "stepId": "plan", "roundId": "r-1" }
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let auto = Automation::default();
        let mut step = sample_dispatch("codex", Some("read-only"), false);
        step.resume_session_id = Some("s-saved".into());
        let resolved = auto.reference(dir.path(), &step).unwrap();
        assert_eq!(resolved["taskId"], json!("t-1"));

        step.task_id = "t-other".into();
        assert_eq!(
            auto.reference(dir.path(), &step).unwrap_err(),
            "operation_restricted"
        );

        step.task_id = "t-1".into();
        step.resume_session_id = Some("s-missing".into());
        assert_eq!(auto.reference(dir.path(), &step).unwrap_err(), "conflict");
    }
}
