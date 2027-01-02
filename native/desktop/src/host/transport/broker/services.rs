//! Native service dispatch while the desktop owns the profile lock.
use super::*;
use kettu_host_core::desktop::{artifacts, bots, commands, drafts, jobs, market, workflows};

impl Resume {
    pub(super) fn bound(&self, id: usize) -> Option<&str> {
        let row = self.rows.get(&id.to_string())?;
        if row["op"] != "open" {
            return None;
        }
        let session = row["session"].as_str()?;
        self.has_session(session).then_some(session)
    }

    fn check_session_row(&self, id: usize, data: &Value) -> ResultOf<()> {
        let Some(handle) = data["handle"].as_str() else {
            return Ok(());
        };
        let Some(key) = self
            .sessions
            .iter()
            .find(|(_, h)| h == handle)
            .map(|(key, _)| key.as_str())
            .or_else(|| self.archives.archived_session(handle))
        else {
            return Ok(());
        };
        let binding = self.rows.get(&id.to_string());
        if binding.is_some_and(|row| row["op"] == "checkagent") {
            return Err("session_busy");
        }
        if binding.is_some_and(|row| row["op"] == "open" && row["session"] != key)
            || self.rows.iter().any(|(row, binding)| {
                binding["op"] == "open" && binding["session"] == key && row != &id.to_string()
            })
        {
            return Err("invalid_session_id");
        }
        Ok(())
    }

    pub(super) fn update_directory(&mut self, service: &str, reply: &Value) -> ResultOf<bool> {
        let action = reply["action"].as_str().ok_or("request_failed")?;
        let (handles, field, key) = match (service, action) {
            ("projects", "addProject" | "unarchive") => (&mut self.projects, "project", "path"),
            ("sessions", "restore" | "fork" | "openLinked" | "createLocal") => {
                (&mut self.sessions, "session", "id")
            }
            ("projects", "update" | "rescan") => return Ok(true),
            ("projects", "changeFolder") if reply["refused"] == true => return Ok(false),
            ("projects", "changeFolder") => {
                let change = &reply["change"]["last"];
                let from = change["path"].as_str().ok_or("request_failed")?;
                let to = change["to"].as_str().ok_or("request_failed")?;
                for (path, _) in &mut self.projects {
                    if let Some(new) = Management::rewrite_moved_path(path, from, to) {
                        *path = new;
                    }
                }
                for row in self.rows.values_mut() {
                    if let Some(path) = row["project"].as_str()
                        && let Some(new) = Management::rewrite_moved_path(path, from, to)
                    {
                        row["project"] = Value::String(new);
                    }
                }
                return Ok(true);
            }
            ("projects", "archive" | "remove") => {
                let field = if action == "archive" {
                    "archivedPath"
                } else {
                    "removedPath"
                };
                let removed = reply[field].as_str().ok_or("request_failed")?;
                self.projects
                    .retain(|(p, _)| !workspace::same_workspace_path(removed, p));
                return Ok(true);
            }
            (
                "sessions",
                "archive" | "archiveCompletedSubsessions" | "removeEmpty" | "delete" | "linkChild",
            ) => return Ok(true),
            _ => return Ok(false),
        };
        let row = &reply[field];
        let value = row[key].as_str().ok_or("request_failed")?;
        let handle = row["handle"].as_str().ok_or("request_failed")?;
        handles.retain(|(key, _)| {
            if service == "projects" {
                !workspace::same_workspace_path(key, value)
            } else {
                key != value
            }
        });
        handles.push((value.into(), handle.into()));
        Ok(true)
    }
}

pub(super) fn notify(responses: &Sender<Event>, service: &str, events: Vec<Value>) -> ResultOf<()> {
    for data in events {
        let frame = serde_json::from_value(json!({
            "v":VERSION,"op":"service","id":0,"service":service,"token":0,"data":data
        }))
        .map_err(|_| "Invalid local notification")?;
        emit(responses, frame)?;
    }
    Ok(())
}

pub(super) struct UsageJob {
    id: usize,
    token: u32,
    raw: Value,
    data: Value,
}

pub(super) enum McpCompletion {
    Login(mcp_oauth::Completion),
    Check(Value),
}

