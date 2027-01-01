use super::*;
use std::fs;

struct Broker {
    local: Local,
    resume: Resume,
    workspace: Workspace,
    responses: Sender<Event>,
    _events: Receiver<Event>,
    project: PathBuf,
    path: PathBuf,
    _lock: ProfileLock,
    _parent: tempfile::TempDir,
}

impl Broker {
    fn new() -> Self {
        let parent = tempfile::tempdir().unwrap();
        let project = parent.path().join("isolated");
        integration::fixture(parent.path(), &project);
        let path = resolve_profile(Some(parent.path()), false).unwrap();
        let lock = ProfileLock::acquire(&path).unwrap();
        // A non-executable payload exercises the real failed-launch path
        // without ever opening an installed agent or sending a prompt.
        let exe = parent.path().join("codex.exe");
        fs::write(&exe, b"invalid executable").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
        local.raw["version"] = json!(1);
        local.raw["agentBinaries"] = json!({"codex":exe});
        let agents = local.registered_agents();
        let launch = agents::launch_turn(
            &path,
            &agents,
            "codex",
            None,
            Some("read-only"),
            None,
            false,
        )
        .unwrap();
        assert_eq!(
            fs::canonicalize(launch.program).unwrap(),
            fs::canonicalize(exe).unwrap()
        );
        let catalog = catalog::catalog(&path).unwrap();
        let resume = Resume::new(Some(&catalog));
        let (responses, events) = async_channel::unbounded();
        let mut workspace = Workspace::new(&responses, Workspace::terminals(&responses));
        workspace.directory = Directory::from_catalog(&catalog, &resume);
        Self {
            local,
            resume,
            workspace,
            responses,
            _events: events,
            project,
            path,
            _lock: lock,
            _parent: parent,
        }
    }

    fn ask(&mut self, service: &str, data: Value) -> ResultOf<Value> {
        self.local.service(
            &self.path,
            &mut self.resume,
            0,
            service,
            &data,
            &mut self.workspace,
            &self.responses,
        )
    }

    fn settle(&mut self) {
        assert!(self.local.turns.busy());
        let (_sender, requests) = bounded(1);
        let until = now_ms() + 10_000;
        while self.local.turns.busy() {
            let next = next_command(
                &requests,
                &self.local.turns.pending,
                None,
                Some(until),
                None,
                None,
            )
            .unwrap();
            let Next::Turn(generation) = next else {
                panic!("missing turn completion")
            };
            self.local
                .turn_event(
                    generation,
                    &self.path,
                    &mut self.resume,
                    &mut self.workspace,
                    &self.responses,
                )
                .unwrap();
        }
    }
}

#[test]
fn due_runs_bind_once_and_fail_without_worker_replay() {
    let mut b = Broker::new();
    let before = now_ms() - 120_000;
    let routine = "r-000011112222";
    let state = b.path.join("state/routines.json");
    fs::write(
        &state,
        json!({
            "version":1,"routines":[{
                "id":routine,"name":"Local","prompt":"Inspect","agentId":"codex",
                "projectPath":b.project,"options":[],"trigger":{"kind":"schedule","schedule":{
                    "kind":"every","minutes":60,"from":before + 60_000
                }},
                "scope":{"level":"read","web":false},"timeLimitMinutes":15,
                "keptRunSessions":10,"enabled":true,"allowSubsessions":true,
                "createdAt":before,"updatedAt":before,"checkedThrough":before
            }]
        })
        .to_string(),
    )
    .unwrap();
    b.local.reschedule(&b.path);
    assert!(
        b.local
            .poll_deadlines(&b.path, &mut b.resume, &mut b.workspace, &b.responses)
            .unwrap()
    );
    assert!(
        schedules::dispatch::queued_claims(&b.path)
            .unwrap()
            .is_empty()
    );
    assert_eq!(b.local.automation.runs.len(), 1);
    let session = b.local.automation.runs.keys().next().unwrap().clone();
    let run = schedules::active_run_for_session(&b.path, &session)
        .unwrap()
        .unwrap();
    assert_eq!(run.status, "running");
    let reference = json!({"runId":run.id,"routineId":routine,"parentSessionId":session,
        "allowSubsessions":false,"trigger":"schedule","scope":{"level":"read","web":false}});
    let child=b.resume.archives.create_job(&b.path,
        &json!({"action":"createLocal","agentId":"codex","projectPath":b.project,"options":{"mode":"read-only"}}),
        &b.resume.projects,&b.resume.sessions,kettu_host_core::desktop::management::turn::JobOrigin::Routine(&reference),now_ms() as u64).unwrap();
    b.local
        .automation_permission(&b.path, &b.responses, &session, true)
        .unwrap();
    assert_eq!(
        schedules::active_run_for_session(&b.path, &session)
            .unwrap()
            .unwrap()
            .status,
        "waiting"
    );
    b.settle();
    assert!(
        b.local
            .poll_deadlines(&b.path, &mut b.resume, &mut b.workspace, &b.responses)
            .unwrap()
    );
    assert!(
        schedules::dispatch::queued_claims(&b.path)
            .unwrap()
            .is_empty()
    );
    let history = b
        .ask("routines", json!({"action":"runs","routineId":routine}))
        .unwrap();
    assert_eq!(history["runs"].as_array().unwrap().len(), 1);
    assert_eq!(history["runs"][0]["id"], run.id);
    assert_eq!(history["runs"][0]["status"], "failed");
    assert_eq!(history["runs"][0]["hasError"], true);
    assert_eq!(history["runs"][0]["stopReason"], "error");
    assert!(history["runs"][0].get("error").is_none());
    let ids = std::slice::from_ref(&session);
    assert!(
        b.resume
            .archives
            .trim_routine_sessions(&b.path, "r-unrelated", ids)
            .is_err()
    );
    let removed = b
        .resume
        .archives
        .trim_routine_sessions(&b.path, routine, ids)
        .unwrap();
    assert_eq!(removed.len(), 2);
    assert!(removed.contains(&child));
    assert!(removed.contains(&session));
    assert!(history::open_with_cursor(&b.path, 1, 1, &session).is_err());
    let failed = routines::completion(Err("launch_failed"), false);
    assert_eq!(failed.error, Some(json!({"message":"launch_failed"})));
}

