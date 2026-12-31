//! User-turn automation tools. Workflow steps have a separate, round-scoped
//! grant. Changes to routines still go through the host's approval cards.
use super::*;
use serde_json::Map;

const STATUSES: [&str; 6] = ["all", "running", "queued", "done", "dropped", "cancelled"];

pub(super) fn schema(name: &str) -> Option<Value> {
    let id = json!({"type":"string","minLength":1,"maxLength":64});
    let (properties, required) = match name {
        "list_tasks" => (
            json!({
                "status":{"type":"string","enum":STATUSES},
                "workflow_id":id,
                "include_archived":{"type":"boolean","default":false},
                "limit":{"type":"integer","minimum":1,"maximum":100,"default":30}
            }),
            vec![],
        ),
        "get_task" => (json!({"task_id":id}), vec!["task_id"]),
        "list_routines" => (json!({}), vec![]),
        _ => return None,
    };
    Some(
        json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
    )
}

fn visible(task: &Value, session: &str, project: &str) -> bool {
    task["fromSessionId"] == session
        || (!project.is_empty()
            && task["projectPath"].as_str().is_some_and(|path| {
                path == project
                    || (cfg!(windows)
                        && path
                            .replace('/', "\\")
                            .eq_ignore_ascii_case(&project.replace('/', "\\")))
            }))
}

fn id(value: &Value) -> ResultOf<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| {
            !text.is_empty()
                && text.encode_utf16().count() <= 64
                && !text.chars().any(char::is_control)
        })
        .ok_or("invalid_request")
}

fn timestamp(value: &Value) -> Option<String> {
    let date = time::OffsetDateTime::from_unix_timestamp_nanos(value.as_i64()? as i128 * 1_000_000)
        .ok()?;
    Some(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        date.year(),
        date.month() as u8,
        date.day(),
        date.hour(),
        date.minute(),
        date.second(),
        date.millisecond()
    ))
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn task_data(view: &Value) -> Value {
    let mut queued = Vec::new();
    if view["status"] == "running" {
        if view["rounds"].is_array() {
            for row in items(&view["rounds"])
                .iter()
                .filter(|r| r["state"] == "queued")
                .chain(items(&view["waiting"]))
            {
                if !queued.contains(&row["stepId"]) {
                    queued.push(row["stepId"].clone());
                }
            }
        } else {
            queued.extend(
                items(&view["steps"])
                    .iter()
                    .filter(|s| s["state"] == "waiting")
                    .map(|s| s["id"].clone()),
            );
        }
    }
    let steps: Vec<_> = items(&view["steps"])
        .iter()
        .map(|step| {
            let latest = items(&view["rounds"])
                .iter()
                .rev()
                .find(|r| r["stepId"] == step["id"]);
            json!({"id":step["id"],"name":step["name"],"mode":step["mode"],"state":step["state"],
            "agent":step["agentId"],"session_id":step["sessionId"],"rounds":step["rounds"],
            "latest_round":latest.map(|r|json!({
                "id":r["id"],"n":r["n"],"state":r["state"],"outcome":r["outcome"],
                "note":r["note"],"stuck":r["stuck"],"asking":r["asking"],"document":r["document"]
            }))})
        })
        .collect();
    let mut data = json!({
        "id":view["id"],"title":view["title"],"workflow_id":view["workflowId"],"workflow_name":view["workflowName"],
        "project_path":view["projectPath"],"status":view["status"],"end":view["end"],"running":view["running"],
        "queued":!queued.is_empty(),"queued_steps":queued,"needs_you":view["needsYou"],"error":view["error"],
        "from_session_id":view["fromSessionId"],"archived":view["archived"],"created_at":timestamp(&view["createdAt"]),
        "updated_at":timestamp(&view["updatedAt"]),"ended_at":timestamp(&view["endedAt"]),"steps":steps
    });
    if view["rounds"].is_array() {
        data["permission"] = json!({"mode":view["permissionMode"],"level":view["permissionLevel"]});
        data["waiting_steps"] = view["waiting"].clone();
        data["needs"] = view["needs"].clone();
        data["deliverables"] = view["deliverables"].clone();
        data["circuit_breaker"] = view["circuitBreaker"].clone();
    }
    data
}

fn run_data(run: &Value) -> Option<Value> {
    run.as_object()?;
    Some(
        json!({"id":run["id"],"status":run["status"],"trigger":run["trigger"],
        "startedAt":timestamp(&run["startedAt"]),"endedAt":timestamp(&run["endedAt"])}),
    )
}

