//! A menu version belongs to a single open row and session epoch. Mutations
//! consume it before launch so a lost acknowledgement cannot replay a turn.
use super::*;
use kettu_host_core::desktop::management::turn::Writer;
mod cross;

#[derive(Default)]
pub(super) struct State {
    version: u32,
    rows: HashMap<usize, Snapshot>,
}

struct Snapshot {
    version: u32,
    epoch: Value,
    info: Value,
    targets: HashMap<String, String>,
    hosts: Vec<Value>,
    probes: HashMap<String, (u64, Value)>,
    branches: Value,
}

fn opaque(value: &Value) -> ResultOf<&str> {
    value
        .as_str()
        .filter(|s| {
            !s.trim().is_empty()
                && s.encode_utf16().count() <= 256
                && !s.chars().any(char::is_control)
        })
        .ok_or("invalid_request")
}

fn validate(data: &Value) -> ResultOf<&str> {
    let action = data["action"].as_str().ok_or("invalid_request")?;
    let keys: &[&str] = match action {
        "inspect" | "branches" => &[],
        "crossHostTarget" => &["hostId"],
        "switchAgent" => &["version", "confirmed", "agentId", "text", "summarize"],
        "delegate" => &["version", "confirmed", "agentId", "text"],
        "switchBranch" => &["version", "confirmed", "branchId"],
        "crossHostDelegate" => &[
            "version",
            "confirmed",
            "targetHostId",
            "targetAgentId",
            "targetProjectPath",
            "taskText",
            "includeContext",
            "contextText",
            "mode",
            "worktree",
        ],
        _ => return Err("invalid_request"),
    };
    if data
        .as_object()
        .ok_or("invalid_request")?
        .keys()
        .any(|k| k != "action" && !keys.contains(&k.as_str()))
    {
        return Err("unexpected_field");
    }
    if action == "crossHostTarget" {
        opaque(&data["hostId"])?;
    }
    if !keys.contains(&"confirmed") {
        return Ok(action);
    }
    if data["confirmed"] != true {
        return Err("operation_restricted");
    }
    if data["version"]
        .as_u64()
        .is_none_or(|n| n == 0 || n > u32::MAX as u64)
    {
        return Err("invalid_request");
    }
    if action == "switchBranch" {
        opaque(&data["branchId"])?;
        return Ok(action);
    }
    let remote = action == "crossHostDelegate";
    opaque(&data[if remote { "targetAgentId" } else { "agentId" }])?;
    let text = data[if remote { "taskText" } else { "text" }]
        .as_str()
        .ok_or("missing_text")?;
    if text.trim().is_empty() {
        return Err("empty_text");
    }
    if text.encode_utf16().count() > 65_536 {
        return Err("text_too_long");
    }
    if text.contains('\0')
        || ["includeContext", "worktree", "summarize"]
            .iter()
            .any(|k| data.get(*k).is_some_and(|v| !v.is_boolean()))
    {
        return Err("invalid_request");
    }
    if remote {
        opaque(&data["targetHostId"])?;
        let p = &data["targetProjectPath"];
        if !p.is_null()
            && p.as_str().is_none_or(|s| {
                s.trim().is_empty()
                    || s.encode_utf16().count() > 1024
                    || s.chars().any(char::is_control)
            })
        {
            return Err("invalid_request");
        }
        if data
            .get("mode")
            .is_some_and(|v| v != "default" && v != "full-access")
        {
            return Err("invalid_request");
        }
        if !data["contextText"].is_null() {
            let context = data["contextText"].as_str().ok_or("invalid_request")?;
            if context.contains('\0') {
                return Err("invalid_request");
            }
            if context.encode_utf16().count() > 16_384 {
                return Err("text_too_long");
            }
        }
    }
    Ok(action)
}

// Only transfer modes whose permissions the native driver can enforce.
// Unknown parent grants are clamped to asking before any change.
fn inherited(source: &str, mode: Option<&str>, target: &str) -> Option<&'static str> {
    let rank = match (source, mode.unwrap_or("")) {
        ("codex", "agent-full-access")
        | ("antigravity", "dangerously-skip-permissions")
        | ("pi", "full-access") => 4,
        ("codex", "agent" | "danger-full-access-ask") | ("antigravity", "auto") => 3,
        ("codex", "workspace-write") | ("antigravity", "accept-edits") => 2,
        _ => 1,
    };
    Some(match target {
        "codex" => ["read-only", "workspace-write", "agent", "agent-full-access"][rank - 1],
        "antigravity" => [
            "default",
            "accept-edits",
            "auto",
            "dangerously-skip-permissions",
        ][rank - 1],
        "pi" if rank == 4 => "full-access",
        _ => return None,
    })
}

