//! Routes that operate on a locked local profile. Only an explicit
//! needs_host result may transfer a request to the sidecar.
use super::*;
use kettu_host_core::desktop::{artifacts, bots, drafts, ssh};

impl Resume {
    fn bound(&self, id: usize) -> Option<&str> {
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

    fn update_directory(&mut self, service: &str, reply: &Value) -> ResultOf<bool> {
        let action = reply["action"].as_str().ok_or("request_failed")?;
        let (handles, field, key) = match (service, action) {
            ("projects", "addProject" | "unarchive") => (&mut self.projects, "project", "path"),
            ("sessions", "restore") => (&mut self.sessions, "session", "id"),
            ("projects", "update" | "rescan") => return Ok(true),
            ("projects", "archive") => {
                let removed = reply["archivedPath"].as_str().ok_or("request_failed")?;
                self.projects
                    .retain(|(p, _)| !workspace::same_workspace_path(removed, p));
                return Ok(true);
            }
            ("sessions", "archive") => {
                let key = &reply["session"]["id"];
                self.sessions.retain(|(s, _)| key != s);
                self.rows.retain(|_, row| row["session"] != *key);
                return Ok(true);
            }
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

fn notify(responses: &Sender<Event>, service: &str, events: Vec<Value>) -> ResultOf<()> {
    for data in events {
        let frame = serde_json::from_value(json!({
            "v":VERSION,"op":"service","id":0,"service":service,"token":0,"data":data
        }))
        .map_err(|_| "Invalid local notification")?;
        emit(responses, frame)?;
    }
    Ok(())
}

impl Local {
    pub(super) fn reschedule(&mut self, path: &Path) {
        let now = now_ms();
        // A changed profile may now need recovery or a live listener. Wake
        // separately, after delivering the result of the completed mutation.
        self.wake = background::deadlines(path, &self.raw, now)
            .unwrap_or_else(|_| background::Deadlines::host_now(now));
    }

    pub(super) fn poll_deadlines(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
    ) -> ResultOf<bool> {
        let Some(at) = self.wake.next() else {
            return Ok(true);
        };
        let due = at <= now_ms();
        if due || self.last_zone_check.elapsed() >= Duration::from_secs(30) {
            self.last_zone_check = Instant::now();
            if self.wake.time_zone_changed() {
                self.reschedule(path);
                // Update stored wall times even when the new deadline is later.
                return self.dispatch_due(path, responses);
            }
        }
        if due {
            self.dispatch_due(path, responses)
        } else {
            Ok(true)
        }
    }

    pub(super) fn dispatch_due(
        &mut self,
        path: &Path,
        responses: &Sender<Event>,
    ) -> ResultOf<bool> {
        let now = now_ms();
        if self.wake.host_due(now) {
            return Ok(false);
        }
        let Ok(events) = schedules::due(path, now) else {
            return Ok(false);
        };
        notify(responses, "reminders", events)?;
        // Use the same clock sample for both sides. A listener or an overdue
        // routine is reported as "now", even if the disk read took a while.
        self.wake = background::deadlines(path, &self.raw, now)
            .unwrap_or_else(|_| background::Deadlines::host_now(now));
        Ok(self.wake.next().is_none_or(|at| at > now))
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
        let action = data["action"].as_str().ok_or("needs_host")?;
        match service {
            "settings" => {
                if data.as_object().is_some_and(|o| o.len() == 1) {
                    match action {
                        "get" => return Ok(self.settings.clone()),
                        "today" => return usage::today(path, &self.raw),
                        "agentsOverview" => {
                            return agents::overview(path, &self.registered_agents())
                                .ok_or("needs_host");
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
                if action == "themeState" {
                    resume.native_theme_icons = Some(
                        data["icons"]
                            .as_array()
                            .map(|icons| {
                                icons
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default(),
                    );
                }
                if let Some((raw, snapshot)) = updated {
                    self.raw = raw;
                    self.settings = snapshot;
                    if action == "patch" {
                        self.reschedule(path);
                    }
                }
                Ok(result)
            }
            "bots" => bots::service(path, data),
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
                drafts::returned_preview(path, bound, data, &mut self.recovery_revision)
            }
            "usage" => usage::service(path, &self.raw, data),
            "search" => self.search.service(
                path,
                data,
                resume.bound(id),
                &resume.sessions,
                now_ms() as u64,
            ),
            "sessions" if action == "archives" => {
                self.search.archive_request(path, data, now_ms() as u64)
            }
            "worktrees" => self.worktrees.service(path, id, resume.bound(id), data),
            "projects" | "sessions" => {
                let now = now_ms() as u64;
                let reply = if service == "projects" {
                    if id != 0 {
                        return Err("invalid_request");
                    }
                    resume
                        .archives
                        .projects(path, data, &resume.projects, now)?
                } else {
                    if matches!(
                        action,
                        "rename" | "markUnread" | "pin" | "archive" | "restore"
                    ) {
                        resume.check_session_row(id, data)?;
                    }
                    resume
                        .archives
                        .sessions(path, data, &resume.projects, &resume.sessions, now)?
                };
                if service == "sessions" && action == "archive" {
                    workspace.bind(id, None);
                    self.older.remove(&id);
                }
                if resume.update_directory(service, &reply)? {
                    // Discard revoked file/terminal scopes even if the new
                    // catalog cannot be read. Do not repeat a committed write.
                    workspace.directory = Directory::default();
                    workspace.files.clear();
                    self.worktrees.clear_views();
                    self.search.invalidate();
                    self.reschedule(path);
                    match catalog::catalog(path) {
                        Ok(catalog) => {
                            workspace.directory = Directory::from_catalog(&catalog, resume)
                        }
                        Err(_) => self.wake = background::Deadlines::host_now(now_ms()),
                    }
                }
                Ok(reply)
            }
            "reminders" | "routines" => {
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
                notify(responses, "artifacts", events)?;
                Ok(result)
            }
            "ssh" | "remote" | "tunnels" | "hosts" => {
                ssh::service(path, service, data, resume.ssh_revision.unwrap_or(1))
            }
            _ => Err("needs_host"),
        }
    }
}
