//! Routine children report directly to the requesting MCP call. They may not
//! detach, change workspaces, initiate another child, or escalate permissions.
use super::*;
use kettu_host_core::desktop::{market, runtime::builtin::CancelToken, schedules};

pub(super) fn declaration(path: &Path, raw: &Value, agent: &str) -> ResultOf<Value> {
    let tools = market::native_tools(path, raw, agent)?.ok_or("operation_restricted")?;
    if !tools.iter().any(|t| t["name"] == "start_session") {
        return Err("operation_restricted");
    }
    Ok(json!({"name":"start_session",
        "description":"Run a linked child in this project with the same agent and permissions. Wait for the child's final report. Only one child may run at a time.",
        "inputSchema":{"type":"object","properties":{"prompt":{"type":"string","minLength":1,"maxLength":32768}},
            "required":["prompt"],"additionalProperties":false}}))
}

fn prompt(args: &serde_json::Map<String, Value>) -> ResultOf<&str> {
    if args.len() != 1 {
        return Err("operation_restricted");
    }
    args.get("prompt")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.len() <= 32768 && !s.contains('\0'))
        .ok_or("invalid_request")
}

impl Local {
    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn routine_child(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
        generation: u64,
        args: &serde_json::Map<String, Value>,
        cancel: CancelToken,
    ) -> ResultOf<mpsc::Receiver<ResultOf<Value>>> {
        let prompt = prompt(args)?;
        let active = self
            .turns
            .running
            .get(&generation)
            .filter(|a| !a.stopped && a.driver.is_some() && a.builtin.is_some())
            .ok_or("session_closed")?;
        let source = active
            .job
            .as_ref()
            .and_then(|j| j.routine.as_ref())
            .filter(|r| r["allowSubsessions"] == true && r["parentSessionId"].is_null())
            .ok_or("operation_restricted")?;
        let parent = active.session.clone();
        if self.turns.running.values().any(|a| {
            a.job
                .as_ref()
                .and_then(|j| j.routine.as_ref())
                .is_some_and(|r| r["parentSessionId"] == parent)
        }) {
            return Err("session_busy");
        }
        let run =
            schedules::active_run_for_session(path, &parent)?.ok_or("operation_restricted")?;
        if source["runId"] != run.id || run.status != "running" {
            return Err("operation_restricted");
        }
        let mut reference = source.clone();
        reference["parentSessionId"] = json!(parent);
        reference["allowSubsessions"] = json!(false);
        let agent = active.writer.agent.clone();
        let project = active.writer.cwd.clone();
        let mode = active.writer.mode.clone().ok_or("operation_restricted")?;
        let model = active.writer.model.clone();
        let effort = active.writer.effort.clone();
        declaration(path, &self.raw, &agent)?;
        let view = self.service(
            path,
            resume,
            0,
            "routines",
            &json!({"action":"list"}),
            workspace,
            responses,
        )?;
        if !view["routines"].as_array().is_some_and(|items| {
            items.iter().any(|r| {
                r["id"] == reference["routineId"]
                    && r["allowSubsessions"] == true
                    && r["scope"] == reference["scope"]
                    && r["permissionMode"] == reference["permissionMode"]
                    && r["botId"].is_null()
                    && r["agentId"] == agent
                    && r["projectPath"].as_str().map(Path::new) == Some(project.as_path())
            })
        }) {
            return Err("operation_restricted");
        }
        if cancel.is_cancelled() {
            return Err("cancelled");
        }
        let job = Job {
            agent: &agent,
            project: Some(project.to_str().ok_or("project_unavailable")?),
            mode: Some(&mode),
            model: model.as_deref(),
            effort: effort.as_deref(),
            prompt,
            routine: Some(&reference),
            ..Default::default()
        };
        let session = self.start_job(path, resume, workspace, responses, &job)?;
        let child = self
            .turns
            .running
            .values_mut()
            .find(|a| a.session == session)
            .and_then(|a| a.job.as_mut())
            .ok_or("request_failed")?;
        let (tx, rx) = mpsc::channel();
        child.child_reply = Some(tx);
        child.child_cancel = Some(cancel);
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routine_children_cannot_choose_a_new_grant_or_detach() {
        for (key, value) in [
            ("detach", json!(true)),
            ("agent", json!("other")),
            ("mode", json!("full-access")),
            ("project", json!("elsewhere")),
            ("host", json!("other")),
        ] {
            let args = json!({"prompt":"Inspect",key:value});
            assert_eq!(
                prompt(args.as_object().unwrap()),
                Err("operation_restricted")
            );
        }
        assert_eq!(
            prompt(json!({"prompt":"Inspect"}).as_object().unwrap()),
            Ok("Inspect")
        );
    }
}
