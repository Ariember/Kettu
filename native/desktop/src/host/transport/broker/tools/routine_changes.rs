//! The asking tools never share the unattended routine grant.
use super::*;

pub(super) fn schema(name: &str) -> Option<Value> {
    let id = json!({"type":"string","minLength":1,"maxLength":128,"description":"Exact routine ID from list_routines"});
    let (properties, required) = match name {
        "delete_routine" | "run_routine" => (json!({"routine":id}), vec!["routine"]),
        "create_routine" | "update_routine" => {
            let mut props = json!({
                "name":{"type":"string","minLength":1,"maxLength":120},
                "prompt":{"type":"string","minLength":1,"maxLength":2800},
                "schedule":{"type":"object","required":["kind"],"additionalProperties":false,"properties":{
                    "kind":{"type":"string","enum":["once","weekly","every","cron"]},
                    "at":{"type":"string","description":"Local YYYY-MM-DDTHH:mm"},
                    "time":{"type":"string","description":"Local HH:mm"},
                    "days":{"type":"array","items":{"type":"integer","minimum":0,"maximum":6},"minItems":1,"maxItems":7},
                    "minutes":{"type":"integer","minimum":5,"maximum":720},
                    "expression":{"type":"string","maxLength":256}
                }},
                "timeLimitMinutes":{"type":"integer","minimum":1},
                "reportPolicy":{"type":"string","enum":["always","on_error","never"]},
                "allowSubsessions":{"type":"boolean"},
                "scope":{"type":"string","enum":["read","commands"]},
                "permissionMode":{"type":"string","enum":["ask","accept-edits","auto","full-access"]}
            });
            if name == "create_routine" {
                props["agent"] = json!({"type":"string","minLength":1});
                (props, vec!["prompt", "schedule"])
            } else {
                props["routine"] = id;
                props["enabled"] = json!({"type":"boolean"});
                (props, vec!["routine"])
            }
        }
        _ => return None,
    };
    Some(
        json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
    )
}

fn target(view: &Value, project: &str, id: &Value) -> ResultOf<Value> {
    let row = view["routines"]
        .as_array()
        .ok_or("request_failed")?
        .iter()
        .find(|r| r["id"] == *id)
        .ok_or("not_found")?;
    if row["projectPath"] != project
        || !row["botId"].is_null()
        || !row["allowSubsessions"].is_boolean()
        || row["readRootsCount"] != 0
        || !row["activeRun"].is_null()
        || row["optionsCount"] != 0
    {
        return Err("operation_restricted");
    }
    Ok(
        json!({"id":id,"name":row["name"],"agent":row["agentId"],"project":project,
        "allowSubsessions":row["allowSubsessions"],"revision":row["updatedAt"],"prompt":row["prompt"],"scope":row["scope"],
        "permissionMode":row["permissionMode"],"schedule":row["schedule"],"enabled":row["enabled"],
        "sessions":row["sessions"],"timeLimitMinutes":row["timeLimitMinutes"],"reportPolicy":row["reportPolicy"]}),
    )
}