impl Local {
    fn pi_branches(&self, path: &Path, info: &Value, target: Option<&str>) -> ResultOf<Value> {
        use kettu_host_core::desktop::runtime::{Turn, branches};
        let mut result = json!({"supported":false,"reason":"unsupported","activeLeafId":null,
            "branchCount":0,"hasBranches":false,"nodes":[]});
        if info["agentId"] != "pi" {
            return Ok(result);
        }
        result["supported"] = json!(true);
        let session = opaque(&info["id"])?;
        if self.turns.owns(session) || info["queued"] == true || info["rewound"] == true {
            result["reason"] = json!(if info["rewound"] == true {
                "rewound"
            } else {
                "running"
            });
            return Ok(result);
        }
        let writer = Writer::open(path, session)?;
        let Some(upstream) = writer.resume.as_ref() else {
            result["reason"] = json!("empty");
            return Ok(result);
        };
        if target.is_some() {
            writer.preflight_pi_branch()?;
        }
        let launch = agents::launch_turn(
            path,
            &self.registered_agents(),
            "pi",
            writer.model.as_deref(),
            writer.mode.as_deref(),
            Some(upstream),
            false,
        )?;
        let turn = Turn {
            agent: "pi".to_owned(),
            environment: launch.environment,
            provider: launch.provider,
            program: launch.program,
            args: launch.args,
            cwd: writer.cwd.clone(),
            resume: writer.resume.clone(),
            model: launch.model,
            mode: writer.mode.clone(),
            effort: None,
            text: "get_entries".to_owned(),
            files: vec![],
            images: vec![],
            mcp_servers: vec![],
        };
        let branches = branches::inspect(&turn, writer.previous_turn.as_deref(), target)?;
        if let Some(id) = target {
            if branches.wire["activeLeafId"] != id {
                return Err("conflict");
            }
            writer.replace_pi_branch(id, &branches.reduced, now_ms() as u64)?;
        }
        Ok(branches.wire)
    }

