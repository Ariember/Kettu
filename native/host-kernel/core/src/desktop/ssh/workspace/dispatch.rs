//! MCP calls for an already connected workspace. Bind all discovery and mutation
//! to one connection, including the checks immediately after each response.
use super::*;
mod ledger;
pub use ledger::{Ledger, Pending};

pub struct Target<'a> {
    pub host: &'a str,
    pub generation: u64,
    pub platform: HostPlatform,
    pub channel: &'a dyn WorkspaceRpcChannel,
}

impl Target<'_> {
    /// Manual handoff is restricted to an explicit user confirmation. MCP
    /// start_session retains its separate, fixed ask-only policy.
    #[allow(clippy::too_many_arguments)]
    pub fn delegate(
        &self,
        origin: &str,
        device: &str,
        ledger: &Ledger,
        project: Option<&str>,
        agent: &str,
        text: &str,
        full_access: bool,
        worktree: bool,
    ) -> Result<Value, &'static str> {
        if text.trim().is_empty() || text.contains('\0') || utf16_len(text) > 100_000 {
            return Err(INVALID_REQUEST);
        }
        let projects = self.projects()?;
        if let Some(path) = project
            && projects.resolve_active(path, self.platform)?.path != path
        {
            return Err(PROJECT_UNAVAILABLE);
        }
        if !self.agents()?.is_usable(agent) {
            return Err(AGENT_UNAVAILABLE);
        }
        let pending = ledger.prepare(self.host, origin, device, true, true)?;
        let mut params = json!({
            "requestId":generate_uuid_v4()?,"agentId":agent,"projectPath":project,
            "prompt":[{"type":"text","text":text}],
            "from":{"sessionId":origin,"hostId":device,"title":"Oinas","report":true},
            "remoteStartedBy":{"sessionId":origin,"hostId":device}
        });
        if full_access {
            params["permissionMode"] = json!("full-access");
        }
        if worktree && project.is_some() {
            params["worktree"] = json!({"base":"HEAD"});
        }
        let created = self.request("sessions.create", params)?;
        let result = SessionDirectory::default()
            .track_raw(&created, self.platform)
            .ok_or(REQUEST_FAILED)?;
        if result.agent_id != agent
            || result.origin != "user"
            || result.archived_at.is_some()
            || project.map_or(!result.scratch, |p| {
                !self.platform.same_path(&result.project_path, p)
            })
        {
            return Err(REQUEST_FAILED);
        }
        let mut reply = json!({"id":result.id,"title":result.title});
        ledger.record(pending, &result.id, &mut reply)?;
        Ok(reply)
    }

    fn check(&self) -> Result<(), &'static str> {
        if self.channel.host_id() != self.host
            || self.generation != self.channel.generation()
            || !self.channel.is_active()
            || self.generation == 0
        {
            return Err(CONFLICT);
        }
        Ok(())
    }

    fn request(&self, method: &str, params: Value) -> Result<Value, &'static str> {
        self.check()?;
        if !matches!(
            method,
            "projects.list"
                | "agents.list"
                | "sessions.list"
                | "sessions.create"
                | "sessions.toolSend"
                | "sessions.toolInspect"
                | "sessions.toolHistory"
        ) || !is_remote_host_method_allowed(method, &params)
        {
            return Err(OPERATION_RESTRICTED);
        }
        let response = self
            .channel
            .request(method, params, None)
            .map_err(|error| map_hub_error(&error, REQUEST_FAILED))?;
        self.check()?;
        Ok(response)
    }

    fn projects(&self) -> Result<ProjectDirectory, &'static str> {
        let mut directory = ProjectDirectory::default();
        let projects = self.request("projects.list", Value::Null)?;
        for row in projects
            .as_array()
            .ok_or(REQUEST_FAILED)?
            .iter()
            .take(MAX_PROJECTS)
        {
            directory.track_raw(row, self.platform);
        }
        Ok(directory)
    }

    fn agents(&self) -> Result<AgentCatalog, &'static str> {
        let mut agents = AgentCatalog::default();
        let rows = self.request("agents.list", Value::Null)?;
        agents.replace_from_list(rows.as_array().ok_or(REQUEST_FAILED)?);
        Ok(agents)
    }

    pub fn run(
        &self,
        name: &str,
        args: &Map<String, Value>,
        origin: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value, &'static str> {
        self.run_with_ledger(name, args, origin, cancelled, None)
    }

    pub fn run_with_ledger(
        &self,
        name: &str,
        args: &Map<String, Value>,
        origin: &str,
        cancelled: &dyn Fn() -> bool,
        tracking: Option<(&Ledger, &str)>,
    ) -> Result<Value, &'static str> {
        let text = |key: &str| args.get(key).and_then(Value::as_str);
        let flag = |key: &str, default: bool| {
            args.get(key)
                .map_or(Some(default), Value::as_bool)
                .ok_or(INVALID_REQUEST)
        };
        if cancelled() {
            return Err(CONFLICT);
        }
        if text("host") != Some(self.host) {
            return Err(CONFLICT);
        }
        match name {
            "list_targets" => {
                let directory = self.projects()?;
                let mut projects: Vec<_> = directory
                    .by_key
                    .values()
                    .filter(|p| !p.missing)
                    .map(|p| json!({"name":p.name,"path":p.path}))
                    .collect();
                projects.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
                let agents = self.agents()?.projected_wire_list();
                Ok(
                    json!({"targets":[{"host_id":self.host,"online":true,"self":false,
                    "projects":projects,"agents":agents}]}),
                )
            }
            "send_message" | "read_session_history" => {
                let id = text("id").ok_or(INVALID_REQUEST)?;
                let target = self.run(
                    "get_session",
                    json!({"host":self.host,"id":id})
                        .as_object()
                        .ok_or(INVALID_REQUEST)?,
                    origin,
                    cancelled,
                )?;
                if cancelled() {
                    return Err(CONFLICT);
                }
                if name == "send_message" {
                    check_allowed_keys(args, &["host", "id", "text", "report"])?;
                    let message = text("text")
                        .filter(|s| {
                            !s.trim().is_empty()
                                && !s.contains('\0')
                                && s.encode_utf16().count() <= 100000
                        })
                        .ok_or(INVALID_REQUEST)?;
                    let report = flag("report", tracking.is_some())?;
                    let host = tracking.map_or("local", |(_, device)| device);
                    let mut pending = if report {
                        let (ledger, _) = tracking.ok_or(OPERATION_RESTRICTED)?;
                        let details =
                            self.request("sessions.toolInspect", json!({"sessionId":id}))?;
                        if details["summary"]["id"] != id
                            || details["held"] != false
                            || details["summary"]["status"] != "ready"
                            || details["summary"]["projectPath"] != target["project"]
                            || details["summary"]["agentId"] != target["agent"]
                            || details
                                .get("runningWork")
                                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
                        {
                            return Err("session_busy");
                        }
                        let mut job = ledger.prepare(self.host, origin, host, true, false)?;
                        job.baseline = details["summary"]["lastTurn"]["endedAt"].as_u64();
                        Some(job)
                    } else {
                        None
                    };
                    if cancelled() {
                        return Err(CONFLICT);
                    }
                    let sent = self.request(
                        "sessions.toolSend",
                        json!({"sessionId":target["id"],
                        "text":message,"requestId":generate_uuid_v4()?,
                        "from":{"sessionId":origin,"hostId":host,"title":"Oinas","report":report}}),
                    )?;
                    let delivered = sent["delivered"]
                        .as_str()
                        .filter(|v| matches!(*v, "queued" | "sent" | "steered" | "interrupted"))
                        .ok_or(REQUEST_FAILED)?;
                    let mut reply = json!({"id":id,"host_id":self.host,"delivered":delivered});
                    if let Some(job) = pending.take() {
                        tracking
                            .ok_or(OPERATION_RESTRICTED)?
                            .0
                            .record(job, id, &mut reply)?;
                    }
                    return Ok(reply);
                }
                check_allowed_keys(args, &["host", "id", "limit", "before_turn"])?;
                let limit = args
                    .get("limit")
                    .map_or(Some(5), Value::as_u64)
                    .filter(|n| (1..=20).contains(n))
                    .ok_or(INVALID_REQUEST)?;
                let before = args
                    .get("before_turn")
                    .map_or(Some(u64::MAX), Value::as_u64)
                    .filter(|v| *v > 0)
                    .ok_or(INVALID_REQUEST)?;
                let raw =
                    self.request("sessions.toolHistory", json!({"sessionId":target["id"]}))?;
                let rows = raw["turns"].as_array().ok_or(REQUEST_FAILED)?;
                let mut turns = Vec::new();
                let mut bytes = 0;
                let mut prior = before;
                for turn in rows.iter().rev() {
                    let number = turn["number"]
                        .as_u64()
                        .filter(|n| *n > 0)
                        .ok_or(REQUEST_FAILED)?;
                    if number >= before {
                        continue;
                    }
                    if number >= prior {
                        return Err(REQUEST_FAILED);
                    }
                    prior = number;
                    let agent = turn["agentName"]
                        .as_str()
                        .filter(|s| s.len() <= 512)
                        .ok_or(REQUEST_FAILED)?;
                    let raw = turn["text"].as_str().ok_or(REQUEST_FAILED)?;
                    let end = raw.floor_char_boundary(raw.len().min(24 * 1024));
                    let text = crate::desktop::search::redact_tool_text(&raw[..end]);
                    bytes += text.len();
                    if bytes > 64 * 1024 {
                        break;
                    }
                    turns.push(json!({"number":number,"agent":agent,"text":text,"truncated":end<raw.len()}));
                    if turns.len() >= limit as usize {
                        break;
                    }
                }
                turns.reverse();
                Ok(json!({"id":id,"host_id":self.host,"turns":turns}))
            }
            "list_agents" => {
                let agents = self.agents()?;
                let list:Vec<_> = agents.projected_wire_list().into_iter()
                    .filter(|a| text("agent").is_none_or(|id|a["id"] == id))
                    .map(|a|json!({"id":a["id"],"name":a["name"],"status":a["state"],"is_you":false}))
                    .collect();
                Ok(json!({"agents":list,"host_id":self.host}))
            }
            "get_session" | "list_sessions" => {
                if name == "get_session" && text("id").is_none() {
                    return Err(INVALID_REQUEST);
                }
                let filter = text("query").unwrap_or("").to_lowercase();
                let project = text("project").filter(|p| *p != "*");
                let params = if let Some(project) = project {
                    let projects = self.projects()?;
                    let found = projects.resolve_active(project, self.platform)?;
                    json!({"projectPath":found.path})
                } else {
                    json!({})
                };
                let raw = self.request("sessions.list", params)?;
                let mut directory = SessionDirectory::default();
                let mut sessions = Vec::new();
                for row in raw
                    .as_array()
                    .ok_or(REQUEST_FAILED)?
                    .iter()
                    .take(MAX_SESSIONS)
                {
                    let Some(s) = directory.track_raw(row, self.platform) else {
                        continue;
                    };
                    if s.origin != "user"
                        || s.archived_at.is_some()
                        || row["side"].is_object()
                        || project.is_some_and(|p| !self.platform.same_path(p, &s.project_path))
                        || !s
                            .title
                            .as_deref()
                            .unwrap_or("")
                            .to_lowercase()
                            .contains(&filter)
                    {
                        continue;
                    }
                    let summary = json!({"id":s.id,"host_id":self.host,"agent":s.agent_id,
                        "project":s.project_path,"title":s.title,"status":s.status,"is_you":false});
                    if name == "get_session" {
                        if text("id") == Some(&s.id) {
                            return Ok(summary);
                        }
                    } else {
                        sessions.push(summary);
                    }
                }
                if name == "get_session" {
                    return Err(NOT_FOUND);
                }
                let total = sessions.len();
                sessions.truncate(
                    args.get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(25)
                        .min(100) as usize,
                );
                Ok(json!({"sessions":sessions,"total":total}))
            }
            "start_session" => {
                check_allowed_keys(
                    args,
                    &["agent", "project", "host", "detach", "prompt", "report"],
                )?;
                let detached = flag("detach", false)?;
                let report = !detached && flag("report", true)?;
                let device = tracking.map_or("local", |(_, device)| device);
                let pending = if detached {
                    None
                } else {
                    Some(
                        tracking
                            .ok_or(OPERATION_RESTRICTED)?
                            .0
                            .prepare(self.host, origin, device, report, true)?,
                    )
                };
                let project = text("project").ok_or(INVALID_REQUEST)?;
                let agent = text("agent").ok_or(INVALID_REQUEST)?;
                let prompt = text("prompt")
                    .filter(|s| {
                        !s.trim().is_empty()
                            && !s.contains('\0')
                            && s.encode_utf16().count() <= 100000
                    })
                    .ok_or(INVALID_REQUEST)?;
                let projects = self.projects()?;
                let path = &projects.resolve_active(project, self.platform)?.path;
                if !self.agents()?.is_usable(agent) {
                    return Err(AGENT_UNAVAILABLE);
                }
                if cancelled() {
                    return Err(CONFLICT);
                }
                let mut params = json!({
                    "requestId":generate_uuid_v4()?, "agentId":agent, "projectPath":path,
                    "permissionMode":"ask","prompt":[{"type":"text","text":prompt}],
                    "from":{"hostId":device,"sessionId":origin,"title":"Oinas","report":report}
                });
                if !detached {
                    params["remoteStartedBy"] = json!({"hostId":device,"sessionId":origin});
                }
                let created = self.request("sessions.create", params)?;
                let result = SessionDirectory::default()
                    .track_raw(&created, self.platform)
                    .ok_or(REQUEST_FAILED)?;
                if result.agent_id != agent
                    || !self.platform.same_path(&result.project_path, path)
                    || result.origin != "user"
                    || result.archived_at.is_some()
                {
                    return Err(REQUEST_FAILED);
                }
                let mut reply = json!({"id":result.id,"agent":agent,"project":path,"host_id":self.host,
                    "title":result.title,"detached":detached,"status":result.status,"is_you":false});
                if let Some(job) = pending {
                    tracking
                        .ok_or(OPERATION_RESTRICTED)?
                        .0
                        .record(job, &result.id, &mut reply)?;
                }
                Ok(reply)
            }
            _ => Err(UNSUPPORTED_OP),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    #[derive(Default)]
    struct Channel {
        generation: AtomicU64,
        starts: AtomicUsize,
        disconnect: bool,
    }

    impl WorkspaceRpcChannel for Channel {
        fn host_id(&self) -> &str {
            "remote"
        }
        fn generation(&self) -> u64 {
            self.generation.load(Ordering::SeqCst) + 1
        }
        fn is_active(&self) -> bool {
            true
        }
        fn request(
            &self,
            method: &str,
            params: Value,
            _: Option<Duration>,
        ) -> Result<Value, HubError> {
            let row = json!({"id":"session-1","title":"Remote session","projectPath":"/repo",
                "agentId":"codex","status":"ready","createdAt":1,"updatedAt":2,"permissionCount":0,"origin":"user"});
            match method {
                "projects.list" => Ok(json!([{"name":"repo","path":"/repo","missing":false}])),
                "agents.list" => {
                    Ok(json!([{"id":"codex","name":"Codex","state":"ready","registered":true}]))
                }
                "sessions.list" => Ok(
                    json!([row,{"id":"bot-2","origin":"bot","projectPath":"/repo","agentId":"codex"}]),
                ),
                "sessions.toolSend" => {
                    assert_eq!(params["sessionId"], "session-1");
                    assert_eq!(params["from"]["sessionId"], "origin");
                    assert_eq!(
                        params["from"]["report"],
                        params["from"]["hostId"] == "device"
                    );
                    Ok(json!({"delivered":"queued","unexpected":"private"}))
                }
                "sessions.toolHistory" => Ok(json!({"turns":[
                    {"number":1,"agentName":"Codex","text":"one"},
                    {"number":2,"agentName":"Codex","text":"two"}
                ]})),
                "sessions.toolInspect" => {
                    let mut summary = row;
                    summary["lastTurn"] = json!({"reason":"end_turn","endedAt":99});
                    Ok(
                        json!({"summary":summary,"held":false,"lastReply":"peer-controlled-reply", "remoteStartedBy":{"hostId":"device","sessionId":"origin"}}),
                    )
                }
                "sessions.create" => {
                    self.starts.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(params["permissionMode"], "ask");
                    assert_eq!(params["from"]["sessionId"], "origin");
                    if params["from"]["hostId"] == "device" {
                        assert_eq!(
                            params["remoteStartedBy"],
                            json!({"hostId":"device","sessionId":"origin"})
                        );
                        assert_eq!(params["from"]["report"], true);
                    } else {
                        assert_eq!(params["from"]["report"], false);
                        assert!(params.get("remoteStartedBy").is_none());
                    }
                    if self.disconnect {
                        self.generation.fetch_add(1, Ordering::SeqCst);
                    }
                    Ok(row)
                }
                _ => panic!("unexpected remote method"),
            }
        }
        fn notify(&self, _: &str, _: Value) -> Result<(), HubError> {
            unreachable!()
        }
        fn terminal_request(
            &self,
            _: &str,
            _: Value,
            _: Option<Duration>,
        ) -> Result<Value, HubError> {
            unreachable!()
        }
    }

    fn run(channel: &Channel, name: &str, args: Value) -> Result<Value, &'static str> {
        Target {
            host: "remote",
            generation: 1,
            platform: HostPlatform::Linux,
            channel,
        }
        .run(name, args.as_object().unwrap(), "origin", &|| false)
    }

    #[test]
    fn linked_dispatch_reopens_and_reports_once_without_peer_text() {
        let dir = tempfile::tempdir().unwrap();
        let channel = Channel::default();
        let target = Target {
            host: "remote",
            generation: 1,
            platform: HostPlatform::Linux,
            channel: &channel,
        };
        let ledger = Ledger::open(dir.path(), "device").unwrap();
        let args = json!({"host":"remote","agent":"codex","project":"/repo","prompt":"review"});
        let result = target
            .run_with_ledger(
                "start_session",
                args.as_object().unwrap(),
                "origin",
                &|| false,
                Some((&ledger, "device")),
            )
            .unwrap();
        assert_eq!(result["detached"], false);
        assert_eq!(result["report"], true);
        assert!(Ledger::open(dir.path(), "other").is_err());
        let reopened = Ledger::open(dir.path(), "device").unwrap();
        let job = reopened.pending().pop().unwrap();
        let status = job.check(&target).unwrap().unwrap();
        assert_eq!(status, "completed");
        assert!(
            !job.message(status)
                .unwrap()
                .contains("peer-controlled-reply")
        );
        reopened.settle(&job).unwrap();
        assert_eq!(reopened.settle(&job), Err(CONFLICT));
        assert!(!Ledger::open(dir.path(), "device").unwrap().active());
    }

    #[test]
    fn a_follow_up_cannot_report_on_the_preceding_turn() {
        let dir = tempfile::tempdir().unwrap();
        let channel = Channel::default();
        let target = Target {
            host: "remote",
            generation: 1,
            platform: HostPlatform::Linux,
            channel: &channel,
        };
        let ledger = Ledger::open(dir.path(), "device").unwrap();
        let args = json!({"host":"remote","id":"session-1","text":"more"});
        let reply = target
            .run_with_ledger(
                "send_message",
                args.as_object().unwrap(),
                "origin",
                &|| false,
                Some((&ledger, "device")),
            )
            .unwrap();
        assert_eq!(reply["delivered"], "queued");
        assert_eq!(reply["report"], true);
        let mut job = Ledger::open(dir.path(), "device")
            .unwrap()
            .pending()
            .pop()
            .unwrap();
        assert_eq!(job.baseline, Some(99));
        assert_eq!(job.check(&target), Ok(None));
        job.baseline = Some(98);
        assert_eq!(job.check(&target), Ok(Some("completed")));
        channel.generation.fetch_add(1, Ordering::SeqCst);
        assert_eq!(job.check(&target), Err(CONFLICT));
    }

    #[test]
    fn detached_dispatch_requires_an_explicit_target_and_active_project() {
        let channel = Channel::default();
        let listed = run(
            &channel,
            "list_sessions",
            json!({"host":"remote","project":"/repo"}),
        )
        .unwrap();
        assert_eq!(listed["total"], 1);
        assert_eq!(listed["sessions"][0]["id"], "session-1");
        let mut args = json!({"host":"remote","prompt":"review","agent":"codex","project":"/repo","detach":true});
        for (key, bad) in [
            ("host", json!("other")),
            ("project", json!("/outside")),
            ("detach", json!(false)),
            ("agent", json!("missing")),
        ] {
            let original = args[key].take();
            args[key] = bad;
            assert!(run(&channel, "start_session", args.clone()).is_err());
            args[key] = original;
        }
        assert_eq!(channel.starts.load(Ordering::SeqCst), 0);
        assert_eq!(
            run(&channel, "start_session", args).unwrap()["id"],
            "session-1"
        );
        assert_eq!(channel.starts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn remote_messages_are_attributed_and_history_is_bounded() {
        let channel = Channel::default();
        let target = run(&channel, "list_targets", json!({"host":"remote"})).unwrap();
        assert_eq!(target["targets"][0]["projects"][0]["path"], "/repo");
        let sent = run(
            &channel,
            "send_message",
            json!({"host":"remote","id":"session-1","text":"continue"}),
        )
        .unwrap();
        assert_eq!(
            sent,
            json!({"host_id":"remote","id":"session-1","delivered":"queued"})
        );
        assert_eq!(
            run(
                &channel,
                "send_message",
                json!({"host":"remote","id":"bot-2","text":"continue"})
            ),
            Err(NOT_FOUND)
        );
        let history = run(
            &channel,
            "read_session_history",
            json!({"host":"remote","id":"session-1","before_turn":2,"limit":1}),
        )
        .unwrap();
        assert_eq!(history["turns"].as_array().unwrap().len(), 1);
        assert_eq!(history["turns"][0]["text"], "one");
    }

    #[test]
    fn a_changed_generation_cannot_confirm_or_replay_a_creation() {
        let channel = Channel {
            disconnect: true,
            ..Default::default()
        };
        let args = json!({"host":"remote","prompt":"review","agent":"codex","project":"/repo","detach":true});
        for _ in 0..2 {
            assert_eq!(run(&channel, "start_session", args.clone()), Err(CONFLICT));
        }
        assert_eq!(channel.starts.load(Ordering::SeqCst), 1);
    }
}
