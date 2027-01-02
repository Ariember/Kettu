use super::*;
use crate::composer::{Submission, worktree::CreateWorktree};
use kettu_host_core::desktop::worktrees::CreateWorktreeRequest;

fn choice(selection: &Value, field: &str, requested: Option<&str>) -> ResultOf<Option<String>> {
    let choices = if field == "mode" { "modes" } else { "models" };
    let Some(value) = requested.or_else(|| selection[field].as_str()) else {
        return Ok(None);
    };
    let listed = selection[choices]
        .as_array()
        .is_some_and(|list| list.iter().any(|option| option["id"] == value));
    if !listed {
        return Err(if field == "mode" {
            "invalid_mode"
        } else {
            "invalid_model"
        });
    }
    Ok(Some(value.to_owned()))
}

fn checked_prompt(submission: &Submission) -> ResultOf<&str> {
    // reply_card is a local presentation handle. Each driver validates its own slash commands.
    let text = &submission.text;
    if (submission.is_plain() && text.trim().is_empty())
        || text.contains('\0')
        || text.encode_utf16().count() > 256 * 1024
    {
        return Err("invalid_request");
    }
    Ok(text)
}

impl Local {
    pub(super) fn plan_turn(
        &self,
        profile: &Path,
        agent: &str,
        cwd: PathBuf,
        upstream: Option<String>,
        model: Option<String>,
        mode: Option<String>,
        effort: Option<String>,
        submission: &Submission,
        background: Option<&Job<'_>>,
    ) -> ResultOf<PlannedTurn> {
        let text = checked_prompt(submission)?;
        let (submission, media) = if submission.is_plain() {
            (None, runtime::attachments::Attachments::default())
        } else {
            let input = serde_json::to_value(submission).map_err(|_| "invalid_request")?;
            let content = kettu_host_core::desktop::management::turn::user_content(&input)?;
            let media = runtime::attachments::prepare(profile, &cwd, &input)?;
            (Some(content), media)
        };
        self.plan_ready(
            profile, agent, cwd, upstream, model, mode, effort, text, submission, media, background,
        )
    }

    pub(super) fn plan_ready(
        &self,
        profile: &Path,
        agent: &str,
        cwd: PathBuf,
        upstream: Option<String>,
        model: Option<String>,
        mode: Option<String>,
        effort: Option<String>,
        text: &str,
        submission: Option<TurnContent>,
        mut media: runtime::attachments::Attachments,
        background: Option<&Job<'_>>,
    ) -> ResultOf<PlannedTurn> {
        let harness = agent.split('~').next().unwrap_or(agent);
        if harness != "codex" && media.files.iter().any(|path| path.is_dir()) {
            return Err("unsupported_folder_attachment");
        }
        let agents::TurnLaunch {
            program,
            args,
            environment,
            provider,
            model,
        } = agents::launch_turn(
            profile,
            &self.registered_agents(),
            agent,
            model.as_deref(),
            mode.as_deref(),
            upstream.as_deref(),
            background.is_some_and(|job| job.session.is_none()),
        )?;
        let mut mcp_servers = match background {
            Some(job) => {
                // A CLI sandbox alone cannot police operations performed by a
                // separate MCP process on behalf of an unattended agent.
                if !job.mcp.is_empty() && !tools::can_dispatch(agent, mode.as_deref()) {
                    return Err("operation_restricted");
                }
                runtime::mcp::required_servers(profile, &self.raw, agent, &cwd, job.mcp)?
            }
            None => runtime::mcp::servers(profile, &self.raw, agent, &cwd)?,
        };
        let routes = self
            .turns
            .router
            .bind(profile, agent, &cwd, &mut mcp_servers)?;
        let builtin = if background.is_some() {
            None
        } else {
            let generation = self.turns.next.checked_add(1).ok_or("request_failed")?;
            tools::bind(
                profile,
                &self.raw,
                agent,
                tools::can_dispatch(agent, mode.as_deref()),
                generation,
                self.turns.wake.clone(),
                &mut mcp_servers,
            )?
        };
        let turn = Turn {
            environment,
            provider,
            agent: agent.to_owned(),
            program,
            args,
            cwd,
            resume: upstream,
            model,
            mode,
            effort,
            text: text.to_owned(),
            files: std::mem::take(&mut media.files),
            images: std::mem::take(&mut media.images),
            mcp_servers,
        };
        turn.validate()?;
        Ok(PlannedTurn {
            turn,
            routes,
            skill_context: None,
            submission,
            media,
            builtin,
            job: None,
        })
    }

