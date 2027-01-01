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
    pub(super) fn select_agent(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        command: &CommandLine,
    ) -> ResultOf<Value> {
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
            .ok_or("needs_host")?;
        let mut request = serde_json::to_value(command).map_err(|_| "invalid_request")?;
        let selection = if let Some(accepted) = accept {
            let Some(choice) = self.preview.as_ref() else {
                // A preview made by a prior worker must be revalidated there.
                return if resume.preview.is_some() {
                    Err("needs_host")
                } else {
                    Err("agent_unavailable")
                };
            };
            if !choice.accepts(id, *accepted, project, agent) {
                return Err("agent_unavailable");
            }
            let chosen = choice.choose(model.as_deref())?;
            let object = request.as_object_mut().ok_or("invalid_request")?;
            object.remove("accept");
            object.remove("model");
            chosen
        } else if *preview && matches!(agent.as_str(), "codex" | "antigravity") {
            agents::refresh(
                path,
                &self.registered_agents(),
                agent,
                (!project.is_empty()).then(|| Path::new(project)),
            )?
        } else if cached["state"] == "available" || cached["state"] == "unchecked" {
            if *preview
                && !cached["models"]
                    .as_array()
                    .is_some_and(|choices| !choices.is_empty())
            {
                return Err("needs_host");
            }
            cached.clone()
        } else {
            return Err("needs_host");
        };

        if *preview {
            resume.preview = Some(request.clone());
            self.preview = Some(Preview {
                request,
                agent: selection.clone(),
            });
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
        Ok(json!({"v":VERSION,"op":"agent","id":id,"token":token,"agent":selection}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
