//! A preview never replaces a draft until its originating row and token
//! accept one of the choices displayed for that project.
use super::*;

pub(super) struct Preview {
    pub request: Value,
    pub(super) agent: Value,
}

impl Preview {
    fn accepts(&self, id: usize, token: u32, project: &str, agent: &str) -> bool {
        self.request["id"] == id
            && self.request["token"] == token
            && self.request["project"] == project
            && self.request["agent"] == agent
    }

    fn choose(&self, model: Option<&str>) -> ResultOf<Value> {
        let choices = self.agent["models"].as_array().ok_or("agent_unavailable")?;
        let mut agent = self.agent.clone();
        if let Some(model) = model {
            if !choices.iter().any(|choice| choice["id"] == model) {
                return Err("agent_unavailable");
            }
            agent["model"] = json!(model);
        } else if !choices.is_empty() {
            return Err("invalid_request");
        }
        Ok(agent)
    }
}

impl Local {
    fn remember_agent(
        &mut self,
        path: &Path,
        agent: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        if self.raw["general"]["lastUsedAgent"] == agent {
            return Ok(());
        }
        let (_, updated) = settings::service(
            path,
            &self.raw,
            &self.settings,
            &json!({"action":"patch","patch":{"general":{"lastUsedAgent":agent}}}),
            self.system_zh,
            self.launch_zh,
        )?;
        let (raw, snapshot) = updated.ok_or("request_failed")?;
        self.raw = raw;
        self.settings = snapshot;
        services::notify(
            responses,
            "settings",
            vec![json!({
                "event":"updated","revision":self.settings["revision"],"settings":self.settings
            })],
        )
    }

    // The session or option change is already committed. A preference write
    // failure must not report the prompt as unsent or cause a duplicate send.
    pub(super) fn remember_selection(
        &mut self,
        path: &Path,
        session: &str,
        agent: &str,
        model: Option<&str>,
        responses: &Sender<Event>,
    ) {
        if let Err(reason) = self.remember_agent(path, agent, responses) {
            eprintln!("Could not remember the last used agent ({reason}).");
        }
        if let Some(model) = model {
            let selection = self
                .turn_edits
                .selections
                .get(session)
                .filter(|s| s["id"] == agent)
                .or_else(|| {
                    self.agents.as_ref()?["agents"]
                        .as_array()?
                        .iter()
                        .find(|a| a["id"] == agent)
                })
                .unwrap_or(&Value::Null);
            match agents::remember_model(path, agent, model, selection) {
                Ok(true) => {
                    if let Err(reason) = self.provider_agents_changed(path, responses) {
                        eprintln!("Could not refresh the remembered model ({reason}).");
                    }
                }
                Ok(false) => {}
                Err(reason) => eprintln!("Could not remember the chosen model ({reason})."),
            }
        }
    }

