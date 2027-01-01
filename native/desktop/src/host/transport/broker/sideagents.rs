//! Local broker adapter for the `sideagents` desktop service matching
//! `native/desktop/preview/live-sideagents.ts` and `native/desktop/src/sideagents_live.rs`.
//!
//! The side-chat worker owns the queue. This adapter only tracks subscriptions
//! and request tokens for deferred replies.
use super::*;
use kettu_host_core::desktop::sideagents::{self, SideagentsRequest};

#[derive(Clone, Debug, PartialEq, Eq)]
struct BoundRow {
    session_id: String,
    own_agent_id: String,
}

#[derive(Default)]
pub(super) struct State {
    bound: HashMap<usize, BoundRow>,
    pending: HashMap<String, (usize, u32, String)>,
}

fn push_event(responses: &Sender<Event>, row_id: usize, data: Value) -> ResultOf<()> {
    let frame = serde_json::from_value(json!({
        "v": VERSION,
        "op": "service",
        "id": row_id,
        "service": "sideagents",
        "token": 0,
        "data": data,
    }))
    .map_err(|_| "Invalid local notification")?;
    emit(responses, frame)
}

impl State {
    pub(super) fn complete_steer(
        &mut self,
        session_id: &str,
        result: ResultOf<&str>,
        responses: &Sender<Event>,
    ) -> ResultOf<bool> {
        let Some((id, token, entry)) = self.pending.remove(session_id) else {
            return Ok(false);
        };
        let reply = result.map(|outcome| json!({"action":"steer","entry":entry,"outcome":outcome}));
        service_reply(id, token, reply, responses)?;
        Ok(true)
    }

    pub(super) fn detach_row(&mut self, row_id: usize) {
        self.bound.remove(&row_id);
        // The worker still owns the item. A recycled row must not receive the old reply.
        self.pending.retain(|_, (row, _, _)| *row != row_id);
    }