    pub(super) fn prompt(
        &mut self,
        profile: &Path,
        resume: &Resume,
        command: &CommandLine,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let Request::Prompt { text } = &command.request else {
            return Err("invalid_request");
        };
        let id = command.id;
        let session = resume.bound(id).ok_or("session_not_started")?;
        let epoch = resume.rows[&id.to_string()]["epoch"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("invalid_session_id")?;
        let writer = Writer::open_prompt(profile, session)?;
        let turn = self.plan_turn(
            profile,
            &writer.agent,
            writer.cwd.clone(),
            writer.resume.clone(),
            writer.model.clone(),
            writer.mode.clone(),
            writer.effort.clone(),
            text,
            None,
        )?;
        let base = if let Some(&count) = self.lengths.get(&id) {
            count
        } else {
            let page = history::open_with_cursor(profile, id, u64::from(epoch), session)?;
            for response in self.replay(id, page).ok_or("snapshot_failed")? {
                emit(responses, response)?;
            }
            *self.lengths.get(&id).ok_or("snapshot_failed")?
        };
        self.turns
            .start(
                writer,
                turn,
                id,
                epoch,
                session,
                base,
                self.older.contains_key(&id),
                None,
                resume,
                responses,
            )
            .map_err(committed)?;
        emit(
            responses,
            Response {
                v: VERSION,
                update: Update::Accepted { id },
            },
        )
    }

    pub(super) fn create(
        &mut self,
        profile: &Path,
        resume: &mut Resume,
        command: &CommandLine,
        workspace: &mut Workspace,
        inbox: &mut Inbox,
    ) -> ResultOf<()> {
        let Request::Create {
            epoch,
            project,
            agent,
            model,
            mode,
            worktree,
            text,
        } = &command.request
        else {
            return Err("invalid_request");
        };
        let id = command.id;
        let key = id.to_string();
        if *epoch == 0 {
            return Err("invalid_session_id");
        }
        let row = resume.rows.get(&key).ok_or("invalid_session_id")?;
        if row["op"] != "checkagent" || row["agent"] != *agent || row["project"] != *project {
            return Err("agent_unavailable");
        }
        let selection = self.draft_agents.get(&id).ok_or("agent_unavailable")?;
        if !project.is_empty()
            && !workspace
                .directory
                .available_projects(resume)
                .iter()
                .any(|(p, _)| p == project)
        {
            return Err("project_unavailable");
        }
        let mut model = choice(selection, "model", model.as_deref())?;
        let prepared = &self.prepared["prepared"];
        let applies = prepared["agentId"] == *agent
            && prepared["projectPath"].as_str().unwrap_or_default() == project;
        if applies && prepared["provider"].is_object() && model.is_none() {
            let selected = &prepared["provider"];
            let id = selected["providerId"].as_str().ok_or("invalid_model")?;
            let name = selected["model"].as_str().ok_or("invalid_model")?;
            model = Some(format!("kettu-provider:{id}/{name}"));
        }
        let mode = choice(selection, "mode", mode.as_deref())?;
        let effort = turn_edits::draft_effort(profile, selection, model.as_deref())?;
        let existing = match worktree {
            Some(CreateWorktree::Existing { path }) => {
                if project.is_empty() {
                    return Err("project_unavailable");
                }
                if self.worktrees.setup_running(path) {
                    return Err("worktree_not_ready");
                }
                Some(path)
            }
            _ => None,
        };
        let base = if let Some(path) = existing {
            resume
                .archives
                .existing_worktree_cwd(profile, project, path)?
        } else if project.is_empty() {
            profile.to_owned()
        } else {
            PathBuf::from(project)
        };
        // Keep the encoded provider choice. The launch plan holds the upstream id.
        let mut plan = self.plan_turn(
            profile,
            agent,
            base,
            None,
            model.clone(),
            mode,
            effort,
            text,
            None,
        )?;
        let turn = &mut plan.turn;
        let mut options = json!({});
        if let Some(value) = &turn.effort {
            options["thought_level"] = json!(value);
        }
        if let Some(value) = &turn.model {
            options["model"] = json!(value);
        }
        if let Some(value) = &turn.mode {
            options["mode"] = json!(value);
        }
        let mut data = json!({
            "action":"createLocal", "agentId":agent, "options":options,
            "projectPath": (!project.is_empty()).then_some(project),
        });
        if let Some(provider) = &turn.provider {
            data["provider"] = provider.selection.clone();
        } else if applies && prepared["provider"].is_object() {
            return Err("provider_mismatch");
        }
        let checkout = match worktree {
            None | Some(CreateWorktree::Existing { .. }) => None,
            Some(CreateWorktree::New {
                base,
                branch,
                repositories,
            }) => {
                if project.is_empty() {
                    return Err("invalid_request");
                }
                let request = CreateWorktreeRequest {
                    project_path: project.clone(),
                    project_root: None,
                    base: Some(base.clone()),
                    branch: branch.clone(),
                    repositories: repositories.clone(),
                    single_repository: false,
                    text: turn.text.clone(),
                    branch_type: None,
                    issue: None,
                };
                Some(inbox.create_checkout(&self.worktrees, profile, &request, id)?)
            }
        };
        let now = now_ms() as u64;
        let mut reply = if let Some(path) = existing {
            resume.archives.create_in_existing_worktree(
                profile,
                &data,
                &resume.projects,
                &resume.sessions,
                path,
                &turn.cwd,
                now,
            )?
        } else if let Some(owned) = &checkout {
            match resume.archives.create_in_worktree(
                profile,
                &data,
                &resume.projects,
                &resume.sessions,
                owned,
                now,
            ) {
                Ok(reply) => reply,
                Err(reason) => {
                    self.worktrees
                        .rollback_creation(project, owned)
                        .map_err(committed)?;
                    return Err(committed(reason));
                }
            }
        } else {
            resume.archives.sessions_with_state(
                profile,
                &data,
                &resume.projects,
                &resume.sessions,
                Some(&mut self.prepared),
                now,
            )?
        };
        // From this point a durable session exists. Report it before doing
        // any work that can fail, and never resend this command to a worker.
        resume
            .update_directory("sessions", &reply)
            .map_err(committed)?;
        let mut summary = reply["session"].take();
        let session = summary["id"].as_str().ok_or("request_failed")?.to_owned();
        if checkout.is_some() {
            summary["worktree"]["state"] = json!("setup");
        }
        let binding = CommandLine {
            v: VERSION,
            id,
            request: Request::Open {
                session: session.clone(),
                epoch: *epoch,
            },
        };
        resume.rows.insert(
            key,
            serde_json::to_value(binding).map_err(|_| "request_failed")?,
        );
        if let Some(selection) = self.draft_agents.remove(&id) {
            self.turn_edits
                .selections
                .insert(session.clone(), selection);
        }
        if resume.preview.as_ref().is_some_and(|p| p["id"] == id) {
            resume.preview = None;
            self.preview = None;
        }
        self.worktrees.detach(id);
        self.refresh_directory(profile, resume, workspace, false);
        workspace.bind(id, Some(&session));
        self.older.remove(&id);
        self.lengths.insert(id, 0);
        emit(
            inbox.responses,
            Response {
                v: VERSION,
                update: Update::Created {
                    id,
                    session: serde_json::from_value(summary).map_err(|_| "snapshot_failed")?,
                },
            },
        )?;
        let writer = Writer::open(profile, &session).map_err(committed)?;
        turn.cwd = writer.cwd.clone();
        turn.effort = writer.effort.clone();
        turn.validate().map_err(committed)?;
        let waiting = if let Some(owned) = checkout {
            let ready = self
                .worktrees
                .prepare_worktree(profile, &session)
                .map_err(committed)?;
            (!ready).then_some(owned.path)
        } else {
            None
        };
        self.turns
            .start(
                writer,
                plan,
                id,
                *epoch,
                &session,
                0,
                false,
                waiting,
                resume,
                inbox.responses,
            )
            .map_err(committed)?;
        self.remember_selection(profile, &session, agent, model.as_deref(), inbox.responses);
        Ok(())
    }
}

impl Inbox<'_> {
    fn create_checkout(
        &mut self,
        manager: &Worktrees,
        profile: &Path,
        request: &CreateWorktreeRequest,
        id: usize,
    ) -> ResultOf<kettu_host_core::desktop::worktrees::CreatedWorktree> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let cancel = AtomicBool::new(false);
        thread::scope(|scope| {
            let (send, done) = bounded(1);
            let flag = &cancel;
            scope.spawn(move || {
                let _ = send.send_blocking(manager.create_worktree(profile, request, Some(flag)));
            });
            let limit = self.requests.capacity().unwrap_or(1);
            while self.queued.len() < limit {
                let next = smol::block_on(smol::future::race(
                    async { Ok(done.recv().await.unwrap_or(Err("request_failed"))) },
                    async { Err(self.requests.recv().await) },
                ));
                match next {
                    Ok(result) => return result,
                    Err(Ok(cmd)) if cmd.id == id && matches!(cmd.request, Request::Cancel) => {
                        cancel.store(true, Ordering::Release);
                        break;
                    }
                    Err(Ok(cmd)) => self.queued.push_back(cmd),
                    Err(Err(_)) => {
                        cancel.store(true, Ordering::Release);
                        break;
                    }
                }
            }
            let created = done.recv_blocking().map_err(|_| "request_failed")??;
            if cancel.load(Ordering::Acquire) {
                manager.rollback_creation(&request.project_path, &created)?;
                return Err("cancelled");
            }
            Ok(created)
        })
    }
}
