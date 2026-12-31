use super::*;
use kettu_host_core::desktop::jobs;
use serde_json::Map;

pub(in super::super) fn step_tools() -> Vec<Value> {
    vec![
        json!({
            "name":"get_task", "description":"Inspect this workflow task and its step progress.",
            "annotations":{"readOnlyHint":true},
            "inputSchema":{"type":"object","additionalProperties":false,
                "properties":{"task_id":{"type":"string","minLength":1,"maxLength":64}}}
        }),
        json!({
            "name":"report_step","description":"Report this step once and end your turn. For a question, pass only waiting_for_user. For an inline document use the fenced report in your response.",
            "annotations":{"readOnlyHint":false},
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{
                "waiting_for_user":{"type":"string","minLength":1,"maxLength":2000},
                "outcome":{"type":"string","maxLength":60},
                "note":{"type":"string","maxLength":8000},
                "artifact_id":{"type":"string","minLength":1,"maxLength":64},
                "deliverables":{"type":"array","maxItems":20,"items":{
                    "type":"object","additionalProperties":false,"required":["title"],
                    "properties":{
                        "title":{"type":"string","minLength":1,"maxLength":120},
                        "detail":{"type":"string","maxLength":160},
                        "path":{"type":"string","minLength":1,"maxLength":512},
                        "url":{"type":"string","minLength":1,"maxLength":2048}
                    }
                }}
            }}
        }),
    ]
}

impl Local {
    pub(in super::super) fn step_tool(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
        session: &str,
        name: &str,
        args: &Map<String, Value>,
    ) -> ResultOf<Value> {
        let step = self
            .automation
            .steps
            .get(session)
            .ok_or("operation_restricted")?;
        if name == "get_task" {
            if args
                .iter()
                .any(|(key, value)| key != "task_id" || value != &step.task)
            {
                return Err("operation_restricted");
            }
            let (view, _) = jobs::broker_tasks(
                path,
                &json!({"action":"get","taskId":step.task}),
                Some(&resume.projects),
                self.locale(),
                now_ms(),
                &self.automation.tasks,
            )?;
            return Ok(json!({"task":view["task"],"round_id":step.round}));
        }
        if name != "report_step" || step.waiting {
            return Err("operation_restricted");
        }
        if step.reported {
            return Ok(json!({"accepted":false,"next":{"kind":"stop"}}));
        }
        let result = flow::report_tool(
            path,
            &self.raw,
            &step.task,
            &step.round,
            session,
            args,
            now_ms(),
        )?;
        let waiting = args.contains_key("waiting_for_user") || result.reply["state"] == "reviewing";
        self.automation
            .steps
            .get_mut(session)
            .ok_or("conflict")?
            .reported = true;
        self.apply_workflow(path, resume, workspace, responses, result)
            .map_err(committed)?;
        self.reschedule(path);
        Ok(json!({"accepted":true,"next":{"kind":if waiting {"wait"} else {"stop"}}}))
    }
}