    // A preview may be revisited while its CLI is still starting. Share the
    // read for that exact agent and project, but only answer the latest token.
    fn start_agent_check(
        &mut self,
        path: &Path,
        agent: &str,
        project: &str,
        request: &Value,
    ) -> ResultOf<()> {
        let key = (agent.to_owned(), project.to_owned());
        if let Some(waiting) = self.agent_checks.get_mut(&key) {
            waiting.clone_from(request);
            return Ok(());
        }
        // Limit concurrent CLI startups when moving quickly across the rail.
        if self.agent_checks.len() >= 4 {
            return Err("session_busy");
        }
        let profile = path.to_owned();
        let settings = self.registered_agents();
        let wake = self.turns.wake.clone();
        let target = key.clone();
        thread::Builder::new()
            .name("agent-models".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| {
                    agents::refresh(
                        &profile,
                        &settings,
                        &target.0,
                        (!target.1.is_empty()).then(|| Path::new(&target.1)),
                    )
                })
                .unwrap_or(Err("request_failed"));
                let _ = wake.send_blocking(Next::AgentCheck(target, result));
            })
            .map_err(|_| "request_failed")?;
        self.agent_checks.insert(key, request.clone());
        Ok(())
    }

    pub(super) fn finish_agent_check(
        &mut self,
        resume: &mut Resume,
        key: (String, String),
        result: ResultOf<Value>,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        let Some(request) = self.agent_checks.remove(&key) else {
            return Ok(());
        };
        let Some(preview) = self
            .preview
            .as_mut()
            .filter(|p| p.request == request && resume.preview.as_ref() == Some(&request))
        else {
            return Ok(());
        };
        let id = &request["id"];
        let token = &request["token"];
        let frame = match result {
            Ok(mut agent) => {
                // A probe returns the CLI or provider default. Preserve a
                // remembered provider choice only while it is still offered.
                if let Some(model) = preview.agent["model"].as_str()
                    && model.starts_with("kettu-provider:")
                    && agent["models"]
                        .as_array()
                        .is_some_and(|choices| choices.iter().any(|c| c["id"] == model))
                {
                    agent["model"] = json!(model);
                }
                for field in ["draftModel", "draftEffort"] {
                    if let Some(value) = preview.agent.get(field) {
                        agent[field] = value.clone();
                    }
                }
                if agent == preview.agent {
                    return Ok(());
                }
                preview.agent = agent;
                json!({"v":VERSION,"op":"agent","id":id,"token":token,"agent":preview.agent})
            }
            Err(error) => {
                self.preview = None;
                resume.preview = None;
                json!({"v":VERSION,"op":"failure","action":"checkagent","id":id,"token":token,"error":error})
            }
        };
        emit(
            responses,
            serde_json::from_value(frame).map_err(|_| "snapshot_failed")?,
        )
    }

    pub(super) fn select_agent(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        command: &CommandLine,
    ) -> ResultOf<Option<Value>> {
        let Request::CheckAgent {
            agent,
            token,
            project,
            preview,
            accept,
            model,
        } = &command.request
        else {
            return Err("invalid_request");
        };
        let id = command.id;
        if resume
            .rows
            .get(&id.to_string())
            .is_some_and(|row| row["op"] == "open")
        {
            return Err("invalid_session_id");
        }
        if !project.is_empty()
            && !workspace
                .directory
                .available_projects(resume)
                .iter()
                .any(|(p, _)| p == project)
        {
            return Err("project_unavailable");
        }
        let cached = self
            .agents
            .as_ref()
            .and_then(|a| a["agents"].as_array())
            .and_then(|agents| agents.iter().find(|a| a["id"] == *agent))
            .ok_or("agent_unavailable")?;
        let mut request = serde_json::to_value(command).map_err(|_| "invalid_request")?;
        let refresh = *preview
            && (matches!(agent.split('~').next(), Some("codex" | "antigravity"))
                || cached["models"].as_array().is_none_or(Vec::is_empty));
        let selection = if let Some(accepted) = accept {
            let restored;
            let choice = if let Some(choice) = self.preview.as_ref() {
                choice
            } else {
                let original = resume.preview.as_ref().ok_or("agent_unavailable")?;
                restored = Preview {
                    request: original.clone(),
                    agent: cached.clone(),
                };
                &restored
            };
            if !choice.accepts(id, *accepted, project, agent) {
                return Err("agent_unavailable");
            }
            let chosen = choice.choose(model.as_deref())?;
            let object = request.as_object_mut().ok_or("invalid_request")?;
            object.remove("accept");
            object.remove("model");
            chosen
        } else if cached["state"] == "available" || cached["state"] == "unchecked" {
            cached.clone()
        } else if refresh {
            // Retry a failed installation or login check without exposing stale choices.
            Value::Null
        } else {
            return Err("agent_unavailable");
        };

        if *preview {
            let empty = selection["models"].as_array().is_none_or(Vec::is_empty);
            if refresh && let Err(error) = self.start_agent_check(path, agent, project, &request) {
                if empty {
                    return Err(error);
                }
                eprintln!("Could not start a model refresh ({error}). Keeping cached choices.");
            }
            resume.preview = Some(request.clone());
            self.preview = Some(Preview {
                request,
                agent: if empty {
                    Value::Null
                } else {
                    selection.clone()
                },
            });
            if empty {
                return Ok(None);
            }
        } else {
            if resume
                .preview
                .as_ref()
                .is_some_and(|value| value["id"] == id)
            {
                resume.preview = None;
                self.preview = None;
            }
            self.worktrees.detach(id);
            self.draft_agents.insert(id, selection.clone());
            workspace.bind(id, None);
            resume.rows.insert(id.to_string(), request);
        }
        Ok(Some(
            json!({"v":VERSION,"op":"agent","id":id,"token":token,"agent":selection}),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_used_agent_and_model_survive_a_fresh_draft_and_restart() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("isolated");
        integration::fixture(root.path(), &project);
        let path = resolve_profile(Some(root.path()), false).unwrap();
        let _lock = ProfileLock::acquire(&path).unwrap();
        let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
        let (responses, events) = async_channel::unbounded();
        let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
        let mut resume = Resume::new(Some(&catalog::catalog(&path).unwrap()));
        let reply = resume
            .archives
            .sessions_with_state(
                &path,
                &json!({"action":"createLocal","agentId":"codex","options":{"model":"one"},
                "projectPath":project}),
                &resume.projects,
                &resume.sessions,
                None,
                now_ms() as u64,
            )
            .unwrap();
        resume.update_directory("sessions", &reply).unwrap();
        let key = reply["session"]["id"].as_str().unwrap();
        resume
            .rows
            .insert("1".into(), json!({"op":"open","session":key,"epoch":1}));
        let preview = json!({"id":"codex","model":"one","models":[
            {"id":"one","name":"One"},{"id":"two","name":"Two"}
        ]});
        local.turn_edits.selections.insert(key.into(), preview);
        let mut options = |data: Value| {
            local
                .turn_edit(
                    &path,
                    &mut resume,
                    1,
                    "options",
                    &data,
                    &mut workspace,
                    &responses,
                )
                .unwrap()
        };
        let menu = options(json!({"action":"list","epoch":1}));
        assert_eq!(menu["groups"][0]["choices"][0]["selected"], true);
        let changed = options(json!({"action":"set","epoch":1,"kind":"model","index":1,
            "revision":menu["revision"]}));
        assert_eq!(changed["queued"], false);
        assert_eq!(local.settings["general"]["lastUsedAgent"], "codex");
        assert!(std::iter::from_fn(|| events.try_recv().ok()).any(|event| {
            let Update::Service(frame) = event.unwrap().update else {
                return false;
            };
            let (token, data) = frame.service_reply();
            token == 0 && data.unwrap()["settings"]["general"]["lastUsedAgent"] == "codex"
        }));
        let mut check_draft = |local: &mut Local| {
            let agents = local.agents.as_mut().unwrap();
            assert_eq!(agents["defaultAgent"], "codex");
            // The test machine need not have Codex installed.
            let codex = agents["agents"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|agent| agent["id"] == "codex")
                .unwrap();
            codex["state"] = json!("unchecked");
            let request = CommandLine {
                v: VERSION,
                id: 2,
                request: Request::CheckAgent {
                    token: 2,
                    project: String::new(),
                    agent: "codex".into(),
                    preview: false,
                    accept: None,
                    model: None,
                },
            };
            let draft = local
                .select_agent(&path, &mut resume, &mut workspace, &request)
                .unwrap()
                .unwrap();
            assert_eq!(draft["agent"]["model"], "two");
        };
        check_draft(&mut local);
        let mut reopened = Local::load(Target::Live { zh: false }, &path).unwrap();
        reopened.agents = Some(agents::agents(&path, &reopened.registered_agents()).unwrap());
        check_draft(&mut reopened);
    }

    #[test]
    fn cached_preview_is_selectable_while_the_project_check_is_pending() {
        let root = tempfile::tempdir().unwrap();
        let path = resolve_profile(Some(root.path()), false).unwrap();
        let _lock = ProfileLock::acquire(&path).unwrap();
        let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
        let mut resume = Resume::new(None);
        let (responses, events) = async_channel::unbounded();
        let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
        let cached = json!({"id":"antigravity","name":"Antigravity","state":"unchecked",
            "models":[{"id":"one","name":"One"}],"model":"one","modes":[]});
        local.agents = Some(json!({"agents":[cached]}));
        let key = ("antigravity".to_owned(), String::new());
        let request = |token, accept: Option<u32>, model: Option<&str>| CommandLine {
            v: VERSION,
            id: 1,
            request: Request::CheckAgent {
                token,
                project: String::new(),
                agent: key.0.clone(),
                preview: accept.is_none(),
                accept,
                model: model.map(str::to_owned),
            },
        };
        // Hold the worker result until after the cached reply. No CLI runs in this test.
        local.agent_checks.insert(key.clone(), Value::Null);
        for token in [2, 3] {
            let start = Instant::now();
            let reply = local
                .select_agent(
                    &path,
                    &mut resume,
                    &mut workspace,
                    &request(token, None, None),
                )
                .unwrap()
                .unwrap();
            assert_eq!(reply["agent"], cached);
            assert_eq!(reply["token"], token);
            assert_eq!(local.agent_checks.len(), 1);
            eprintln!(
                "Cached preview before CLI completion: {:?}",
                start.elapsed()
            );
        }
        let mut refreshed = cached.clone();
        refreshed["models"][0] = json!({"id":"two","name":"Two"});
        refreshed["model"] = json!("two");
        local
            .finish_agent_check(&mut resume, key.clone(), Ok(refreshed), &responses)
            .unwrap();
        let Update::Agent { token, agent, .. } = events.try_recv().unwrap().unwrap().update else {
            panic!("missing refresh")
        };
        assert_eq!(token, 3);
        assert_eq!(agent.model.as_deref(), Some("two"));
        assert_eq!(
            local.select_agent(
                &path,
                &mut resume,
                &mut workspace,
                &request(4, Some(3), Some("one"))
            ),
            Err("agent_unavailable")
        );

        // A removed CLI must still report its failure asynchronously. Accepting
        // a visible choice first makes that reply stale for the preview.
        local.raw["agentOverrides"]["antigravity"]["uninstalled"] = json!(true);
        local
            .select_agent(&path, &mut resume, &mut workspace, &request(5, None, None))
            .unwrap();
        let accepted = local
            .select_agent(
                &path,
                &mut resume,
                &mut workspace,
                &request(6, Some(5), Some("one")),
            )
            .unwrap()
            .unwrap();
        assert_eq!(accepted["agent"]["model"], "one");
        let (_tx, requests) = bounded(1);
        let Next::AgentCheck(target, result) = next_command(
            &requests,
            &local.turns.pending,
            None,
            Some(now_ms() + 5000),
            None,
            None,
        )
        .unwrap() else {
            panic!("missing agent check")
        };
        assert_eq!(target, key);
        assert_eq!(result, Err("agent_unavailable"));
        local
            .finish_agent_check(&mut resume, target, result, &responses)
            .unwrap();
        assert!(events.is_empty());
        assert_eq!(local.draft_agents[&1]["model"], "one");

        local.agents.as_mut().unwrap()["agents"][0]["models"] = json!([]);
        local.agent_checks.insert(key.clone(), Value::Null);
        assert!(
            local
                .select_agent(&path, &mut resume, &mut workspace, &request(7, None, None))
                .unwrap()
                .is_none()
        );
        local
            .finish_agent_check(&mut resume, key.clone(), Err("auth_required"), &responses)
            .unwrap();
        let Update::Failure(failure) = events.try_recv().unwrap().unwrap().update else {
            panic!("missing preview failure")
        };
        assert_eq!(failure.code(), "auth_required");
        assert!(resume.preview.is_none());
    }

    #[test]
    fn accepting_a_preview_requires_the_original_model_and_row() {
        let pick = Preview {
            request: json!({"id":2,"token":8,"agent":"codex","project":"p"}),
            agent: json!({"models":[{"id":"m"}]}),
        };
        assert!(pick.accepts(2, 8, "p", "codex"));
        assert!(!pick.accepts(1, 8, "p", "codex"));
        assert!(!pick.accepts(2, 7, "p", "codex"));
        assert!(!pick.accepts(2, 8, "q", "codex"));
        assert!(!pick.accepts(2, 8, "p", "antigravity"));
        assert_eq!(pick.choose(None), Err("invalid_request"));
        assert_eq!(pick.choose(Some("other")), Err("agent_unavailable"));
        assert_eq!(pick.choose(Some("m")).unwrap()["model"], "m");
    }
}
