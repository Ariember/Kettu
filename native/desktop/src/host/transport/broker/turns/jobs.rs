use super::*;
use kettu_host_core::desktop::management::turn::JobOrigin;

#[derive(Default)]
pub(in super::super) struct Job<'a> {
    pub agent: &'a str,
    pub project: Option<&'a str>,
    pub session: Option<&'a str>,
    pub model: Option<&'a str>,
    pub mode: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub prompt: &'a str,
    pub mcp: &'a [String],
    pub skills: &'a [String],
    pub task: Option<&'a Value>,
    pub routine: Option<&'a Value>,
    pub bot: Option<&'a Value>,
}

impl<'a> Job<'a> {
    fn origin(&self) -> ResultOf<JobOrigin<'a>> {
        match (self.task, self.routine, self.bot) {
            (Some(t), None, None) => Ok(JobOrigin::Task(t)),
            (None, Some(r), None) => Ok(JobOrigin::Routine(r)),
            (None, None, Some(b)) => Ok(JobOrigin::Bot(b)),
            _ => Err("operation_restricted"),
        }
    }
}

#[derive(Default)]
pub(super) struct Progress {
    pub bot: bool,
    pub routine: Option<Value>,
    pub child_reply: Option<mpsc::Sender<ResultOf<Value>>>,
    pub child_cancel: Option<runtime::builtin::CancelToken>,
    last: String,
    too_large: bool,
    new_entry: bool,
}

impl Progress {
    pub fn output(&self) -> ResultOf<&str> {
        if self.too_large {
            Err("output_too_large")
        } else {
            Ok(&self.last)
        }
    }

    pub fn record(&mut self, event: &runtime::Event) {
        match event {
            runtime::Event::Text(delta) if !delta.is_empty() => {
                if self.new_entry {
                    self.last.clear();
                    self.too_large = false;
                    self.new_entry = false;
                }
                let left = (4 * 1024 * 1024usize).saturating_sub(self.last.len());
                if delta.len() > left {
                    self.too_large = true;
                    self.last.clear();
                } else if !self.too_large {
                    self.last.push_str(delta);
                }
            }
            runtime::Event::Reasoning(_)
            | runtime::Event::Tool { .. }
            | runtime::Event::Permission { .. } => self.new_entry = true,
            _ => {}
        }
    }
}

impl Local {
    fn prepare_job(&self, path: &Path, job: &Job<'_>) -> ResultOf<(PlannedTurn, Option<Writer>)> {
        let origin = job.origin()?;
        let writer = if let Some(session) = job.session {
            if self.turns.owns(session) {
                return Err("session_busy");
            }
            let writer = Writer::open_job(path, session, origin)?;
            if job.model.is_some_and(|model| {
                model.starts_with("kettu-provider:") && writer.model.as_deref() != Some(model)
            }) {
                return Err("provider_mismatch");
            }
            if (!job.agent.is_empty() && writer.agent != job.agent)
                || job.project.is_some_and(|p| Path::new(p) != writer.cwd)
                || job
                    .mode
                    .is_some_and(|mode| writer.mode.as_deref() != Some(mode))
            {
                return Err("operation_restricted");
            }
            Some(writer)
        } else {
            None
        };
        let (agent, cwd, upstream, model, mode, effort) = match &writer {
            Some(w) => (
                w.agent.as_str(),
                w.cwd.clone(),
                w.resume.clone(),
                w.model.clone(),
                w.mode.clone(),
                w.effort.clone(),
            ),
            None => (
                job.agent,
                job.project
                    .map(PathBuf::from)
                    .unwrap_or_else(|| path.to_owned()),
                None,
                job.model.map(str::to_owned),
                job.mode.map(str::to_owned),
                job.effort.map(str::to_owned),
            ),
        };
        if job.bot.is_some()
            && (job.project.is_none()
                || !matches!(
                    (agent.split('~').next().unwrap_or(agent), mode.as_deref()),
                    ("codex", Some("read-only" | "agent-full-access"))
                        | ("opencode", Some("build"))
                        | ("pi", Some("full-access"))
                        | ("antigravity", Some("dangerously-skip-permissions"))
                        | ("gemini", Some("yolo"))
                ))
        {
            return Err("operation_restricted");
        }
        let mut plan = self.plan_turn(
            path,
            agent,
            cwd,
            upstream,
            model,
            mode,
            effort,
            &job.prompt.into(),
            Some(job),
        )?;
        if !job.skills.is_empty() {
            let context = kettu_host_core::desktop::market::required_skills(
                path, &self.raw, agent, job.skills,
            )?;
            plan.skill_context = Some(context);
        }
        if job.task.is_some() && tools::workflow_enabled(path, &self.raw, agent)? {
            let generation = self.turns.next.checked_add(1).ok_or("request_failed")?;
            plan.builtin = Some(tools::listen(
                automation::step_tools(),
                agent,
                generation,
                self.turns.wake.clone(),
                &mut plan.turn.mcp_servers,
            )?);
            plan.turn.validate()?;
        }
        if job.routine.is_some_and(|r| r["allowSubsessions"] == true) {
            let generation = self.turns.next.checked_add(1).ok_or("request_failed")?;
            plan.builtin = Some(tools::listen(
                vec![subsessions::declaration(path, &self.raw, agent)?],
                agent,
                generation,
                self.turns.wake.clone(),
                &mut plan.turn.mcp_servers,
            )?);
            plan.turn.validate()?;
        }
        plan.job = Some(Progress {
            routine: job.routine.cloned(),
            bot: job.bot.is_some(),
            ..Default::default()
        });
        Ok((plan, writer))
    }