    #[allow(dead_code)]
    pub(super) fn invalidate_session(
        &mut self,
        session_id: &str,
        responses: &Sender<Event>,
    ) -> ResultOf<()> {
        self.complete_steer(session_id, Err("session_closed"), responses)?;
        let mut rows: Vec<usize> = self
            .bound
            .iter()
            .filter_map(|(&row_id, row)| (row.session_id == session_id).then_some(row_id))
            .collect();
        rows.sort_unstable();
        for row_id in rows {
            self.bound.remove(&row_id);
            push_event(responses, row_id, json!({ "event": "invalidated" }))?;
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(super) fn notify_agents_changed(&self, responses: &Sender<Event>) -> ResultOf<()> {
        let mut rows: Vec<usize> = self.bound.keys().copied().collect();
        rows.sort_unstable();
        for row_id in rows {
            push_event(responses, row_id, json!({ "event": "agentsChanged" }))?;
        }
        Ok(())
    }
}

fn service_reply(
    id: usize,
    token: u32,
    result: ResultOf<Value>,
    responses: &Sender<Event>,
) -> ResultOf<()> {
    let frame = crate::host::services::Frame::local(id, "sideagents", token, || {
        result.map_err(|err| {
            if err == "needs_host" {
                "request_failed"
            } else {
                err
            }
        })
    })
    .ok_or("invalid_request")?;
    emit(
        responses,
        Response {
            v: VERSION,
            update: Update::Service(frame),
        },
    )
}

impl Local {
    pub(super) fn start_side_steer(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        token: u32,
        data: &Value,
        responses: &Sender<Event>,
    ) -> bool {
        if data["action"] != "steer" {
            return false;
        }
        let result = self.sideagents_request(path, resume, id, Some(token), data, responses);
        match result {
            Ok(Some(reply)) => {
                let _ = service_reply(id, token, Ok(reply), responses);
            }
            Err(err) => {
                let _ = service_reply(id, token, Err(err), responses);
            }
            Ok(None) => {}
        }
        true
    }

    pub(super) fn sideagents_service(
        &mut self,
        path: &Path,
        resume: &mut Resume,
        id: usize,
        data: &Value,
        _workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        self.sideagents_request(path, resume, id, None, data, responses)?
            .ok_or("session_busy")
    }

    fn sideagents_request(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        token: Option<u32>,
        data: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<Option<Value>> {
        if token == Some(0) {
            return Err("invalid_request");
        }
        if u32::try_from(id).is_err() {
            return Err("invalid_session_id");
        }
        let request = sideagents::parse_request(data)?;
        let Some(session_id) = resume.bound(id).map(str::to_owned) else {
            self.sideagents.bound.remove(&id);
            return Err("session_not_started");
        };
        let bound = match sideagents::resolve_bound_session(path, Some(session_id.as_str())) {
            Ok(bound) => bound,
            Err(err) => {
                if matches!(err, "session_closed" | "session_not_started") {
                    self.sideagents.bound.remove(&id);
                }
                return Err(err);
            }
        };

        match request {
            SideagentsRequest::List => {
                let registered = self.registered_agents();
                let reply = sideagents::list_agents_for_bound(path, &registered, &bound)?;
                self.sideagents.bound.insert(
                    id,
                    BoundRow {
                        session_id: bound.session_id,
                        own_agent_id: bound.own_agent_id,
                    },
                );
                Ok(Some(reply))
            }
            SideagentsRequest::Steer { entry } => {
                if !bound.is_user_session() {
                    return Err("operation_restricted");
                }
                if self.sideagents.pending.contains_key(&bound.session_id) {
                    return Err("session_busy");
                }
                let outcome =
                    self.steer_side_entry(path, resume, token.is_some(), &bound, entry, responses)?;
                if let Some(outcome) = outcome {
                    return Ok(Some(
                        json!({"action":"steer","entry":entry,"outcome":outcome}),
                    ));
                }
                self.sideagents.pending.insert(
                    bound.session_id,
                    (id, token.ok_or("session_busy")?, entry.into()),
                );
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn make_stub_exe(dir: &Path, name: &str) -> PathBuf {
        let filename = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        let path = dir.join(filename);
        fs::write(&path, b"stub").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        path
    }

    struct Harness {
        local: Local,
        resume: Resume,
        workspace: Workspace,
        responses: Sender<Event>,
        events: Receiver<Event>,
        path: PathBuf,
        _lock: ProfileLock,
        _parent: tempfile::TempDir,
    }

    impl Harness {
        fn new(sessions: Value) -> Self {
            let parent = tempfile::tempdir().unwrap();
            let path = resolve_profile(Some(parent.path()), false).unwrap();
            let lock = ProfileLock::acquire(&path).unwrap();
            fs::create_dir_all(path.join("state")).unwrap();
            fs::write(
                path.join("state/sessions.json"),
                serde_json::to_vec(&json!({
                    "version": 1,
                    "sessions": sessions,
                }))
                .unwrap(),
            )
            .unwrap();

            let bins = parent.path().join("bins");
            fs::create_dir_all(&bins).unwrap();
            let codex_exe = make_stub_exe(&bins, "codex");
            let opencode_exe = make_stub_exe(&bins, "opencode");
            let missing_agy = bins.join("missing-agy.exe");

            let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
            local.raw["version"] = json!(1);
            local.raw["detected"] = json!(["codex", "opencode"]);
            local.raw["agentBinaries"] = json!({
                "codex": codex_exe,
                "opencode": opencode_exe,
                "antigravity": missing_agy,
            });

            let resume = Resume::new(None);
            let (responses, events) = async_channel::unbounded();
            let workspace = Workspace::new(&responses, Workspace::terminals(&responses));
            Self {
                local,
                resume,
                workspace,
                responses,
                events,
                path,
                _lock: lock,
                _parent: parent,
            }
        }

        fn bind(&mut self, row_id: usize, session_id: &str, listed: bool) {
            if listed {
                self.resume
                    .sessions
                    .push((session_id.to_owned(), format!("handle-{session_id}")));
            }
            self.resume.rows.insert(
                row_id.to_string(),
                json!({ "op": "open", "session": session_id, "epoch": 1 }),
            );
        }

        fn call(&mut self, row_id: usize, data: Value) -> ResultOf<Value> {
            self.local.sideagents_service(
                &self.path,
                &mut self.resume,
                row_id,
                &data,
                &mut self.workspace,
                &self.responses,
            )
        }
    }

    fn user_session(id: &str, agent_id: &str) -> Value {
        json!({
            "id": id,
            "agentId": agent_id,
            "origin": "user",
            "projectPath": "/workspace/repo",
            "createdAt": 1_700_000_000_000i64,
            "updatedAt": 1_700_000_001_000i64,
            "archivedAt": null,
            "parentId": null
        })
    }

    #[test]
    fn list_projects_allowed_side_agents_and_validates_session_scope() {
        let mut archived = user_session("sess-archived", "codex");
        archived["archivedAt"] = json!(1_700_000_005_000i64);
        let mut child = user_session("sess-child", "codex");
        child["parentId"] = json!("sess-1");

        let mut h = Harness::new(json!([
            user_session("sess-1", "codex"),
            archived,
            child,
            user_session("sess-fake", "fake-agent"),
        ]));

        // Unbound row fails with session_not_started.
        assert_eq!(
            h.call(1, json!({"action": "list"})),
            Err("session_not_started")
        );

        // Bound active user session lists opencode and excludes own codex / missing agy.
        h.bind(1, "sess-1", true);
        let listed = h.call(1, json!({"action": "list"})).unwrap();
        assert_eq!(listed["action"], "list");
        assert_eq!(listed["ownAgentId"], "codex");
        assert_eq!(
            listed["agents"],
            json!([{ "agentId": "opencode", "name": "OpenCode" }])
        );
        assert_eq!(
            h.local
                .sideagents
                .bound
                .get(&1)
                .map(|b| b.session_id.as_str()),
            Some("sess-1")
        );

        // Restricted and archived sessions fail with exact codes.
        h.bind(2, "sess-child", true);
        assert_eq!(
            h.call(2, json!({"action": "list"})),
            Err("operation_restricted")
        );

        h.bind(3, "sess-fake", true);
        assert_eq!(
            h.call(3, json!({"action": "list"})),
            Err("operation_restricted")
        );

        h.bind(4, "sess-archived", false);
        assert_eq!(
            h.call(4, json!({"action": "list"})),
            Err("session_not_started")
        );

        h.bind(5, "sess-archived", true);
        assert_eq!(h.call(5, json!({"action": "list"})), Err("session_closed"));

        #[cfg(target_pointer_width = "64")]
        assert_eq!(
            h.call(usize::MAX, json!({"action": "list"})),
            Err("invalid_session_id")
        );
    }

    #[test]
    fn steer_requires_an_existing_queue_item_and_user_session() {
        let mut task_session = user_session("sess-task", "codex");
        task_session["task"] = json!({"taskId": "t1", "stepId": "s1", "roundId": "r1"});

        let mut h = Harness::new(json!([user_session("sess-1", "codex"), task_session,]));
        h.bind(1, "sess-1", true);
        h.bind(2, "sess-task", true);

        // Missing queue item returns conflict without fabricating success.
        assert_eq!(
            h.call(1, json!({"action": "steer", "entry": "missing-q"})),
            Err("conflict")
        );

        // Non-user task session cannot steer.
        assert_eq!(
            h.call(2, json!({"action": "steer", "entry": "q-1"})),
            Err("operation_restricted")
        );
    }

    #[test]
    fn push_events_notify_bound_rows_and_clear_on_invalidation() {
        let mut h = Harness::new(json!([user_session("sess-1", "codex")]));
        h.bind(1, "sess-1", true);
        h.call(1, json!({"action": "list"})).unwrap();

        h.local
            .sideagents
            .notify_agents_changed(&h.responses)
            .unwrap();
        let changed = h.events.try_recv().unwrap().unwrap();
        let Update::Service(frame) = changed.update else {
            panic!("expected service frame");
        };
        let (token, payload) = frame.service_reply();
        assert_eq!(token, 0);
        assert_eq!(payload, Ok(json!({"event": "agentsChanged"})));

        h.local
            .sideagents
            .invalidate_session("sess-1", &h.responses)
            .unwrap();
        let invalidated = h.events.try_recv().unwrap().unwrap();
        let Update::Service(frame) = invalidated.update else {
            panic!("expected service frame");
        };
        let (token, payload) = frame.service_reply();
        assert_eq!(token, 0);
        assert_eq!(payload, Ok(json!({"event": "invalidated"})));

        assert!(h.local.sideagents.bound.is_empty());
        h.local
            .sideagents
            .notify_agents_changed(&h.responses)
            .unwrap();
        assert!(h.events.try_recv().is_err());
    }
}