fn start_review(b: &mut Broker) -> Value {
    let yaml = "format: 2\nname: Local\ndescription: Local review.\nsteps:\n  - id: work\n    name: Work\n    mode: review\n    prompt: Review the change.\n    next: done\n";
    let saved = b
        .ask(
            "workflows",
            json!({"action":"save","text":yaml,"approve":true}),
        )
        .unwrap();
    assert_eq!(saved["saved"], true, "{saved}");
    let created = b
        .ask(
            "workflows",
            json!({
                "action":"start", "workflowId":saved["workflow"]["id"], "projectPath":b.project,
                "agentId":"codex","permissionMode":"ask","text":"Inspect"
            }),
        )
        .unwrap();
    created["taskId"].clone()
}

#[test]
fn workflow_dispatch_is_owned_until_cancel_and_stale_retry_is_rejected() {
    let mut b = Broker::new();
    let task = start_review(&mut b);
    let get = json!({"action":"get","taskId":task});
    let active = b.ask("tasks", get.clone()).unwrap();
    let round = &active["task"]["rounds"][0];
    assert_eq!(round["state"], "working", "{active}");
    assert!(!b.local.wake.host_due(now_ms()));
    b.settle();
    let stuck = b.ask("tasks", get).unwrap();
    assert_eq!(stuck["task"]["rounds"][0]["state"], "stuck");
    let retry = json!({"action":"retry","taskId":task,"stepId":"work","roundId":round["id"]});
    let mut stale = retry.clone();
    stale["roundId"] = json!("wrong-round");
    assert_eq!(b.ask("tasks", stale), Err("conflict"));
    let resumed = b.ask("tasks", retry).unwrap();
    assert_eq!(resumed["task"]["rounds"][0]["state"], "working");
    b.settle();
    let stopped = b
        .ask(
            "tasks",
            json!({"action":"cancel","taskId":task,"confirmed":true}),
        )
        .unwrap();
    assert_eq!(stopped["task"]["status"], "cancelled");
    assert!(b.local.automation.tasks.is_empty());
}

#[test]
fn report_then_send_back_reuses_the_session_without_replaying_the_previous_round() {
    let mut b = Broker::new();
    let task = start_review(&mut b);
    let get = json!({"action":"get","taskId":task});
    let active = b.ask("tasks", get.clone()).unwrap();
    let first = &active["task"]["rounds"][0];
    let session = first["sessionId"].as_str().unwrap();
    let report = |b: &mut Broker| {
        b.local
            .step_tool(
                &b.path,
                &mut b.resume,
                &mut b.workspace,
                &b.responses,
                session,
                "report_step",
                json!({"note":"Ready"}).as_object().unwrap(),
            )
            .unwrap()
    };
    assert_eq!(report(&mut b)["accepted"], true);
    assert_eq!(report(&mut b)["accepted"], false);
    b.settle();
    let waiting = b.ask("tasks", get).unwrap();
    assert_eq!(waiting["task"]["rounds"][0]["state"], "reviewing");
    let sent_back = b.ask("tasks",json!({"action":"review","taskId":task,"stepId":"work","roundId":first["id"],"approve":false,"note":"Add evidence."})).unwrap();
    let second = &sent_back["task"]["rounds"][1];
    assert_eq!(second["state"], "working");
    assert_eq!(second["sessionId"], session);
    assert_ne!(second["id"], first["id"]);
    assert_eq!(report(&mut b)["accepted"], true);
    b.settle();
    let approved = b.ask("tasks",json!({"action":"review","taskId":task,"stepId":"work","roundId":second["id"],"approve":true})).unwrap();
    assert_eq!(approved["task"]["status"], "done");
    assert!(b.local.automation.tasks.is_empty());
}