    pub(in super::super) fn preflight_job(&self, path: &Path, job: &Job<'_>) -> ResultOf<()> {
        self.prepare_job(path, job).map(|_| ())
    }

    pub(in super::super) fn start_job(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
        job: &Job<'_>,
    ) -> ResultOf<String> {
        let (mut plan, existing) = self.prepare_job(path, job)?;
        let (session, writer) = if let Some(writer) = existing {
            (job.session.ok_or("invalid_session_id")?.to_owned(), writer)
        } else {
            let mut options = json!({});
            for (key, value) in [
                ("model", plan.turn.model.as_deref()),
                ("mode", job.mode),
                ("thought_level", job.effort),
            ] {
                if let Some(value) = value {
                    options[key] = json!(value);
                }
            }
            let origin = job.origin()?;
            let mut request = json!({
                "action":"createLocal", "agentId":job.agent, "projectPath":job.project,
                "options":options,
                "title":job.task.and_then(|v|v["stepName"].as_str()).filter(|s|!s.trim().is_empty())
            });
            if let Some(provider) = &plan.turn.provider {
                request["provider"] = provider.selection.clone();
            }
            let session = resume.archives.create_job(
                path,
                &request,
                &resume.projects,
                &resume.sessions,
                origin,
                now_ms() as u64,
            )?;
            let writer = Writer::open_job(path, &session, origin).map_err(committed)?;
            plan.turn.cwd = writer.cwd.clone();
            plan.turn.validate().map_err(committed)?;
            (session, writer)
        };
        // No desktop row belongs to the job until a user attaches to its transcript.
        let (id, epoch) = resume
            .rows
            .iter()
            .find_map(|(id, row)| {
                (row["session"] == session).then_some(())?;
                Some((
                    id.parse::<usize>().ok()?,
                    u32::try_from(row["epoch"].as_u64()?).ok()?,
                ))
            })
            .unwrap_or((0, 1));
        let base = if resume.bound(id) == Some(&session) {
            self.lengths.get(&id).copied().unwrap_or(0)
        } else {
            0
        };
        self.turns
            .start(
                writer, plan, id, epoch, &session, base, false, None, resume, responses,
            )
            .map_err(committed)?;
        self.search.invalidate();
        Ok(session)
    }

    pub(in super::super) fn cancel_job(&mut self, session: &str) -> ResultOf<()> {
        let active = self
            .turns
            .running
            .values_mut()
            .find(|a| a.session == session && a.job.is_some())
            .ok_or("not_found")?;
        active.stop();
        Ok(())
    }
}
