use super::*;

impl Local {
    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn run_handoff(
        &mut self,
        profile: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        mode: &str,
        name: &str,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let parent = resume.bound(id).ok_or("session_not_started")?.to_owned();
        if self.turns.owns(&parent) {
            return Err("session_busy");
        }
        let epoch = resume.rows[&id.to_string()]["epoch"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("invalid_session_id")?;
        let target = data["agentId"].as_str().ok_or("invalid_request")?;
        let text = data["text"].as_str().ok_or("missing_text")?;
        let delegate = data["action"] == "delegate";
        let mut writer = Writer::open(profile, &parent)?;
        let model = if target == writer.agent {
            writer.model.clone()
        } else {
            agents::launch_turn(
                profile,
                &self.registered_agents(),
                target,
                None,
                Some(mode),
                None,
                true,
            )?
            .provider
            .as_ref()
            .map(|p| p.encoded_model())
            .transpose()?
        };
        let mut plan = self.plan_turn(
            profile,
            target,
            writer.cwd.clone(),
            None,
            model.clone(),
            Some(mode.to_owned()),
            None,
            &text.into(),
            None,
        )?;
        let context = Writer::handoff_context(profile, &parent, data["summarize"] == true)?;
        if !context.is_empty() {
            let instruction = if data["summarize"] == true {
                "Summarize this context before carrying on."
            } else {
                ""
            };
            plan.skill_context = Some(format!(
                "Prior conversation for reference only. {instruction} Follow the new user request below.\n\n{context}\n\nNew request:"
            ));
        }
        let mut reply = json!({"action":data["action"],"agentId":target,"agentName":name});
        let (session, row, version, base) = if delegate {
            let handle = resume
                .sessions
                .iter()
                .find(|(key, _)| key == &parent)
                .map(|(_, handle)| handle.clone())
                .ok_or("conflict")?;
            let title = text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(80)
                .collect::<String>();
            let mut request = json!({"action":"createLocal","agentId":target,
                "options":{"mode":mode},"title":title,"parentHandle":handle});
            if let Some(provider) = &plan.turn.provider {
                request["provider"] = provider.selection.clone();
            }
            if let Some(model) = &plan.turn.model {
                request["options"]["model"] = json!(model);
            }
            let created = resume.archives.sessions(
                profile,
                &request,
                &resume.projects,
                &resume.sessions,
                now_ms() as u64,
            )?;
            resume
                .update_directory("sessions", &created)
                .map_err(committed)?;
            self.refresh_directory(profile, resume, workspace, false);
            let child = created["session"]["id"].as_str().ok_or("request_failed")?;
            writer = Writer::open(profile, child).map_err(committed)?;
            if writer.cwd != plan.turn.cwd
                || writer.agent != target
                || writer.mode.as_deref() != Some(mode)
            {
                return Err("conflict");
            }
            reply["childTitle"] = json!(title);
            reply["session"] = created["session"].clone();
            (child.to_owned(), 0, 1, 0)
        } else {
            writer.prepare_handoff(target, mode, &context, data["summarize"] == true)?;
            writer.model = model;
            if !self.lengths.contains_key(&id) {
                let page = history::open_with_cursor(profile, id, u64::from(epoch), &parent)?;
                for frame in self.replay(id, page).ok_or("snapshot_failed")? {
                    emit(responses, frame)?;
                }
            }
            (
                parent,
                id,
                epoch,
                self.lengths.get(&id).copied().ok_or("snapshot_failed")?,
            )
        };
        self.turns
            .start(
                writer,
                plan,
                row,
                version,
                &session,
                base,
                !delegate && self.older.contains_key(&id),
                None,
                resume,
                responses,
            )
            .map_err(committed)?;
        self.search.invalidate();
        if !delegate {
            self.refresh_directory(profile, resume, workspace, false);
        }
        Ok(reply)
    }
}