fn command(
    tool: &str,
    mut fields: Value,
    agent: &str,
    project: &str,
    prior: &Value,
    now: i64,
) -> ResultOf<Value> {
    let id = fields
        .as_object_mut()
        .ok_or("invalid_request")?
        .remove("routine");
    if let Some(id) = &id {
        if prior["id"] != *id || prior["project"] != project {
            return Err("conflict");
        }
        if matches!(tool, "delete_routine" | "run_routine") {
            return Ok(
                json!({"action":if tool=="delete_routine" {"delete"} else {"runNow"},"routineId":id,"confirmed":true}),
            );
        }
    }
    if fields["scope"].is_string() {
        if !fields["permissionMode"].is_null() || !prior["permissionMode"].is_null() {
            return Err("invalid_request");
        }
        fields["scope"] = json!({"level":fields["scope"],"web":false});
    }
    if fields["schedule"]["kind"] == "every" {
        fields["schedule"]["from"] = json!(now);
    }
    match (tool, id) {
        ("create_routine", None) => {
            let selected = fields
                .as_object_mut()
                .unwrap()
                .remove("agent")
                .unwrap_or_else(|| json!(agent));
            if fields["scope"].is_null() {
                fields["scope"] = json!({"level":"read","web":false});
            }
            if fields["permissionMode"].is_null() && selected != "codex" {
                return Err("operation_restricted");
            }
            fields["agentId"] = selected;
            fields["projectPath"] = json!(project);
            fields["keptRunSessions"] = json!(100);
            if fields["timeLimitMinutes"].is_null() {
                fields["timeLimitMinutes"] = json!(60);
            }
            Ok(json!({"action":"create","draft":fields}))
        }
        ("update_routine", Some(id)) if fields.as_object().is_some_and(|o| !o.is_empty()) => {
            Ok(json!({"action":"update","routineId":id,"changes":fields}))
        }
        _ => Err("invalid_request"),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    local: &mut Local,
    path: &Path,
    resume: &mut Resume,
    workspace: &mut Workspace,
    responses: &Sender<Event>,
    generation: u64,
    cancel: CancelToken,
    session: &str,
    agent: &str,
    project: &str,
    name: &str,
    args: Value,
) -> ResultOf<Deferred> {
    let title = match name {
        "create_routine" => "Create a scheduled routine",
        "update_routine" => "Change a scheduled routine",
        "delete_routine" => "Delete this routine and its run sessions",
        "run_routine" => "Run this routine now",
        _ => return Err("invalid_request"),
    };
    let original = if args["routine"].is_string() {
        let view = local.service(
            path,
            resume,
            0,
            "routines",
            &json!({"action":"list"}),
            workspace,
            responses,
        )?;
        target(&view, project, &args["routine"])?
    } else {
        Value::Null
    };
    let action = command(name, args, agent, project, &original, now_ms())?;
    let detail = serde_json::to_string_pretty(&json!({"current":original,"request":action}))
        .map_err(|_| "invalid_request")?;
    if detail
        .chars()
        .any(|c| matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        || kettu_host_core::desktop::runtime::builtin::redact_tool_text(&detail) != detail
    {
        return Err("operation_restricted");
    }
    let (session, agent, project, name) = (
        session.to_owned(),
        agent.to_owned(),
        project.to_owned(),
        name.to_owned(),
    );
    let pending = local.turns.ask_action(
        generation,
        title.into(),
        detail,
        resume,
        responses,
        cancel.clone(),
        Box::new(move |local, path, resume, workspace, responses| {
            let (current, caller, job, _) =
                local.turns.grant(generation).ok_or("session_closed")?;
            if job
                || current != session
                || caller != agent
                || workspace.directory.tool_scope(&session, resume)?.project != project
                || settings::load_settings(path, local.system_zh, local.launch_zh)?.0 != local.raw
                || !market::native_tools(path, &local.raw, &agent)?
                    .is_some_and(|tools| tools.iter().any(|t| t["name"] == name))
            {
                return Err("operation_restricted");
            }
            if !original.is_null() {
                let view = local.service(
                    path,
                    resume,
                    0,
                    "routines",
                    &json!({"action":"list"}),
                    workspace,
                    responses,
                )?;
                if target(&view, &project, &original["id"])? != original {
                    return Err("conflict");
                }
            }
            let reply =
                local.service(path, resume, 0, "routines", &action, workspace, responses)?;
            let id = if original.is_null() {
                &reply["routine"]["id"]
            } else {
                &original["id"]
            };
            Ok(json!({"confirmed":true,"routine":id,"action":reply["action"]}))
        }),
    )?;
    Ok(Box::new(move || result(await_action(pending, &cancel))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routine_approval_fixes_the_project_schedule_and_exact_target() {
        let args = json!({"prompt":"Inspect","schedule":{"kind":"every","minutes":15}});
        let validated = checked_args("create_routine", args.as_object().unwrap()).unwrap();
        let draft = command(
            "create_routine",
            validated,
            "codex",
            "repo",
            &Value::Null,
            100,
        )
        .unwrap();
        assert_eq!(draft["draft"]["schedule"]["from"], 100);
        assert_eq!(draft["draft"]["scope"], json!({"level":"read","web":false}));
        assert_eq!(draft["draft"]["projectPath"], "repo");
        let forged = json!({"routine":"other","confirmed":true});
        assert!(checked_args("delete_routine", forged.as_object().unwrap()).is_err());
        let view = json!({"routines":[{"id":"r","projectPath":"repo","allowSubsessions":false,"readRootsCount":0,"optionsCount":0,"prompt":"Inspect","updatedAt":10}]});
        let prior = target(&view, "repo", &json!("r")).unwrap();
        assert!(target(&view, "other", &json!("r")).is_err());
        assert_eq!(
            command(
                "run_routine",
                json!({"routine":"other"}),
                "codex",
                "repo",
                &prior,
                123
            ),
            Err("conflict")
        );
        let mut changed = view;
        changed["routines"][0]["updatedAt"] = json!(11);
        assert_ne!(prior, target(&changed, "repo", &json!("r")).unwrap());
    }
}
