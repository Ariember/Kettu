//! Verified remote host dispatch for `/cli/agents` requests.
//! All network RPCs run off the broker thread on a generation-pinned `HubRequestChannel`.

use super::*;
use kettu_host_core::desktop::ssh::workspace::HostPlatform;
use std::collections::HashSet;

pub(super) struct RemoteTarget {
    pub host_id: String,
    pub host_name: String,
    pub destination: remote::Destination,
}

pub(super) struct RemoteJob {
    pub target: RemoteTarget,
    pub request: ParsedRequest,
    pub owned_sessions: HashSet<String>,
}

pub(super) struct RemoteWaitJob {
    pub target: RemoteTarget,
    pub session_id: String,
    pub target_turn: Option<u64>,
    pub deadline_ms: i64,
}

pub(super) struct RemoteOutcome {
    pub status: u16,
    pub body: Value,
    pub register_owned: Option<(String, String)>,
}

pub(super) fn is_local_host_ref(host: Option<&str>) -> bool {
    let Some(raw) = host else {
        return true;
    };
    let norm = raw.trim().to_ascii_lowercase();
    norm.is_empty() || matches!(norm.as_str(), "local" | "self" | "this")
}

pub(super) fn resolve_remote_host(
    local: &mut Local,
    host_ref: &str,
) -> Result<RemoteTarget, CliError> {
    let Some(hosts) = local.hosts.as_mut() else {
        return Err(CliError::not_found(format!(
            "Remote host \"{host_ref}\" is not available on this host."
        )));
    };
    let targets = hosts
        .tool_targets()
        .map_err(|_| CliError::unavailable("Remote hosts are currently unavailable."))?;
    let wanted = host_ref.trim();
    let matched = targets
        .iter()
        .find(|row| row["host_id"].as_str() == Some(wanted))
        .or_else(|| {
            targets.iter().find(|row| {
                row["name"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
            })
        })
        .ok_or_else(|| CliError::not_found(format!("Remote host \"{host_ref}\" was not found.")))?;
    let host_id = matched["host_id"]
        .as_str()
        .ok_or_else(|| CliError::not_found(format!("Remote host \"{host_ref}\" was not found.")))?
        .to_owned();
    let host_name = matched["name"].as_str().unwrap_or(&host_id).to_owned();
    if matched["online"] != Value::Bool(true) {
        return Err(CliError::unavailable(format!(
            "Host \"{host_name}\" ({host_id}) is currently offline."
        )));
    }
    let destination = hosts.destination(&host_id).map_err(|code| match code {
        "not_found" => CliError::not_found(format!("Remote host \"{host_ref}\" was not found.")),
        "conflict" => CliError::unavailable(format!(
            "Host \"{host_name}\" ({host_id}) connection changed; retry the request."
        )),
        _ => CliError::unavailable(format!(
            "Host \"{host_name}\" ({host_id}) is currently unavailable."
        )),
    })?;
    Ok(RemoteTarget {
        host_id,
        host_name,
        destination,
    })
}

fn same_remote_path(platform: HostPlatform, a: &str, b: &str) -> bool {
    let norm = |p: &str| {
        let trimmed = p.trim_end_matches(['/', '\\']);
        let body = if trimmed.is_empty() { p } else { trimmed };
        if platform.is_windows() {
            body.replace('\\', "/").to_ascii_lowercase()
        } else {
            body.to_owned()
        }
    };
    norm(a) == norm(b)
}

fn rpc_json(target: &RemoteTarget, method: &str, params: Value) -> Result<Value, CliError> {
    let dest = &target.destination;
    if !dest.channel.is_active()
        || dest.channel.generation() != dest.generation
        || dest.channel.host_id() != dest.host
    {
        return Err(CliError::unavailable(format!(
            "Host \"{}\" ({}) went offline.",
            target.host_name, target.host_id
        )));
    }
    let response = dest
        .channel
        .request_json(method, params, None)
        .map_err(|err| map_hub_err(err.code(), &target.host_name, &target.host_id))?;
    if !dest.channel.is_active() || dest.channel.generation() != dest.generation {
        return Err(CliError::unavailable(format!(
            "Host \"{}\" ({}) connection changed during request.",
            target.host_name, target.host_id
        )));
    }
    Ok(response)
}

fn map_hub_err(code: &str, host_name: &str, host_id: &str) -> CliError {
    match code {
        "not_found" => CliError::not_found(format!("Resource was not found on \"{host_name}\".")),
        "invalid_request" | "invalid_params" => {
            CliError::invalid(format!("Invalid request rejected by \"{host_name}\"."))
        }
        "operation_restricted" | "restricted" | "permission_denied" => {
            CliError::not_allowed(format!("Operation is not allowed on \"{host_name}\"."))
        }
        "session_busy" | "busy" | "conflict" => {
            CliError::busy(format!("Session on \"{host_name}\" is busy."))
        }
        _ => CliError::unavailable(format!(
            "Host \"{host_name}\" ({host_id}) failed the request ({code})."
        )),
    }
}

fn require_remote_owned(owned: &HashSet<String>, id: &str) -> Result<(), CliError> {
    if !owned.contains(id) {
        return Err(CliError::not_allowed(
            "CLI can only access remote sessions created by `kettu agents run`, not existing user or external MCP sessions.",
        ));
    }
    Ok(())
}

fn resolve_remote_project(target: &RemoteTarget, requested: &str) -> Result<String, CliError> {
    let raw = rpc_json(target, "projects.list", Value::Null)?;
    let rows = raw
        .as_array()
        .ok_or_else(|| CliError::internal("Remote host returned invalid project list."))?;
    let wanted = requested.trim();
    for row in rows {
        if row["missing"] == true || !row["archivedAt"].is_null() {
            continue;
        }
        if let Some(path) = row["path"].as_str()
            && same_remote_path(target.destination.platform, path, wanted)
        {
            return Ok(path.to_owned());
        }
    }
    let name_matches: Vec<&str> = rows
        .iter()
        .filter(|row| row["missing"] != true && row["archivedAt"].is_null())
        .filter_map(|row| {
            let path = row["path"].as_str()?;
            let name = row["name"].as_str().unwrap_or(path);
            name.eq_ignore_ascii_case(wanted).then_some(path)
        })
        .collect();
    match name_matches.len() {
        1 => Ok(name_matches[0].to_owned()),
        0 => Err(CliError::not_found(format!(
            "Project \"{requested}\" was not found on \"{}\".",
            target.host_name
        ))),
        _ => Err(CliError::invalid(format!(
            "Project name \"{requested}\" matched multiple projects on \"{}\"; pass the full path.",
            target.host_name
        ))),
    }
}

fn parse_named_value(val: &Value) -> Value {
    if let Some(obj) = val.as_object()
        && let (Some(id), Some(name)) = (
            obj.get("id").and_then(Value::as_str),
            obj.get("name").and_then(Value::as_str),
        )
    {
        return json!({ "id": id, "name": name });
    }
    Value::Null
}

pub(super) fn execute(job: RemoteJob) -> RemoteOutcome {
    let mut register_owned = None;
    let result = match job.request {
        ParsedRequest::List { agent, .. } => remote_list(&job.target, agent.as_deref()),
        ParsedRequest::Sessions {
            project,
            query,
            archived,
            limit,
            ..
        } => remote_sessions(
            &job.target,
            &job.owned_sessions,
            project.as_deref(),
            query.as_deref(),
            archived,
            limit,
        ),
        ParsedRequest::Show { id, .. } => remote_show(&job.target, &job.owned_sessions, &id),
        ParsedRequest::History {
            id, before, limit, ..
        } => remote_history(&job.target, &job.owned_sessions, &id, before, limit),
        ParsedRequest::Run {
            project,
            agent,
            prompt,
            model,
            effort,
            mode,
            title,
            ..
        } => remote_run(
            &job.target,
            &project,
            &agent,
            &prompt,
            model.as_deref(),
            effort.as_deref(),
            mode.as_deref(),
            title.as_deref(),
        )
        .map(|(data, created_id)| {
            register_owned = Some((job.target.host_id.clone(), created_id));
            data
        }),
        ParsedRequest::Send {
            id, prompt, now, ..
        } => remote_send(&job.target, &job.owned_sessions, &id, &prompt, now),
        ParsedRequest::Status | ParsedRequest::Wait { .. } => {
            Err(CliError::internal("Unexpected remote action dispatch."))
        }
    };
    match result {
        Ok(data) => RemoteOutcome {
            status: 200,
            body: json!({ "ok": true, "data": data }),
            register_owned,
        },
        Err(err) => {
            let (status, body) = err.into_response();
            RemoteOutcome {
                status,
                body,
                register_owned: None,
            }
        }
    }
}

fn remote_list(target: &RemoteTarget, filter_agent: Option<&str>) -> Result<Value, CliError> {
    let raw = rpc_json(target, "agents.list", Value::Null)?;
    let rows = raw
        .as_array()
        .ok_or_else(|| CliError::internal("Remote host returned invalid agents list."))?;
    let mut agents = Vec::new();
    for row in rows {
        let Some(id) = row["id"].as_str() else {
            continue;
        };
        if let Some(only) = filter_agent
            && id != only
        {
            continue;
        }
        let harness = modes::harness_of(id);
        let name = row["name"].as_str().unwrap_or(id);
        let status = map_remote_agent_status(row);
        let modes_arr: Vec<Value> = row["modes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let mid = m["id"].as_str()?;
                if !modes::is_mode_listed_for_cli(id, mid) {
                    return None;
                }
                Some(json!({
                    "id": mid,
                    "name": m["name"].as_str().unwrap_or(mid),
                    "description": m["description"].as_str().unwrap_or(""),
                }))
            })
            .collect();
        let models = row["models"].as_array().map(|arr| {
            Value::Array(
                arr.iter()
                    .filter_map(|m| {
                        let mid = m["id"].as_str()?;
                        let mut entry = json!({
                            "id": mid,
                            "name": m["name"].as_str().unwrap_or(mid),
                        });
                        if let Some(efforts) = m["efforts"].as_array() {
                            entry["efforts"] = Value::Array(
                                efforts.iter().filter(|e| e.is_string()).cloned().collect(),
                            );
                        }
                        Some(entry)
                    })
                    .collect(),
            )
        });
        let efforts = row["efforts"]
            .as_array()
            .map(|arr| Value::Array(arr.iter().filter(|e| e.is_string()).cloned().collect()));
        agents.push(json!({
            "id": id,
            "name": name,
            "harness": harness,
            "status": status,
            "modes": modes_arr,
            "models": models.unwrap_or(Value::Null),
            "efforts": efforts.unwrap_or(Value::Null),
        }));
    }
    if let Some(only) = filter_agent
        && agents.is_empty()
    {
        return Err(CliError::not_found(format!(
            "No agent {only} can be started on \"{}\".",
            target.host_name
        )));
    }
    Ok(json!({
        "hostId": target.host_id,
        "hostName": target.host_name,
        "agents": agents,
        "roles": [],
    }))
}