impl Local {
    pub(super) fn start_usage_refresh(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> ResultOf<()> {
        // Serialize probes per profile so an older, slower reading cannot undo a newer pause.
        if self.usage_worker.is_none() {
            let (sender, jobs) = bounded::<UsageJob>(8);
            let wake = self.turns.wake.clone();
            let profile = path.to_owned();
            thread::Builder::new()
                .name("usage-refresh".into())
                .spawn(move || {
                    while let Ok(job) = jobs.recv_blocking() {
                        if jobs.is_closed() {
                            break;
                        }
                        let result = std::panic::catch_unwind(|| {
                            usage::refresh(&profile, &job.raw, &job.data)
                        })
                        .unwrap_or(Err("request_failed"));
                        if wake
                            .send_blocking(Next::Usage(job.id, job.token, result))
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .map_err(|_| "request_failed")?;
            self.usage_worker = Some(sender);
        }
        self.usage_worker
            .as_ref()
            .ok_or("request_failed")?
            .try_send(UsageJob {
                id,
                token,
                // The CLI probe needs the same enabled agents and binary overrides as a turn.
                raw: self.registered_agents(),
                data: data.clone(),
            })
            .map_err(|err| {
                if err.is_full() {
                    "session_busy"
                } else {
                    "request_failed"
                }
            })?;
        self.usage_pending += 1;
        Ok(())
    }

    pub(super) fn start_mcp_worker(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        data: &Value,
        session: Option<&str>,
    ) -> ResultOf<()> {
        if self.mcp_workers >= 8 {
            return Err("session_busy");
        }
        let work: Box<dyn FnOnce() -> ResultOf<McpCompletion> + Send> =
            if data["action"].as_str().is_some_and(market::is_mcp_check) {
                let profile = path.to_owned();
                let data = data.clone();
                let link = session
                    .and_then(|session| self.turns.mcp_link(session, data["serverId"].as_str()?));
                Box::new(move || market::check_mcp(&profile, &data, link).map(McpCompletion::Check))
            } else {
                let work = self.mcp_login.worker(path, &self.raw, data)?;
                Box::new(move || work().map(McpCompletion::Login))
            };
        let wake = self.turns.wake.clone();
        thread::Builder::new()
            .name("mcp-probe".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                    .unwrap_or(Err("request_failed"));
                let _ = wake.send_blocking(Next::McpWorker(id, token, Box::new(result)));
            })
            .map_err(|_| "request_failed")?;
        self.mcp_workers += 1;
        Ok(())
    }

    pub(super) fn finish_mcp_worker(
        &mut self,
        path: &Path,
        id: usize,
        token: u32,
        result: ResultOf<McpCompletion>,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        self.mcp_workers = self.mcp_workers.saturating_sub(1);
        let wake = self.turns.wake.clone();
        let frame = crate::host::services::Frame::local(id, "market", token, || {
            let completion = match result? {
                McpCompletion::Login(completion) => completion,
                McpCompletion::Check(mut reply) => {
                    self.mcp_login.decorate(&mut reply);
                    return Ok(reply);
                }
            };
            let reply = self
                .mcp_login
                .finish(path, &self.raw, completion, move |progress| {
                    let _ = wake.send_blocking(Next::McpLogin(Box::new(progress)));
                });
            self.reload_settings(path);
            reply
        })
        .ok_or("invalid_request")?;
        emit(
            responses,
            Response {
                v: VERSION,
                update: Update::Service(frame),
            },
        )
    }

    pub(super) fn detach_services(&mut self, id: usize) {
        self.panels.remove(id);
        self.returned_drafts.detach(id);
        self.insights.detach_row(id);
        self.attachments.detach_row(id);
        self.board.detach_row(id);
        self.sideagents.detach_row(id);
    }

    pub(super) fn export_preparation(
        &mut self,
        resume: &Resume,
        responses: &Sender<Event>,
    ) -> ResultOf<Option<prepared::PreparedResume>> {
        match prepared::export_resume(&self.prepared, &resume.preparation_scope(&self.raw)) {
            Ok(prepared) => Ok(prepared),
            Err(
                "conflict"
                | "not_found"
                | "agent_unavailable"
                | "project_unavailable"
                | "operation_restricted",
            ) => {
                self.prepared = json!({});
                notify(
                    responses,
                    "sessions",
                    vec![json!({"event":"preparedChanged","prepared":null,"exited":true})],
                )?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn locale(&self) -> &'static str {
        let zh = self.launch_zh.unwrap_or_else(|| {
            match self
                .raw
                .pointer("/general/language")
                .and_then(Value::as_str)
            {
                Some("zh-CN") => true,
                Some("en") => false,
                _ => self.system_zh,
            }
        });
        if zh { "zh-CN" } else { "en" }
    }

    pub(super) fn reload_settings(&mut self, path: &Path) {
        match settings::load_settings(path, self.system_zh, self.launch_zh) {
            Ok((raw, settings)) => {
                self.webhooks.settings_changed(&self.raw, &raw);
                self.cloud.settings_changed(&self.raw, &raw);
                self.publishing.settings_changed(&self.raw, &raw);
                self.raw = raw;
                self.refresh_relays(path);
                self.settings = settings;
                self.reschedule(path);
            }
            Err(error) => {
                eprintln!("Unable to reload desktop settings ({error}).");
                self.wake = background::Deadlines::default();
            }
        }
    }

    pub(super) fn refresh_directory(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        revoke: bool,
    ) -> Value {
        // Minted handles stay valid across catalog refreshes. A project removal
        // or cascading archive can revoke several open rows at once.
        workspace.directory = Directory::default();
        workspace.files.clear();
        self.search.invalidate();
        self.reschedule(path);
        let catalog = match catalog::catalog(path) {
            Ok(catalog) => catalog,
            Err(reason) => {
                eprintln!("Unable to rebuild the session directory ({reason}).");
                return Value::Null;
            }
        };
        if revoke {
            let current: std::collections::HashSet<&str> = catalog["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| row["id"].as_str())
                .collect();
            resume
                .sessions
                .retain(|(key, _)| current.contains(key.as_str()));
            resume.rows.retain(|row, binding| {
                if let Some(key) = binding["session"].as_str()
                    && !current.contains(key)
                {
                    if let Ok(id) = row.parse() {
                        workspace.detach(id);
                        self.detach_services(id);
                        self.worktrees.detach(id);
                        self.older.remove(&id);
                    }
                    return false;
                }
                true
            });
        }
        workspace.directory = Directory::from_catalog(&catalog, resume);
        catalog
    }

    pub(super) fn worktree_changed(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        worktree: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let mut catalog = self.refresh_directory(path, resume, workspace, false);
        let Some(sessions) = catalog["sessions"].as_array_mut() else {
            return self.resume_setup(worktree, false, path, resume, workspace, responses);
        };
        let mut ready = false;
        for session in sessions {
            if session["worktree"]["path"]
                .as_str()
                .is_some_and(|folder| workspace::same_workspace_path(folder, worktree))
                && let Some((_, handle)) =
                    resume.sessions.iter().find(|(id, _)| session["id"] == *id)
            {
                ready |= session["worktree"]["state"] == "ready";
                session["handle"] = json!(handle);
                let session =
                    serde_json::from_value(session.take()).map_err(|_| "request_failed")?;
                emit(
                    responses,
                    Response {
                        v: VERSION,
                        update: Update::Summary { session },
                    },
                )?;
            }
        }
        self.resume_setup(worktree, ready, path, resume, workspace, responses)
    }

    pub(super) fn reschedule(&mut self, path: &Path) {
        let now = now_ms();
        self.schedule_at(path, now);
    }

    fn schedule_at(&mut self, path: &Path, now: i64) {
        self.wake = background::standalone_deadlines(
            path,
            &self.raw,
            now,
            self.automation.has_runs(),
            !self.automation.tasks.is_empty(),
            self.webhooks.active(),
        )
        .unwrap_or_else(|reason| {
            eprintln!("Unable to read desktop background work ({reason}).");
            background::Deadlines::default()
        });
        self.wake.exclude_attempted(&mut self.attempted_resets);
        self.wake.defer_busy(now, |session| {
            self.turns.owns(session) || self.sidechat.owns(session)
        });
    }

    pub(super) fn poll_deadlines(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<bool> {
        if self.wake.recover_workflows {
            self.recover_workflows(path, resume, workspace, responses)?;
        }
        let Some(at) = self.wake.next() else {
            return Ok(true);
        };
        let due = at <= now_ms();
        if due || self.last_zone_check.elapsed() >= Duration::from_secs(30) {
            self.last_zone_check = Instant::now();
            if self.wake.time_zone_changed() {
                self.reschedule(path);
                // Update stored wall times even when the new deadline is later.
                return self.dispatch_due(path, resume, workspace, responses);
            }
        }
        if due {
            self.dispatch_due(path, resume, workspace, responses)
        } else {
            Ok(true)
        }
    }

    pub(super) fn dispatch_due(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<bool> {
        let now = now_ms();
        if self.wake.due_continuations(now).next().is_some() {
            // Reload consent and session state before launching anything. Never
            // treat a late timer for a previous limit as a new permission.
            self.schedule_at(path, now);
            let due: Vec<_> = self
                .wake
                .due_continuations(now)
                .map(|(session, at)| (session.to_owned(), at))
                .collect();
            for (session, at) in due {
                let result = if resume.has_session(&session) {
                    self.retry_after_limit(path, resume, &session, responses)
                } else {
                    Err("invalid_session_id")
                };
                self.attempted_resets.insert(session, at);
                if let Err(reason) = result {
                    eprintln!("Quota continuation could not start ({reason}).");
                }
            }
        }
        if self.wake.recover_routines {
            let recovered = schedules::reconcile_startup(path, now)?;
            notify(responses, "routines", recovered.notifications)?;
        }
        if self.wake.routines_due(now) {
            let tick = schedules::dispatch_broker_routines(path, now)?;
            notify(responses, "routines", tick.notifications)?;
            self.routine_commands(path, resume, workspace, responses, tick.host_commands)?;
        }
        let events = schedules::due(path, now)?;
        notify(responses, "reminders", events)?;
        // Compare against the same clock sample even after slow disk reads.
        self.schedule_at(path, now);
        Ok(self.wake.next().is_none_or(|at| at > now))
    }

    pub(super) fn star_changed(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
        turn: bool,
    ) -> ResultOf<()> {
        let events = if turn {
            self.star.turn_completed(path)
        } else {
            self.star.poll_notifications(path)
        };
        match events {
            Ok(events) => notify(responses, "settings", events),
            Err(code) => {
                eprintln!("Repository status update failed ({code})");
                Ok(())
            }
        }
    }

    pub(super) fn service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        service: &str,
        data: &Value,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let revoke = matches!(service, "sessions" | "projects" | "admin")
            && matches!(
                data["action"].as_str(),
                Some(
                    "archive"
                        | "archiveCompletedSubsessions"
                        | "remove"
                        | "removeEmpty"
                        | "delete"
                        | "archives"
                )
            );
        let listed = revoke.then(|| {
            resume
                .sessions
                .iter()
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>()
        });
        let result = self.dispatch_service(path, resume, id, service, data, workspace, responses);
        if let Some(listed) = listed {
            let retained: std::collections::HashSet<&str> = resume
                .sessions
                .iter()
                .map(|(key, _)| key.as_str())
                .collect();
            let mut changed = false;
            for key in listed.iter().filter(|key| !retained.contains(key.as_str())) {
                changed = true;
                self.sidechat.invalidate_session(key);
                self.sideagents.invalidate_session(key, responses)?;
                self.board_live.clear_session(&mut self.board, key);
                self.insights.clear_session(key, responses)?;
                if result.is_ok() && service == "projects" && data["action"] == "remove" {
                    notify(
                        responses,
                        "sessions",
                        vec![json!({"event":"removed","key":key})],
                    )?;
                }
            }
            if changed {
                self.sync_device_rows(path, resume, responses);
            }
        }
        result
    }

    fn dispatch_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        service: &str,
        data: &Value,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let action = data["action"].as_str().ok_or("invalid_request")?;
        match service {
            "access" => self.access_service(path, resume, id, data, workspace, responses),
            "admin" => self.admin_service(path, resume, id, data, workspace, responses),
            "attachments" => self.attachments_service(path, resume, id, data, workspace, responses),
            "board" => self.board_service(path, resume, id, data, workspace, responses),
            "providerBridge" => {
                self.bridge_install_service(path, resume, id, data, workspace, responses)
            }
            "computer" => self.computer_service(path, resume, id, data, workspace, responses),
            "devices" => self.devices_service(path, resume, id, data, workspace, responses),
            "handoff" => self.handoff_service(path, resume, id, data, workspace, responses),
            "insights" => self.insights_service(path, resume, id, data, workspace, responses),
            "linkpreview" => self.linkpreview_service(path, resume, id, data, workspace, responses),
            "migration" => self.migration_service(path, resume, id, data, workspace, responses),
            "providers" => self.provider_service(path, resume, id, data, responses),
            "settings" if publishing::is_action(Some(action)) => {
                self.publishing_service(path, resume, id, data, workspace, responses)
            }
            "roles" => self.roles_service(path, resume, id, data, workspace, responses),
            "sideagents" => self.sideagents_service(path, resume, id, data, workspace, responses),
            "options" | "queueundo" | "rewind" | "turnundo" => {
                self.turn_edit(path, resume, id, service, data, workspace, responses)
            }
            "memory" if matches!(action, "get" | "overview") => {
                let session = resume.bound(id).ok_or("invalid_session_id")?;
                kettu_host_core::desktop::memory::read::service(
                    path,
                    &resume.projects,
                    session,
                    data,
                    self.raw["memory"]["enabled"] != false,
                )
            }
            "review"
                if (action == "botLink" && data["target"] == "open_memory")
                    || (action == "decide"
                        && matches!(
                            data["decision"].as_str(),
                            Some("remember" | "skip" | "undo")
                        )) =>
            {
                self.review_memory(path, resume, id, data, responses)
            }
            "hosting" => self.hosting_service(path, resume, id, data, responses),
            "settings" if action == "stopComputer" => {
                if data.as_object().is_none_or(|o| o.len() != 1) {
                    return Err("operation_restricted");
                }
                self.stop_active_computer(responses)
            }
            "settings" if action == "repositoryStar" => {
                let (reply, events) = self.star.service(path, data)?;
                notify(responses, "settings", events)?;
                Ok(reply)
            }
            "settings"
                if matches!(
                    action,
                    "desktopPermissions"
                        | "setDesktopPermission"
                        | "blockComputerApp"
                        | "unblockComputerApp"
                        | "forgetComputerApp"
                ) =>
            {
                let mut reply =
                    self.permissions
                        .service(path, &mut self.raw, &mut self.settings, data)?;
                if matches!(
                    action,
                    "blockComputerApp" | "unblockComputerApp" | "forgetComputerApp"
                ) || matches!(
                    data["field"].as_str(),
                    Some("enabled" | "allowRemoteAgentAutomation")
                ) {
                    self.stop_active_computer(responses)?;
                }
                let (available, invalid) = tools::driver_status();
                reply["driver"] = json!(available);
                reply["driverInvalid"] = json!(invalid);
                Ok(reply)
            }
            "settings" if action == "sessionBrowser" && data["command"] == "builtin" => {
                self.tool_state.user_browser(id, resume, data, responses)
            }
            "settings" if action == "sessionBrowser" => resume.session_browser(id, &self.raw, data),
            "settings" if workflows::is_settings_action(action) => {
                let result = workflows::service(path, &self.raw, service, data)?;
                if action == "updateWorkflowSettings" {
                    self.reload_settings(path);
                }
                Ok(result)
            }
            "settings" if matches!(action, "today" | "sync" | "clearRecord" | "reimport") => {
                usage::settings_action(path, &self.raw, data)
            }
            "tasks" | "workflows" if workflows::execution::is_execution_action(service, action) => {
                self.execute_workflow(path, resume, workspace, responses, service, data)
            }
            "workflows" => {
                let (reply, events) =
                    workflows::service_with_events(path, &self.raw, service, data)?;
                notify(responses, service, events)?;
                Ok(reply)
            }
            "settings" => {
                if data.as_object().is_some_and(|o| o.len() == 1) {
                    match action {
                        "get" => return Ok(self.settings.clone()),
                        "agentsOverview" => {
                            return agents::overview(path, &self.registered_agents())
                                .ok_or("agent_unavailable");
                        }
                        _ => {}
                    }
                }
                let (result, updated) = settings::service(
                    path,
                    &self.raw,
                    &self.settings,
                    data,
                    self.system_zh,
                    self.launch_zh,
                )?;
                if let Some((raw, snapshot)) = updated {
                    self.webhooks.settings_changed(&self.raw, &raw);
                    self.cloud.settings_changed(&self.raw, &raw);
                    self.publishing.settings_changed(&self.raw, &raw);
                    self.raw = raw;
                    self.refresh_relays(path);
                    self.settings = snapshot;
                    if action == "patch" {
                        self.reschedule(path);
                    }
                }
                if matches!(
                    action,
                    "agentAdd"
                        | "agentSetSharedConfig"
                        | "agentToggle"
                        | "agentStartMode"
                        | "agentRename"
                        | "agentSetColor"
                        | "agentSetPinnedModels"
                        | "agentCheck"
                        | "agentReloadEnvironment"
                        | "agentRetry"
                        | "agentSetProxy"
                        | "agentRefreshAccount"
                        | "agentRefreshLimits"
                ) {
                    self.provider_agents_changed(path, responses)?;
                }
                Ok(result)
            }
            "bots" => bots::service(path, data),
            "commands" => commands::service(
                path,
                &self.raw,
                data,
                resume.bound(id),
                &self.prepared,
                &workspace.directory.available_projects(resume),
            ),
            "account" => {
                let reply = self.cloud.service(path, &self.raw, data)?;
                if matches!(
                    action,
                    "sign-out" | "sign-in" | "signOut" | "signIn" | "logout"
                ) {
                    self.refresh_relays(path);
                    self.publishing_account_changed(path, responses)?;
                }
                Ok(reply)
            }
            "market" if mcp_oauth::handles(action) => {
                let wake = self.turns.wake.clone();
                self.mcp_login
                    .request(path, &self.raw, data, move |progress| {
                        let _ = wake.send_blocking(Next::McpLogin(Box::new(progress)));
                    })
            }
            "market" => {
                let (mut reply, updated) =
                    market::service_with_context(path, &self.raw, data, || {
                        self.listener_status.clone()
                    })?;
                if matches!(
                    action,
                    "servers.oauthDisconnect"
                        | "disconnectMcpOAuth"
                        | "servers.uninstall"
                        | "servers.setEndpoint"
                ) && let Some(id) = data["serverId"].as_str()
                {
                    self.mcp_login.invalidate(id);
                }
                self.mcp_login.decorate(&mut reply);
                if updated.is_some() {
                    self.reload_settings(path);
                }
                Ok(reply)
            }
            "tasks" if action == "checkRoles" => {
                workflows::execution::check_roles(path, &self.raw, data)
            }
            "tasks" if !self.automation.tasks.is_empty() => {
                let (mut reply, events) = jobs::broker_tasks(
                    path,
                    data,
                    Some(&resume.projects),
                    self.locale(),
                    now_ms(),
                    &self.automation.tasks,
                )?;
                if action == "readStepSession"
                    && reply["sessionId"]
                        .as_str()
                        .is_some_and(|id| self.turns.owns(id))
                {
                    reply["status"] = json!("working");
                }
                for (target, event) in events {
                    notify(responses, target, vec![event])?;
                }
                Ok(reply)
            }
            "tasks" | "inbox" => {
                let (reply, events) = jobs::service_with_events(
                    path,
                    service,
                    data,
                    Some(&resume.projects),
                    self.locale(),
                    now_ms(),
                )?;
                for (target, event) in events {
                    notify(responses, target, vec![event])?;
                }
                Ok(reply)
            }
            "drafts" => drafts::service(path, &self.settings, resume.bound(id), data),
            "recovery" => {
                let bound = resume.bound(id);
                if bound.is_none()
                    && resume
                        .rows
                        .get(&id.to_string())
                        .is_some_and(|row| row["op"] == "open")
                {
                    return Err("session_closed");
                }
                self.returned_drafts.handle(path, id, bound, data)
            }
            "usage" => usage::service(path, &self.raw, data),
            "sessions" if action == "archives" => {
                self.admin_service(path, resume, id, data, workspace, responses)
            }
            "worktrees" => {
                let reply = self.worktrees.service(path, id, resume.bound(id), data)?;
                if action == "skipSetup" {
                    if let Some(folder) = reply["worktree"]["path"].as_str() {
                        self.worktree_changed(path, resume, workspace, folder, responses)
                            .map_err(|_| "request_failed")?;
                    }
                }
                if matches!(
                    action,
                    "remove" | "addRepository" | "skipSetup" | "retrySetup"
                ) {
                    self.refresh_directory(path, resume, workspace, false);
                }
                Ok(reply)
            }
            "projects" | "sessions" => {
                if self.turns.busy()
                    && matches!(
                        action,
                        "archive"
                            | "archiveCompletedSubsessions"
                            | "removeEmpty"
                            | "remove"
                            | "delete"
                            | "changeFolder"
                            | "linkChild"
                            | "closeSession"
                            | "fork"
                    )
                {
                    return Err("session_busy");
                }
                let now = now_ms() as u64;
                let mut reply = if service == "projects" {
                    if id != 0 {
                        return Err("invalid_request");
                    }
                    let (reply, events) =
                        resume
                            .archives
                            .projects_with_events(path, data, &resume.projects, now)?;
                    notify(responses, service, events)?;
                    reply
                } else {
                    if matches!(
                        action,
                        "rename"
                            | "markUnread"
                            | "pin"
                            | "archive"
                            | "restore"
                            | "fork"
                            | "delete"
                            | "linkChild"
                    ) && !(action == "delete" && id == 0)
                    {
                        resume.check_session_row(id, data)?;
                    }
                    if action == "openLinked"
                        && let Some(session) = data["sessionId"].as_str()
                        && self.turns.interactive_job(session)
                    {
                        if data.as_object().is_none_or(|obj| obj.len() != 2) {
                            return Err("unexpected_field");
                        }
                        resume
                            .archives
                            .open_running_job(path, session, &resume.sessions)?
                    } else if matches!(action, "prepare" | "setPreparedOption") {
                        // Check that the private handoff can represent this
                        // draft before publishing any of its handles.
                        let mut candidate = self.prepared.clone();
                        let result = resume.archives.sessions_with_state(
                            path,
                            data,
                            &resume.projects,
                            &resume.sessions,
                            Some(&mut candidate),
                            now,
                        )?;
                        prepared::export_resume(&candidate, &resume.preparation_scope(&self.raw))?;
                        self.prepared = candidate;
                        result
                    } else {
                        resume.archives.sessions_with_state(
                            path,
                            data,
                            &resume.projects,
                            &resume.sessions,
                            Some(&mut self.prepared),
                            now,
                        )?
                    }
                };
                if resume.update_directory(service, &reply)? {
                    self.worktrees.clear_views();
                    if service == "sessions"
                        && action == "fork"
                        && reply["session"]["worktree"]["state"] == "setup"
                    {
                        let fork = reply["session"]["id"].as_str().ok_or("request_failed")?;
                        match self.worktrees.prepare_worktree(path, fork) {
                            Ok(true) => reply["session"]["worktree"]["state"] = json!("ready"),
                            Ok(false) => {}
                            Err(reason) => {
                                self.refresh_directory(path, resume, workspace, false);
                                return Err(reason);
                            }
                        }
                    }
                    let revoke = matches!(
                        action,
                        "archive"
                            | "archiveCompletedSubsessions"
                            | "removeEmpty"
                            | "remove"
                            | "delete"
                    );
                    self.refresh_directory(path, resume, workspace, revoke);
                    if action == "changeFolder" {
                        self.reload_settings(path);
                    }
                }
                Ok(reply)
            }
            "routines" => self.routine_action(path, resume, workspace, responses, data),
            "reminders" => {
                let (result, events) =
                    schedules::service(path, service, data, &resume.sessions, now_ms())?;
                if !events.is_empty() || !matches!(action, "list" | "lastReply") {
                    self.reschedule(path);
                }
                notify(responses, service, events)?;
                Ok(result)
            }
            "artifacts" => {
                let projects = workspace.directory.available_projects(resume);
                let (result, events) = artifacts::service_with_events(
                    path,
                    data,
                    resume.bound(id),
                    &projects,
                    &resume.sessions,
                )?;
                if !events.is_empty() {
                    self.publishing_artifacts_changed();
                }
                notify(responses, "artifacts", events)?;
                Ok(result)
            }
            "ssh" | "remote" | "tunnels" | "hosts" => self.remote(path, resume, id, service, data),
            _ => Err("unsupported_op"),
        }
    }
}