fn routine_list(view: &Value) -> ResultOf<Value> {
    // A desktop user can see Bot routines that an agent may not inspect.
    // Standalone summaries deliberately exclude prompts and run transcripts.
    let routines:Vec<_> = view["routines"].as_array().ok_or("request_failed")?.iter()
        .filter(|r|r["botId"].is_null())
        .map(|r|json!({
            "id":r["id"],"name":r["name"],"state":r["state"],"enabled":r["enabled"],
            "schedule":r["schedule"],"nextRun":timestamp(&r["nextRunAt"]),"agent":r["agentId"],
            "project":r["projectPath"],"readRoots":r["readRoots"],"scope":r["scope"]["level"],"web":r["scope"]["web"],
            "permissionMode":r["permissionMode"],"allowSubsessions":r["allowSubsessions"],"reportPolicy":r["reportPolicy"],
            "timeLimitMinutes":r["timeLimitMinutes"],"activeRun":run_data(&r["activeRun"]),"lastRun":run_data(&r["lastRun"]),
            "runs":r["runs"],"sessions":r["sessions"]
        })).collect();
    Ok(json!({"routines":routines,"scope":"standalone","problem":view["problem"]["reason"]}))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn call(
    local: &mut Local,
    path: &Path,
    resume: &mut Resume,
    workspace: &mut Workspace,
    responses: &Sender<Event>,
    session: &str,
    name: &str,
    args: &Map<String, Value>,
) -> ResultOf<Value> {
    let spec = schema(name).ok_or("unsupported_op")?;
    if args.keys().any(|key| spec["properties"].get(key).is_none()) {
        return Err("invalid_request");
    }
    if !resume.has_session(session) {
        return Err("session_closed");
    }
    if name == "list_routines" {
        let view = local.service(
            path,
            resume,
            0,
            "routines",
            &json!({"action":"list"}),
            workspace,
            responses,
        )?;
        return routine_list(&view);
    }
    let catalog = catalog::catalog(path)?;
    let caller = items(&catalog["sessions"])
        .iter()
        .find(|row| row["id"] == session)
        .ok_or("session_closed")?;
    let project = caller["projectPath"].as_str().unwrap_or("");
    let mut tasks =
        |data: Value| local.service(path, resume, 0, "tasks", &data, workspace, responses);
    if name == "get_task" {
        let task_id = id(args.get("task_id").ok_or("invalid_request")?)?;
        let view = tasks(json!({"action":"get","taskId":task_id}))?;
        if !visible(&view["task"], session, project) {
            return Err("not_found");
        }
        return Ok(json!({"task":task_data(&view["task"])}));
    }
    let status = args.get("status").map(id).transpose()?.unwrap_or("all");
    if !STATUSES.contains(&status) {
        return Err("invalid_request");
    }
    let workflow = args.get("workflow_id").map(id).transpose()?;
    let archived = args
        .get("include_archived")
        .map(|b| b.as_bool().ok_or("invalid_request"))
        .transpose()?
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .map(|n| {
            n.as_u64()
                .filter(|n| (1..=100).contains(n))
                .ok_or("invalid_request")
        })
        .transpose()?
        .unwrap_or(30) as usize;
    let list = tasks(json!({"action":"list"}))?;
    let mut counts = json!({"total":0,"running":0,"queued":0,"done":0,"dropped":0,"cancelled":0});
    let mut shown = Vec::new();
    for row in list["tasks"].as_array().ok_or("request_failed")? {
        if !visible(row, session, project)
            || (!archived && row["archived"] == true)
            || workflow.is_some_and(|w| row["workflowId"] != w)
        {
            continue;
        }
        let state = row["status"].as_str().ok_or("request_failed")?;
        // A blocked queue and a review both appear as needs_you in a summary.
        let data = if state == "running" && row["needsYou"] == true {
            let detail = tasks(json!({"action":"get","taskId":row["id"]}))?;
            task_data(&detail["task"])
        } else {
            task_data(row)
        };
        let queued = data["queued"] == true;
        for key in ["total", state]
            .into_iter()
            .chain(queued.then_some("queued"))
        {
            counts[key] = json!(counts[key].as_u64().ok_or("request_failed")? + 1);
        }
        if shown.len() < limit
            && (status == "all" || state == status || (status == "queued" && queued))
        {
            shown.push(data);
        }
    }
    Ok(json!({"tasks":shown,"counts":counts}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automation_grants_bound_reads_and_hide_bot_prompts_and_run_output() {
        let task = json!({"projectPath":"elsewhere","fromSessionId":"creator","status":"running",
            "rounds":[{"state":"queued","stepId":"build"}],"waiting":[{"stepId":"build"},{"stepId":"check"}]});
        assert!(!visible(&task, "other", "project"));
        assert!(visible(&task, "creator", "project"));
        assert!(visible(&task, "other", "elsewhere"));
        assert_eq!(task_data(&task)["queued_steps"], json!(["build", "check"]));
        let result = routine_list(&json!({"routines":[
            {"id":"bot-bound","botId":"private"},
            {"id":"normal","prompt":"private","lastRun":{"status":"failed","output":"private"}}
        ]}))
        .unwrap();
        assert_eq!(items(&result["routines"]).len(), 1);
        assert!(!result.to_string().contains("private"));
        assert_eq!(result["routines"][0]["lastRun"]["status"], "failed");
        for name in [
            "create_routine",
            "update_routine",
            "delete_routine",
            "run_routine",
        ] {
            assert!(schema(name).is_none());
        }
    }
}