fn map_remote_agent_status(row: &Value) -> &'static str {
    match row["state"].as_str().or_else(|| row["status"].as_str()) {
        Some("ready" | "available" | "unchecked") => "ready",
        Some("needs_sign_in") => "needs_sign_in",
        Some("installing") => "installing",
        Some("missing" | "not_installed") => "not_installed",
        _ => "failed",
    }
}

fn remote_sessions(
    target: &RemoteTarget,
    owned: &HashSet<String>,
    project: Option<&str>,
    query: Option<&str>,
    include_archived: bool,
    limit: usize,
) -> Result<Value, CliError> {
    let resolved_project = match project {
        Some(p) if p != "*" && !p.eq_ignore_ascii_case("all") => {
            Some(resolve_remote_project(target, p)?)
        }
        _ => None,
    };
    let params = match &resolved_project {
        Some(path) => json!({ "projectPath": path }),
        None => json!({}),
    };
    let raw = rpc_json(target, "sessions.list", params)?;
    let rows = raw
        .as_array()
        .ok_or_else(|| CliError::internal("Remote host returned invalid session list."))?;
    let needle = query.unwrap_or("").to_lowercase();
    let mut matched: Vec<(i64, Value)> = Vec::new();
    for row in rows {
        let Some(id) = row["id"].as_str() else {
            continue;
        };
        if row["origin"].as_str() == Some("subagent") || !owned.contains(id) {
            continue;
        }
        let archived = !row["archivedAt"].is_null();
        if archived && !include_archived {
            continue;
        }
        let title = row["title"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Untitled session");
        if !needle.is_empty() && !title.to_lowercase().contains(&needle) {
            continue;
        }
        let session_status = row["status"].as_str().unwrap_or("ready");
        let updated_ms = row["updatedAt"].as_i64().unwrap_or(0);
        let created_ms = row["createdAt"].as_i64().unwrap_or(updated_ms);
        let mut entry = json!({
            "id": id,
            "title": title,
            "agent": row["agentId"].as_str().unwrap_or(""),
            "status": tool_status_str(session_status),
            "sessionStatus": session_status,
            "archived": archived,
            "projectPath": row["projectPath"].as_str().unwrap_or(""),
            "updatedAt": store::iso_utc(updated_ms),
            "createdAt": store::iso_utc(created_ms),
            "permissionCount": row["permissionCount"].as_u64().unwrap_or(0),
            "hostId": target.host_id,
            "hostName": target.host_name,
        });
        if let Some(err) = row["error"].as_str().filter(|s| !s.is_empty()) {
            entry["error"] = json!(err);
        }
        matched.push((updated_ms, entry));
    }
    matched.sort_by(|a, b| b.0.cmp(&a.0));
    let sessions: Vec<Value> = matched.into_iter().take(limit).map(|(_, v)| v).collect();
    Ok(json!({
        "hostId": target.host_id,
        "hostName": target.host_name,
        "sessions": sessions,
    }))
}

fn remote_show(
    target: &RemoteTarget,
    owned: &HashSet<String>,
    id: &str,
) -> Result<Value, CliError> {
    require_remote_owned(owned, id)?;
    let inspected = rpc_json(target, "sessions.toolInspect", json!({ "sessionId": id }))?;
    let history = rpc_json(target, "sessions.toolHistory", json!({ "sessionId": id }))
        .ok()
        .and_then(|v| v["turns"].as_array().map(Vec::len))
        .unwrap_or(0);
    let s = &inspected["summary"];
    let session_status = s["status"].as_str().unwrap_or("ready");
    let updated_ms = s["updatedAt"].as_i64().unwrap_or(0);
    Ok(json!({
        "id": s["id"].as_str().unwrap_or(id),
        "title": s["title"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or("Untitled session"),
        "agent": s["agentId"].as_str().unwrap_or(""),
        "status": tool_status_str(session_status),
        "sessionStatus": session_status,
        "archived": !s["archivedAt"].is_null(),
        "held": inspected["held"] == Value::Bool(true),
        "permissionCount": s["permissionCount"].as_u64().unwrap_or(0),
        "projectPath": s["projectPath"].as_str().unwrap_or(""),
        "mode": parse_named_value(&inspected["mode"]),
        "model": parse_named_value(&inspected["choices"]["model"]),
        "effort": parse_named_value(&inspected["choices"]["effort"]),
        "totalTurns": history,
        "reply": inspected["lastReply"].as_str().map(Value::from).unwrap_or(Value::Null),
        "error": s["error"].as_str().map(Value::from).unwrap_or(Value::Null),
        "updatedAt": store::iso_utc(updated_ms),
        "hostId": target.host_id,
        "hostName": target.host_name,
    }))
}

fn remote_history(
    target: &RemoteTarget,
    owned: &HashSet<String>,
    id: &str,
    before: Option<u64>,
    limit: usize,
) -> Result<Value, CliError> {
    require_remote_owned(owned, id)?;
    let raw = rpc_json(target, "sessions.toolHistory", json!({ "sessionId": id }))?;
    let all = raw["turns"]
        .as_array()
        .ok_or_else(|| CliError::internal("Remote host returned invalid turn history."))?;
    let total_turns = all.len();
    let bounded: Vec<&Value> = all
        .iter()
        .filter(|turn| before.is_none_or(|b| turn["number"].as_u64().is_some_and(|n| n < b)))
        .collect();
    let start = bounded.len().saturating_sub(limit);
    let turns: Vec<Value> = bounded[start..]
        .iter()
        .map(|turn| {
            json!({
                "number": turn["number"].as_u64().unwrap_or(0),
                "agent": turn["agentName"].as_str().unwrap_or(""),
                "text": turn["text"].as_str().unwrap_or(""),
            })
        })
        .collect();
    let first = turns.first().and_then(|t| t["number"].as_u64());
    let more_before = first.filter(|&n| n > 1);
    Ok(json!({
        "id": id,
        "totalTurns": total_turns,
        "moreBefore": more_before,
        "turns": turns,
        "hostId": target.host_id,
        "hostName": target.host_name,
    }))
}

fn remote_options(
    agent: &str,
    mode: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<(&'static str, Value), CliError> {
    let harness = modes::harness_of(agent);
    let mut options = json!({});
    let mut ceiling = "ask";
    if let Some(raw) = mode {
        let checked = modes::check_requested_cli_mode(agent, raw)?;
        // sessions.create uses a workflow tier for the ceiling and a harness id
        // for the requested mode. Never put the mode id in permissionMode.
        ceiling = match modes::mode_rank(harness, &checked) {
            Some(2) => "accept-edits",
            Some(3) => "auto",
            Some(1) | None => "ask",
            _ => return Err(CliError::not_allowed("Invalid remote permission level.")),
        };
        options["mode"] = json!(checked);
    }
    if let Some(model) = model {
        options["model"] = json!(model);
    }
    if let Some(effort) = effort {
        let key = match harness {
            "codex" => "reasoning_effort",
            "claude-code" | "deepseek" => "effort",
            _ => "thought_level",
        };
        options[key] = json!(effort);
    }
    Ok((ceiling, options))
}

#[cfg(test)]
mod remote_options_tests {
    use super::*;

    #[test]
    fn separates_workflow_ceiling_from_harness_mode_and_config() {
        let (tier, options) = remote_options(
            "codex",
            Some("workspace-write"),
            Some("test-model"),
            Some("high"),
        )
        .ok()
        .unwrap();
        assert_eq!(tier, "accept-edits");
        assert_eq!(
            options,
            json!({
                "mode": "workspace-write", "model": "test-model", "reasoning_effort": "high"
            })
        );
        assert_eq!(
            remote_options("codex", None, None, None).ok(),
            Some(("ask", json!({})))
        );
        assert!(remote_options("codex", Some("agent-full-access"), None, None).is_err());
    }
}

#[allow(clippy::too_many_arguments)]
fn remote_run(
    target: &RemoteTarget,
    project: &str,
    agent: &str,
    prompt: &str,
    model: Option<&str>,
    effort: Option<&str>,
    mode: Option<&str>,
    title: Option<&str>,
) -> Result<(Value, String), CliError> {
    let (permission_mode, options) = remote_options(agent, mode, model, effort)?;
    let project_path = resolve_remote_project(target, project)?;
    let request_id = store::new_uuid_v4()
        .map_err(|_| CliError::internal("Could not generate remote request id."))?;
    let mut params = json!({
        "requestId": request_id,
        "agentId": agent,
        "projectPath": project_path,
        "permissionMode": permission_mode,
        "options": options,
        "prompt": [{ "type": "text", "text": prompt }],
        "from": {
            "hostId": target.destination.device,
            "sessionId": CLI_AGENTS_STARTER,
            "title": CLI_AGENTS_DEFAULT_LABEL,
            "report": false
        },
        "remoteStartedBy": {
            "hostId": target.destination.device,
            "sessionId": CLI_AGENTS_STARTER
        }
    });
    if let Some(t) = title {
        params["title"] = json!(t);
    }
    let created = rpc_json(target, "sessions.create", params)?;
    let session_id = created["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CliError::internal("Started session returned no session id."))?
        .to_owned();
    let session_status = created["status"].as_str().unwrap_or("running");
    let data = json!({
        "id": session_id,
        "turn": 1,
        "title": created["title"].as_str().or(title).unwrap_or("Untitled session"),
        "agent": created["agentId"].as_str().unwrap_or(agent),
        "status": tool_status_str(session_status),
        "sessionStatus": session_status,
        "projectPath": created["projectPath"].as_str().unwrap_or(&project_path),
        "mode": options["mode"].as_str().map(|m| json!({ "id": m, "name": m })),
        "model": model.map(|m| json!({ "id": m, "name": m })),
        "effort": effort.map(|e| json!({ "id": e, "name": e })),
        "held": false,
        "modeLowered": false,
        "hostId": target.host_id,
        "hostName": target.host_name,
    });
    Ok((data, session_id))
}

fn remote_send(
    target: &RemoteTarget,
    owned: &HashSet<String>,
    id: &str,
    prompt: &str,
    now: bool,
) -> Result<Value, CliError> {
    require_remote_owned(owned, id)?;
    let before_turns = rpc_json(target, "sessions.toolHistory", json!({ "sessionId": id }))
        .ok()
        .and_then(|v| v["turns"].as_array().map(Vec::len))
        .unwrap_or(0) as u64;
    let request_id = store::new_uuid_v4()
        .map_err(|_| CliError::internal("Could not generate remote request id."))?;
    let mut params = json!({
        "sessionId": id,
        "text": prompt,
        "requestId": request_id,
        "from": {
            "sessionId": CLI_AGENTS_STARTER,
            "hostId": target.destination.device,
            "title": CLI_AGENTS_DEFAULT_LABEL,
            "report": false
        }
    });
    if now {
        params["now"] = json!(true);
    }
    let sent = rpc_json(target, "sessions.toolSend", params)?;
    let delivered = match sent["delivered"].as_str() {
        Some(v @ ("sent" | "queued" | "steered" | "interrupted")) => v,
        _ => "sent",
    };
    let turn = if delivered == "steered" {
        before_turns.max(1)
    } else {
        before_turns + 1
    };
    let mut data = json!({
        "id": id,
        "delivered": delivered,
        "turn": turn,
        "hostId": target.host_id,
        "hostName": target.host_name,
    });
    if let Some(reason) = sent["reason"].as_str().filter(|s| !s.is_empty()) {
        data["reason"] = json!(reason);
    }
    Ok(data)
}

pub(super) fn inspect_remote_wait(job: &RemoteWaitJob) -> Result<WaitEval, CliError> {
    let inspected = match rpc_json(
        &job.target,
        "sessions.toolInspect",
        json!({ "sessionId": job.session_id }),
    ) {
        Ok(val) => val,
        Err(err) if err.code == "not_found" => {
            return Ok(WaitEval::Done(json!({
                "id": job.session_id,
                "status": "error",
                "sessionStatus": Value::Null,
                "turn": job.target_turn,
                "totalTurns": 0,
                "permissionCount": 0,
                "held": false,
                "reply": Value::Null,
                "error": format!("Session \"{}\" was removed or not found.", job.session_id),
                "updatedAt": store::iso_utc(now_ms()),
                "hostId": job.target.host_id,
                "hostName": job.target.host_name,
            })));
        }
        Err(err) => return Err(err),
    };
    let turns = rpc_json(
        &job.target,
        "sessions.toolHistory",
        json!({ "sessionId": job.session_id }),
    )
    .ok()
    .and_then(|v| v["turns"].as_array().cloned())
    .unwrap_or_default();
    let total_turns = turns.len() as u64;
    let s = &inspected["summary"];
    let session_status = s["status"].as_str().unwrap_or("ready");
    let held = inspected["held"] == Value::Bool(true);
    let permission_count = s["permissionCount"].as_u64().unwrap_or(0) as usize;
    let awaiting_permission = session_status == "awaiting_permission" || permission_count > 0;
    let is_working = is_working_status(session_status);
    let is_error =
        is_error_status(session_status) || s["worktree"]["state"].as_str() == Some("gone");
    let error_text = s["error"].as_str().map(str::to_owned).or_else(|| {
        (session_status == "auth_required").then(|| "Agent authentication required.".to_owned())
    });
    let updated_at = store::iso_utc(s["updatedAt"].as_i64().unwrap_or_else(now_ms));

    let reply_for = |turn_num: Option<u64>| -> Option<String> {
        if let Some(num) = turn_num
            && num < total_turns
            && let Some(found) = turns.iter().find(|t| t["number"].as_u64() == Some(num))
            && let Some(text) = found["text"].as_str()
        {
            return Some(text.to_owned());
        }
        inspected["lastReply"].as_str().map(str::to_owned)
    };

    Ok(decide_wait_outcome(WaitDecisionInput {
        id: &job.session_id,
        session_status,
        target_turn: job.target_turn,
        total_turns,
        held,
        permission_count,
        awaiting_permission,
        is_working,
        is_error,
        pending_count: 0,
        error_text,
        updated_at,
        host_id: Some(&job.target.host_id),
        host_name: Some(&job.target.host_name),
        reply_for: &reply_for,
    }))
}