    pub(super) fn handoff_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let action = validate(data)?;
        let session = resume.bound(id).ok_or("session_not_started")?.to_owned();
        let epoch = resume.rows[&id.to_string()]["epoch"].clone();
        let info = Writer::handoff_info(path, &session)?;
        let busy = self.turns.owns(&session) || info["queued"] == true;
        if action == "branches" || action == "inspect" {
            self.handoff
                .rows
                .retain(|row, snap| resume.bound(*row) == snap.info["id"].as_str());
            self.handoff.version = self.handoff.version.wrapping_add(1).max(1);
            let version = self.handoff.version;
            let branches = self.pi_branches(path, &info, None).unwrap_or_else(|_| {
                json!({
                "supported":true,"reason":"failed","error":"request_failed","activeLeafId":null,
                "branchCount":0,"hasBranches":false,"nodes":[]})
            });
            if action == "branches" {
                self.handoff.rows.insert(
                    id,
                    Snapshot {
                        version,
                        epoch,
                        info,
                        targets: HashMap::new(),
                        hosts: Vec::new(),
                        probes: HashMap::new(),
                        branches: branches.clone(),
                    },
                );
                return Ok(json!({"action":action,"version":version,"branches":branches}));
            }
            let source = opaque(&info["agentId"])?;
            let mut switches = Vec::new();
            let mut delegates = Vec::new();
            let mut targets = HashMap::new();
            let settings = self.registered_agents();
            let available = agents::agents(path, &settings)?;
            let mut current = source;
            let child = info["child"] == true;
            let rewound = info["rewound"] == true;
            let mut can_switch = false;
            for a in available["agents"].as_array().ok_or("request_failed")? {
                let agent = opaque(&a["id"])?;
                let name = a["name"].as_str().unwrap_or(agent);
                if agent == source {
                    current = name;
                }
                if a["state"] == "missing" {
                    continue;
                }
                let Some(mode) = inherited(source, info["mode"].as_str(), agent) else {
                    continue;
                };
                let ready = matches!(a["state"].as_str(), Some("unchecked" | "available"))
                    && agents::launch_turn(path, &settings, agent, None, Some(mode), None, true)
                        .is_ok();
                if ready {
                    targets.insert(agent.to_owned(), mode.to_owned());
                }
                if agent != source {
                    can_switch |= ready;
                    switches.push(json!({"id":agent,"name":name,"harnessName":name,
                        "isCurrent":false,"state": if ready {a["state"].as_str().unwrap_or("unchecked")} else {"unavailable"}}));
                }
                if !child && info["worktree"] != true {
                    let label = a["modes"]
                        .as_array()
                        .and_then(|list| list.iter().find(|m| m["id"] == mode))
                        .and_then(|v| v["name"].as_str())
                        .unwrap_or(mode);
                    delegates.push(json!({"id":agent,"name":name,"harnessName":name,
                        "isCurrent":agent==source,"status":if ready {"ready"} else {"failed"},
                        "inheritedModeName":label,"inheritedModeFullAccess":matches!(mode,
                            "agent-full-access"|"dangerously-skip-permissions"|"full-access")}));
                }
            }
            let hosts = self
                .hosts
                .as_ref()
                .map(|hosts| hosts.handoff_hosts(path))
                .transpose()?
                .unwrap_or_default();
            let preview = if !hosts.is_empty() && !child && !rewound {
                Writer::handoff_context(path, &session, true)?
            } else {
                String::new()
            };
            let blocked = if rewound {
                Some("rewound")
            } else if busy {
                Some("busy")
            } else {
                None
            };
            let switch = blocked.or((!can_switch).then_some("no_targets"));
            let delegate = blocked
                .or(child.then_some("nested_session"))
                .or((info["worktree"] == true).then_some("unsupported"));
            let cross = child
                .then_some("nested_session")
                .or(rewound.then_some("rewound"))
                .or(hosts.is_empty().then_some("no_hosts"));
            let result = json!({"action":action,"version":version,"session":{
                "title":info["title"],"agentId":source,"agentName":current,"idle":!busy,"child":child,
                "rewound":rewound,"hasBackgroundWork":info["stillRunning"],
                "status":if busy {"running"} else {"ready"},
                "idleReason":if info["queued"]==true {Some("queued")} else {busy.then_some("running")}},
                "switchAgent":{"canSwitch":switch.is_none(),"reason":switch,"targets":switches},
                "delegate":{"canDelegate":delegate.is_none() && !targets.is_empty(),"reason":delegate,"targets":delegates},
                "branches":branches,"crossHost":{"hosts":hosts,"canDelegate":cross.is_none(),
                    "reason":cross,"contextPreview":preview}});
            self.handoff.rows.insert(
                id,
                Snapshot {
                    version,
                    epoch,
                    info,
                    targets,
                    hosts,
                    probes: HashMap::new(),
                    branches,
                },
            );
            return Ok(result);
        }
        let snapshot = self
            .handoff
            .rows
            .get_mut(&id)
            .filter(|snap| snap.epoch == epoch && snap.info == info)
            .ok_or("conflict")?;
        if action == "crossHostTarget" {
            return snapshot.probe(path, self.hosts.as_mut(), data);
        }
        if data["version"] != snapshot.version {
            return Err("conflict");
        }
        if info["rewound"] == true {
            return Err("operation_restricted");
        }
        let snapshot = self.handoff.rows.remove(&id).ok_or("conflict")?;
        if action == "crossHostDelegate" {
            return snapshot.send(path, self.hosts.as_mut(), data);
        }
        if busy {
            return Err("session_busy");
        }
        if action == "switchBranch" {
            if snapshot.branches["supported"] != true {
                return Err("operation_restricted");
            }
            let branch = opaque(&data["branchId"])?;
            let target = snapshot.branches["nodes"]
                .as_array()
                .and_then(|nodes| nodes.iter().find(|node| node["id"] == branch))
                .ok_or("not_found")?;
            if target["isCurrent"] == true {
                return Err("conflict");
            }
            let branches = self.pi_branches(path, &info, Some(branch))?;
            self.search.invalidate();
            self.handoff.version = self.handoff.version.wrapping_add(1).max(1);
            let version = self.handoff.version;
            let epoch = snapshot.epoch.as_u64().ok_or("invalid_session_id")?;
            let page = history::open_with_cursor(path, id, epoch, &session)
                .map_err(|_| "snapshot_failed")?;
            for frame in self.replay(id, page).ok_or("snapshot_failed")? {
                emit(responses, frame)?;
            }
            let info = Writer::handoff_info(path, &session).map_err(|_| "snapshot_failed")?;
            self.handoff.rows.insert(
                id,
                Snapshot {
                    version,
                    branches: branches.clone(),
                    info,
                    ..snapshot
                },
            );
            return Ok(
                json!({"action":action,"version":version,"branchId":branch,"branches":branches}),
            );
        }
        let agent = opaque(&data["agentId"])?;
        if (action == "delegate" && (info["child"] == true || info["worktree"] == true))
            || (action == "switchAgent" && info["agentId"] == agent)
        {
            return Err("operation_restricted");
        }
        let mode = snapshot.targets.get(agent).ok_or("operation_restricted")?;
        let fresh = agents::agents(path, &self.registered_agents())?;
        let name = fresh["agents"]
            .as_array()
            .and_then(|rows| {
                rows.iter().find(|a| {
                    a["id"] == agent
                        && matches!(a["state"].as_str(), Some("unchecked" | "available"))
                })
            })
            .and_then(|a| a["name"].as_str())
            .ok_or("agent_unavailable")?;
        self.run_handoff(path, resume, id, data, mode, name, workspace, responses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmation_and_allowlist_are_independent() {
        let mut data = json!({"action":"delegate","agentId":"codex","version":1,"text":"dispatch"});
        assert_eq!(validate(&data), Err("operation_restricted"));
        data["confirmed"] = json!(true);
        assert_eq!(validate(&data), Ok("delegate"));
        data["mode"] = json!("full-access");
        assert_eq!(validate(&data), Err("unexpected_field"));
    }

    #[test]
    fn permission_grants_are_harness_specific() {
        assert_eq!(
            inherited("codex", Some("agent-full-access"), "antigravity"),
            Some("dangerously-skip-permissions")
        );
        assert_eq!(
            inherited("antigravity", Some("auto"), "codex"),
            Some("agent")
        );
        assert_eq!(
            inherited("unknown", Some("agent-full-access"), "codex"),
            Some("read-only")
        );
        assert_eq!(inherited("codex", Some("workspace-write"), "pi"), None);
    }
}
