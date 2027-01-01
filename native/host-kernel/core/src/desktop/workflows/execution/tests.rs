use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::Connection;
use serde_json::{Value, json};

use super::*;
use crate::desktop::workflows::state::sha256_hex;

static EXEC_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

const T0: i64 = 1_782_000_000_000;

struct ExecTestEnv {
    root: PathBuf,
    profile: PathBuf,
    project: PathBuf,
    codex_bin: PathBuf,
    claude_bin: PathBuf,
}

impl ExecTestEnv {
    fn new(label: &str) -> Self {
        let seq = EXEC_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "kettu-wf-exec-test-{}-{}-{}",
            std::process::id(),
            label,
            seq
        ));
        let _ = fs::remove_dir_all(&root);
        let profile = root.join("profile");
        let project = root.join("project");
        let bin_dir = root.join("bin");
        fs::create_dir_all(profile.join("state")).expect("create profile state dir");
        fs::create_dir_all(&project).expect("create project dir");
        fs::create_dir_all(&bin_dir).expect("create bin dir");

        let codex_bin = make_dummy_executable(&bin_dir, "codex");
        let claude_bin = make_dummy_executable(&bin_dir, "claude");

        let env = Self {
            root,
            profile,
            project,
            codex_bin,
            claude_bin,
        };
        env.init_threads_db(20);
        env.write_json(
            "state/projects.json",
            &json!({
                "version": 1,
                "projects": [
                    { "path": env.project_str(), "archivedAt": Value::Null }
                ]
            }),
        );
        env
    }

    fn profile(&self) -> &Path {
        &self.profile
    }

    fn project_str(&self) -> String {
        self.project.to_string_lossy().into_owned()
    }

    fn init_threads_db(&self, version: i64) {
        let db_path = self.profile.join("state/threads.db");
        let _ = fs::remove_file(&db_path);
        let conn = Connection::open(&db_path).expect("open threads.db");
        conn.execute_batch(&format!(
            "PRAGMA user_version = {version};
             CREATE TABLE threads (
               session_id TEXT PRIMARY KEY,
               agent_id TEXT NOT NULL,
               acp_session_id TEXT NOT NULL,
               session_json TEXT NOT NULL,
               next_pos INTEGER NOT NULL
             );
             CREATE TABLE workflow_tasks (
               task_id TEXT PRIMARY KEY,
               project_path TEXT NOT NULL,
               status TEXT NOT NULL,
               updated_at INTEGER NOT NULL,
               json TEXT NOT NULL
             ) STRICT, WITHOUT ROWID;"
        ))
        .expect("init threads.db schema");
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.profile.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, content).expect("write profile file");
    }

    fn write_json(&self, rel: &str, value: &Value) {
        self.write(rel, &serde_json::to_string_pretty(value).unwrap());
    }

    fn settings(&self) -> Value {
        json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "codex": {
                    "enabled": true,
                    "binaryPath": self.codex_bin.to_string_lossy()
                },
                "claude-code": {
                    "enabled": true,
                    "binaryPath": self.claude_bin.to_string_lossy()
                },
                "deepseek": { "enabled": true }
            },
            "disabledAgents": ["deepseek"],
            "marketplace": {
                "mcp": [{ "id": "mcp-1", "name": "github" }],
                "skills": [{ "id": "skill-1", "name": "release-check" }]
            }
        })
    }

    fn install_workflow(&self, id: &str, yaml: &str, approved: bool, disabled: bool) {
        self.write(&format!("workflows/{id}.yaml"), yaml);
        let hash = sha256_hex(yaml.as_bytes());
        if approved {
            self.write(&format!("workflow-approved/{id}.yaml"), yaml);
        }
        let mut wf_state = if self.profile.join("state/workflows.json").exists() {
            let raw = fs::read_to_string(self.profile.join("state/workflows.json")).unwrap();
            serde_json::from_str::<Value>(&raw).unwrap()
        } else {
            json!({
                "version": 2,
                "entries": {},
                "pins": {},
                "suggest": true,
                "autoPick": { "agents": {}, "pool": null }
            })
        };
        wf_state["entries"][id] = json!({
            "source": "user",
            "origin": Value::Null,
            "addedAt": T0 - 10_000,
            "approved": if approved { Value::String(hash) } else { Value::Null },
            "approvedAt": if approved { json!(T0 - 5_000) } else { Value::Null },
            "disabled": disabled,
        });
        self.write_json("state/workflows.json", &wf_state);
    }

    fn install_role(&self, slug: &str, markdown: &str) {
        self.write(&format!("marketplace/roles/{slug}.md"), markdown);
    }

    fn read_task(&self, task_id: &str) -> Value {
        let conn = Connection::open(self.profile.join("state/threads.db")).unwrap();
        let raw: String = conn
            .query_row(
                "SELECT json FROM workflow_tasks WHERE task_id = ?1",
                [task_id],
                |r| r.get(0),
            )
            .expect("task row present");
        serde_json::from_str(&raw).expect("valid task json")
    }

    fn task_count(&self) -> i64 {
        let conn = Connection::open(self.profile.join("state/threads.db")).unwrap();
        conn.query_row("SELECT COUNT(*) FROM workflow_tasks", [], |r| r.get(0))
            .unwrap()
    }
}

impl Drop for ExecTestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn make_dummy_executable(dir: &Path, name: &str) -> PathBuf {
    #[cfg(windows)]
    let path = dir.join(format!("{name}.exe"));
    #[cfg(not(windows))]
    let path = dir.join(name);
    fs::write(&path, b"dummy").expect("write dummy binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
    }
    path
}

const FEATURE_FLOW_YAML: &str = r#"format: 2
name: Feature Delivery
short_name: Feature
description: Plan with role, review, confirm, and implement.
limits:
  send_back: 2
steps:
  - id: plan
    name: Architecture Plan
    mode: review
    output: document
    prompt: Draft the implementation plan.
    next: gate
    options:
      role: architect
      permission: read-only
  - id: gate
    name: Scope Gate
    mode: input
    prompt: Confirm whether to proceed.
    input:
      required: true
      choices: [Approve, Drop]
    branches:
      - label: Approve
        to: implement
      - label: Drop
        end: dropped
  - id: implement
    name: Implement
    mode: auto
    prompt: Implement and verify tests.
    next: done
"#;

const PARALLEL_FLOW_YAML: &str = r#"format: 2
name: Parallel Build
description: Split work across two lanes and join.
steps:
  - id: split
    name: Split
    mode: auto
    prompt: Prepare tasks.
    next: [backend, frontend]
  - id: backend
    name: Backend
    mode: auto
    prompt: Build API.
    next: verify
  - id: frontend
    name: Frontend
    mode: auto
    prompt: Build UI.
    next: verify
  - id: verify
    name: Verify
    mode: auto
    prompt: Run end-to-end checks.
    next: done
"#;

const REVIEW_LOOP_YAML: &str = r#"format: 2
name: Review Loop
description: Implement and review with send-back limit.
limits:
  send_back: 1
steps:
  - id: work
    name: Work
    mode: auto
    prompt: Do the work.
    next: review
  - id: review
    name: Review
    mode: auto
    prompt: Review the work.
    branches:
      - label: Approved
        end: done
      - label: Needs fixes
        to: work
"#;

const ARCHITECT_ROLE_MD: &str = r#"---
name: Architect
description: Designs systems cleanly
skills: [release-check]
mcp: [github]
---
You design safe, minimal interfaces before implementation.
"#;

#[test]
fn broker_previews_without_creating_storage_and_projects_only_owned_work() {
    use crate::desktop::{artifacts, jobs};
    let env = ExecTestEnv::new("broker-preview");
    let profile = env.profile();
    let db = profile.join("state/threads.db");
    fs::remove_file(&db).unwrap();
    env.install_workflow("review", REVIEW_LOOP_YAML, true, false);
    let request = json!({
        "action": "start", "workflowId": "review", "projectPath": env.project_str(),
        "agentId": "codex", "permissionMode": "ask", "text": "Test approval."
    });
    let raw = env.settings();
    let plan = preview_execute(profile, &raw, "workflows", &request, T0)
        .unwrap()
        .unwrap();
    assert!(
        matches!(&plan.actions[..], [ExecutionAction::DispatchAgent(d)] if d.mode.as_deref() == Some("read-only"))
    );
    assert!(!db.exists());
    let task = try_execute(profile, &raw, "workflows", &request, T0)
        .unwrap()
        .unwrap();
    let projects = [(env.project_str(), "project".to_owned())];
    let owned = HashSet::from([task.task_id.clone()]);
    let get = json!({"action":"get", "taskId":task.task_id});
    assert!(jobs::service(profile, "tasks", &get).is_err());
    let (view, _) = jobs::broker_tasks(profile, &get, Some(&projects), "en", T0, &owned).unwrap();
    assert_eq!(view["task"]["rounds"][0]["state"], "starting");
    let sid = "s-1";
    env.write_json("state/sessions.json", &json!({
        "version":1,"sessions":[{"id":sid,"origin":"task","projectPath":env.project_str(),"agentId":"codex"}]
    }));
    let sessions = [(sid.to_owned(), "session".to_owned())];
    let create = |id| {
        artifacts::create_step_document(
            profile,
            &env.project_str(),
            id,
            "Plan",
            "## Safe",
            &projects,
            &sessions,
        )
    };
    assert_eq!(create("another").unwrap_err(), "invalid_session_id");
    let artifact = create(sid).unwrap();
    let document = artifacts::service(
        profile,
        &json!({"action":"read","id":artifact}),
        Some(sid),
        &projects,
        &sessions,
    )
    .unwrap();
    assert_eq!(document["detail"]["content"]["markdown"], "## Safe");

    let task_id = &task.task_id;
    let round = view["task"]["rounds"][0]["id"].as_str().unwrap();
    begin_dispatch(profile, task_id, round, sid, T0 + 1).unwrap();
    record_turn_started(profile, task_id, round, false, T0 + 2).unwrap();
    let report = |session: &str, args: Value| {
        report_tool(
            profile,
            &raw,
            task_id,
            round,
            session,
            args.as_object().unwrap(),
            T0 + 6,
        )
    };
    record_permission(profile, task_id, round, sid, true, T0 + 3).unwrap();
    assert_eq!(env.read_task(task_id)["needing"], true);
    assert_eq!(report(sid, json!({})).unwrap_err(), "conflict");
    record_permission(profile, task_id, round, sid, false, T0 + 4).unwrap();
    assert_eq!(env.read_task(task_id)["needing"], false);
    assert_eq!(report("another", json!({})).unwrap_err(), "conflict");
    assert_eq!(
        report(
            sid,
            json!({"waiting_for_user":"What next?", "note":"extra"})
        )
        .unwrap_err(),
        "invalid_request"
    );
    let question = report(sid, json!({"waiting_for_user":"What next?"})).unwrap();
    assert_eq!(question.reply["question"], "What next?");
    assert!(is_active_step_session(profile, sid).unwrap());
    let prompt = parse_step_session(
        &json!({"action":"promptStepSession","taskId":task_id,"sessionId":sid,"text":" Continue "}),
    )
    .unwrap();
    assert_eq!(prompt.text.as_deref(), Some("Continue"));
    record_turn_started(profile, task_id, round, true, T0 + 6).unwrap();
    assert!(
        report(
            sid,
            json!({"deliverables":[{"title":"Outside","path":"../profile/state/sessions.json"}]})
        )
        .is_err()
    );
    fs::write(env.project.join("result.txt"), "done").unwrap();
    let done = report(
        sid,
        json!({"artifact_id":artifact,"deliverables":[{"title":"Output","path":"result.txt"}]}),
    )
    .unwrap();
    assert_eq!(done.reply["state"], "done");
    assert!(
        matches!(&done.actions[..],[ExecutionAction::DispatchAgent(d)] if d.step_id == "review")
    );
    assert_eq!(report(sid, json!({})).unwrap_err(), "conflict");
    let (view, _) =
        jobs::broker_tasks(profile, &get, Some(&projects), "en", T0 + 7, &owned).unwrap();
    assert_eq!(
        view["task"]["rounds"][0]["document"]["artifactId"],
        artifact
    );
    assert_eq!(
        env.read_task(task_id)["rounds"][0]["deliverables"][0]["path"],
        env.project.join("result.txt").to_string_lossy().as_ref()
    );
    assert_eq!(view["task"]["deliverables"][0]["title"], "Output");
    assert!(view["task"]["deliverables"][0].get("path").is_none());
}

#[test]
fn preflight_enforces_approval_project_agent_role_and_unsupported_features_before_mutation() {
    let env = ExecTestEnv::new("preflight");
    let raw = env.settings();

    // Unapproved workflow rejected before any DB write.
    env.install_workflow("pending-wf", REVIEW_LOOP_YAML, false, false);
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "pending-wf",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Run task"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(env.task_count(), 0);

    // Disabled workflow rejected.
    env.install_workflow("disabled-wf", REVIEW_LOOP_YAML, true, true);
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "disabled-wf",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Run task"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // Approved workflow with missing role: check_roles detects missing + start blocks.
    env.install_workflow("feature", FEATURE_FLOW_YAML, true, false);
    let role_check = check_roles(
        env.profile(),
        &raw,
        &json!({ "action": "checkRoles", "workflowId": "feature" }),
    )
    .expect("check_roles succeeds locally");
    assert_eq!(role_check["missing"].as_array().unwrap().len(), 1);
    assert_eq!(role_check["missing"][0]["role"], json!("architect"));
    assert_eq!(role_check["missing"][0]["steps"][0]["id"], json!("plan"));

    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "feature",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Build feature"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(env.task_count(), 0);

    // Install role so workflow is otherwise valid.
    env.install_role("architect", ARCHITECT_ROLE_MD);

    // Unauthorized project path rejected.
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "feature",
                "projectPath": env.root.join("other").to_string_lossy(),
                "agentId": "codex",
                "text": "Build feature"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "project_unavailable"
    );

    // Fake agent and disabled agent rejected.
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "feature",
                "projectPath": env.project_str(),
                "agentId": "fake-agent",
                "text": "Build feature"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "agent_unavailable"
    );
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "feature",
                "projectPath": env.project_str(),
                "agentId": "deepseek",
                "text": "Build feature"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "agent_unavailable"
    );

    // Auth-required agent rejected.
    env.write_json(
        "state/agents.json",
        &json!({
            "version": 1,
            "agents": { "codex": { "signIn": "required" } }
        }),
    );
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "feature",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Build feature"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "auth_required"
    );
    let _ = fs::remove_file(env.profile().join("state/agents.json"));

    // Unsupported capabilities fail closed with domain errors BEFORE any mutation:
    // 1. Explicit worktree request
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "feature",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Build feature",
                "worktree": { "base": "main" }
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    // 2. Originating `from` session fails with invalid_session_id when absent, succeeds when active.
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "feature",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Build feature",
                "from": { "sessionId": "sess-1" }
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "invalid_session_id"
    );
    // 3. Remote step host
    let remote_yaml = r#"format: 2
name: Remote Flow
description: Runs remotely.
steps:
  - id: remote-step
    name: Remote Step
    mode: auto
    prompt: Run on build box.
    next: done
    options:
      host: build-box
"#;
    env.install_workflow("remote-wf", remote_yaml, true, false);
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "remote-wf",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Build remotely"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    // 4. Step allowed_paths
    let paths_yaml = r#"format: 2
name: Scoped Paths
description: Enforces allowed_paths.
steps:
  - id: edit
    name: Edit
    mode: auto
    prompt: Edit docs only.
    next: done
    options:
      allowed_paths: ["docs/"]
"#;
    env.install_workflow("paths-wf", paths_yaml, true, false);
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "paths-wf",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Update docs"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    // 5. Active hosting in settings and valid `from` session both work locally.
    env.write_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [{
                "id": "sess-1",
                "origin": "user",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "archivedAt": Value::Null
            }]
        }),
    );
    let mut hosted_raw = raw.clone();
    hosted_raw["hosting"] = json!({ "enabled": true });
    let hosted_started = start(
        env.profile(),
        &hosted_raw,
        &json!({
            "action": "start",
            "workflowId": "feature",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Build feature",
            "from": { "sessionId": "sess-1" }
        }),
        None,
        T0,
    )
    .expect("start with hosting enabled and known originating session");
    let stored = env.read_task(&hosted_started.task_id);
    assert_eq!(stored["from"]["sessionId"], json!("sess-1"));

    // 6. Wrong threads.db schema version returns unsupported_version.
    env.init_threads_db(19);
    assert_eq!(
        start(
            env.profile(),
            &raw,
            &json!({
                "action": "start",
                "workflowId": "feature",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Build feature"
            }),
            None,
            T0,
        )
        .unwrap_err(),
        "unsupported_version"
    );
}

#[test]
fn real_lifecycle_multi_step_role_document_review_sendback_and_person_input() {
    let env = ExecTestEnv::new("lifecycle");
    let raw = env.settings();
    env.install_workflow("feature", FEATURE_FLOW_YAML, true, false);
    env.install_role("architect", ARCHITECT_ROLE_MD);

    // Start task with `permissionMode: "auto"`.
    let started = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "feature",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "permissionMode": "auto",
            "text": "Build the workflow engine"
        }),
        None,
        T0,
    )
    .expect("start approved local workflow");

    assert_eq!(started.status, "running");
    assert_eq!(started.actions.len(), 1);
    let first_dispatch = match &started.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected DispatchAgent, got {other:?}"),
    };
    assert_eq!(first_dispatch.step_id, "plan");
    assert_eq!(first_dispatch.agent_id, "codex");
    // Step `options.permission: read-only` strictly narrows task `auto` policy to read-only/ask.
    assert!(first_dispatch.read_only);
    assert_eq!(first_dispatch.permission_level.as_deref(), Some("ask"));
    assert_eq!(first_dispatch.mode.as_deref(), Some("read-only"));
    // Role instructions and tools are attached.
    let role = first_dispatch.role.as_ref().expect("architect role");
    assert_eq!(role.title, "Architect");
    assert!(
        first_dispatch
            .prompt
            .contains("<kettu-role name=\"Architect\">")
    );
    assert!(first_dispatch.required_mcp.contains(&"github".to_owned()));
    assert!(
        first_dispatch
            .required_skills
            .contains(&"release-check".to_owned())
    );

    // Broker binds session & starts turn (idempotent on duplicate begin_dispatch).
    let b1 = begin_dispatch(
        env.profile(),
        &started.task_id,
        &first_dispatch.round_id,
        "sess-plan-1",
        T0 + 100,
    )
    .expect("begin_dispatch");
    assert_eq!(b1.reply["state"], json!("working"));
    let b2 = begin_dispatch(
        env.profile(),
        &started.task_id,
        &first_dispatch.round_id,
        "sess-plan-1",
        T0 + 150,
    )
    .expect("idempotent begin_dispatch");
    assert!(b2.events.is_empty());

    record_turn_started(
        env.profile(),
        &started.task_id,
        &first_dispatch.round_id,
        false,
        T0 + 200,
    )
    .expect("record_turn_started");

    // Agent finishes turn with a fenced report containing a markdown document draft.
    let doc_reply = "Drafted plan.\n```kettu-step-report\n{\n  \"outcome\": \"Done\",\n  \"note\": \"Plan ready\",\n  \"document\": { \"title\": \"Engine Plan\", \"content\": \"# Plan\\nDetails\" }\n}\n```";
    let ended1 = record_turn_ended(
        env.profile(),
        &raw,
        &started.task_id,
        &first_dispatch.round_id,
        TurnOutcome {
            output: Some(doc_reply.to_owned()),
            ..Default::default()
        },
        T0 + 300,
    )
    .expect("record_turn_ended emits PersistDocument");
    assert_eq!(ended1.actions.len(), 1);
    match &ended1.actions[0] {
        ExecutionAction::PersistDocument {
            title,
            content,
            session_id,
            ..
        } => {
            assert_eq!(title, "Engine Plan");
            assert!(content.contains("# Plan"));
            assert_eq!(session_id, "sess-plan-1");
        }
        other => panic!("expected PersistDocument, got {other:?}"),
    }

    // Broker persists artifact and reports verified DocumentRef -> round enters `reviewing`.
    let reported1 = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &first_dispatch.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Plan ready".to_owned()),
            document: Some(DocumentRef {
                artifact_id: "art-1".to_owned(),
                version: 1,
                title: "Engine Plan".to_owned(),
            }),
            ..Default::default()
        },
        T0 + 400,
    )
    .expect("report_step moves to reviewing");
    assert_eq!(reported1.reply["state"], json!("reviewing"));
    // Duplicate report_step on already reviewing round is idempotent.
    let dup = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &first_dispatch.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            ..Default::default()
        },
        T0 + 450,
    )
    .expect("idempotent report_step");
    assert_eq!(dup.reply["idempotent"], json!(true));

    // User sends review back -> dispatches round 2 reusing session with sent-back prompt.
    let sent_back = review(
        env.profile(),
        &raw,
        &started.task_id,
        &first_dispatch.round_id,
        false,
        Some("Add rollback details"),
        T0 + 500,
    )
    .expect("send back review");
    let plan_r2 = match &sent_back.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected DispatchAgent for round 2, got {other:?}"),
    };
    assert_eq!(plan_r2.step_id, "plan");
    assert_eq!(plan_r2.round_n, 2);
    assert_eq!(plan_r2.resume_session_id.as_deref(), Some("sess-plan-1"));
    assert!(plan_r2.is_followup);
    assert!(plan_r2.prompt.contains("Add rollback details"));

    begin_dispatch(
        env.profile(),
        &started.task_id,
        &plan_r2.round_id,
        "sess-plan-1",
        T0 + 600,
    )
    .unwrap();
    report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &plan_r2.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Added rollback section".to_owned()),
            document: Some(DocumentRef {
                artifact_id: "art-1".to_owned(),
                version: 2,
                title: "Engine Plan".to_owned(),
            }),
            ..Default::default()
        },
        T0 + 700,
    )
    .unwrap();

    // Approve round 2 -> advances to human `gate` step (`state == "person"`).
    let approved = review(
        env.profile(),
        &raw,
        &started.task_id,
        &plan_r2.round_id,
        true,
        None,
        T0 + 800,
    )
    .expect("approve review");
    assert!(approved.actions.is_empty());
    let persisted = env.read_task(&started.task_id);
    let gate_round = persisted["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["stepId"] == "gate")
        .expect("person gate round");
    assert_eq!(gate_round["state"], json!("person"));

    // User triggers input on `gate` -> dispatches `implement` with full task `auto` permission.
    let triggered = trigger_input(
        env.profile(),
        &raw,
        &started.task_id,
        "gate",
        None,
        Some("Proceed carefully"),
        Some("Approve"),
        None,
        T0 + 900,
    )
    .expect("trigger_input advances to implement");
    let impl_dispatch = match &triggered.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected implement DispatchAgent, got {other:?}"),
    };
    assert_eq!(impl_dispatch.step_id, "implement");
    assert!(!impl_dispatch.read_only);
    assert_eq!(impl_dispatch.permission_level.as_deref(), Some("auto"));
    assert_eq!(impl_dispatch.mode.as_deref(), Some("agent"));

    // Complete `implement` via structured turn output -> task ends `done`.
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &impl_dispatch.round_id,
        "sess-impl-1",
        T0 + 1000,
    )
    .unwrap();
    let done = record_turn_ended(
        env.profile(),
        &raw,
        &started.task_id,
        &impl_dispatch.round_id,
        TurnOutcome {
            output: Some(
                "All tests pass.\n```kettu-step-report\n{\"outcome\":\"Done\",\"note\":\"Verified\"}\n```"
                    .to_owned(),
            ),
            ..Default::default()
        },
        T0 + 1100,
    )
    .expect("finish implement");
    assert_eq!(done.status, "done");
    let final_task = env.read_task(&started.task_id);
    assert_eq!(final_task["status"], json!("done"));
    assert_eq!(final_task["end"], json!("done"));
    assert_eq!(final_task["endedAt"], json!(T0 + 1100));
}

#[test]
fn parallel_fanout_and_join_dispatch_across_lanes() {
    let env = ExecTestEnv::new("parallel");
    let raw = env.settings();
    env.install_workflow("par", PARALLEL_FLOW_YAML, true, false);

    let started = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "par",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Run parallel build"
        }),
        None,
        T0,
    )
    .unwrap();
    let split_d = match &started.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected split dispatch, got {other:?}"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &split_d.round_id,
        "s-split",
        T0 + 10,
    )
    .unwrap();

    // Completing `split` dispatches BOTH `backend` and `frontend` in parallel.
    let fanout = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &split_d.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Split ready".to_owned()),
            ..Default::default()
        },
        T0 + 20,
    )
    .unwrap();
    let dispatches: Vec<AgentDispatch> = fanout
        .actions
        .iter()
        .filter_map(|a| match a {
            ExecutionAction::DispatchAgent(d) => Some(d.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(dispatches.len(), 2);
    let backend = dispatches.iter().find(|d| d.step_id == "backend").unwrap();
    let frontend = dispatches.iter().find(|d| d.step_id == "frontend").unwrap();

    begin_dispatch(
        env.profile(),
        &started.task_id,
        &backend.round_id,
        "s-back",
        T0 + 30,
    )
    .unwrap();
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &frontend.round_id,
        "s-front",
        T0 + 30,
    )
    .unwrap();

    // Finishing `backend` alone keeps `verify` waiting until `frontend` finishes.
    let half = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &backend.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("API done".to_owned()),
            ..Default::default()
        },
        T0 + 40,
    )
    .unwrap();
    assert!(half.actions.is_empty());
    let mid = env.read_task(&started.task_id);
    assert_eq!(mid["waiting"][0]["stepId"], json!("verify"));

    // Finishing `frontend` unlocks join and dispatches `verify`.
    let joined = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &frontend.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("UI done".to_owned()),
            ..Default::default()
        },
        T0 + 50,
    )
    .unwrap();
    let verify_d = match &joined.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected verify dispatch, got {other:?}"),
    };
    assert_eq!(verify_d.step_id, "verify");

    begin_dispatch(
        env.profile(),
        &started.task_id,
        &verify_d.round_id,
        "s-verify",
        T0 + 60,
    )
    .unwrap();
    let done = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &verify_d.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Green".to_owned()),
            ..Default::default()
        },
        T0 + 70,
    )
    .unwrap();
    assert_eq!(done.status, "done");
}

#[test]
fn failures_reminders_send_back_limit_and_retry_recovery() {
    let env = ExecTestEnv::new("failures");
    let raw = env.settings();
    env.install_workflow("loop", REVIEW_LOOP_YAML, true, false);

    let started = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "loop",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Fix bug"
        }),
        None,
        T0,
    )
    .unwrap();
    let r1 = match &started.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected dispatch"),
    };

    // Dispatch launch failure -> stuck(start_failed) -> retry queues fresh round r2.
    let failed = fail_dispatch(
        env.profile(),
        &raw,
        &started.task_id,
        &r1.round_id,
        "spawn ENOENT",
        T0 + 10,
    )
    .unwrap();
    assert_eq!(failed.reply["state"], json!("stuck"));
    let retried = retry(
        env.profile(),
        &raw,
        &started.task_id,
        "work",
        Some(&r1.round_id),
        Some("Try again after fixing path"),
        T0 + 20,
    )
    .unwrap();
    let r2 = match &retried.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected new round dispatch, got {other:?}"),
    };
    assert_eq!(r2.round_n, 2);
    assert!(r2.prompt.contains("Try again after fixing path"));

    begin_dispatch(
        env.profile(),
        &started.task_id,
        &r2.round_id,
        "s-work-2",
        T0 + 30,
    )
    .unwrap();

    // Missing report: first turn sends reminder, second turn sticks as `no_report`.
    let rem = record_turn_ended(
        env.profile(),
        &raw,
        &started.task_id,
        &r2.round_id,
        TurnOutcome {
            output: Some("I finished editing.".to_owned()),
            ..Default::default()
        },
        T0 + 40,
    )
    .unwrap();
    assert_eq!(rem.reply["state"], json!("reminded"));
    assert!(matches!(
        rem.actions[0],
        ExecutionAction::SendMessage { .. }
    ));

    let stuck = record_turn_ended(
        env.profile(),
        &raw,
        &started.task_id,
        &r2.round_id,
        TurnOutcome {
            output: Some("Still forgot the fenced block.".to_owned()),
            ..Default::default()
        },
        T0 + 50,
    )
    .unwrap();
    assert_eq!(stuck.reply["state"], json!("stuck"));

    // Retry stuck(no_report) sends follow-up message to existing session and resumes working.
    let retry_msg = retry(
        env.profile(),
        &raw,
        &started.task_id,
        "work",
        Some(&r2.round_id),
        Some("Please emit the report block now"),
        T0 + 60,
    )
    .unwrap();
    assert!(matches!(
        retry_msg.actions[0],
        ExecutionAction::SendMessage { .. }
    ));

    // Now report `work` -> advances to `review`.
    let to_review = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &r2.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Implemented".to_owned()),
            ..Default::default()
        },
        T0 + 70,
    )
    .unwrap();
    let rev1 = match &to_review.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected review dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &rev1.round_id,
        "s-rev-1",
        T0 + 80,
    )
    .unwrap();

    // First send-back (limit is 1) succeeds -> dispatches `work` round 3.
    let sb1 = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &rev1.round_id,
        StepReportInput {
            outcome: Some("Needs fixes".to_owned()),
            note: Some("Fix edge case".to_owned()),
            ..Default::default()
        },
        T0 + 90,
    )
    .unwrap();
    let w3 = match &sb1.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected work r3"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &w3.round_id,
        "s-work-2",
        T0 + 100,
    )
    .unwrap();
    let to_rev2 = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &w3.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Fixed".to_owned()),
            ..Default::default()
        },
        T0 + 110,
    )
    .unwrap();
    let rev2 = match &to_rev2.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected review r2"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &rev2.round_id,
        "s-rev-1",
        T0 + 120,
    )
    .unwrap();

    // Second send-back hits `send_back_limit` -> round becomes `stuck(send_back_limit)`.
    let hit_limit = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &rev2.round_id,
        StepReportInput {
            outcome: Some("Needs fixes".to_owned()),
            note: Some("One more issue".to_owned()),
            ..Default::default()
        },
        T0 + 130,
    )
    .unwrap();
    assert_eq!(hit_limit.reply["state"], json!("stuck"));
    let task_mid = env.read_task(&started.task_id);
    let rev2_rec = task_mid["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == rev2.round_id)
        .unwrap();
    assert_eq!(rev2_rec["stuck"]["reason"], json!("send_back_limit"));

    // Extending send-back limit resumes and dispatches `work` round 4.
    let extended =
        extend_send_back_limit(env.profile(), &raw, &started.task_id, "review", T0 + 140)
            .expect("extend_send_back_limit");
    let w4 = match &extended.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected work r4 dispatch, got {other:?}"),
    };
    assert_eq!(w4.step_id, "work");
    assert_eq!(w4.round_n, 4);
}

#[test]
fn circuit_breaker_cancellation_and_idempotency() {
    let env = ExecTestEnv::new("breaker-cancel");
    let raw = env.settings();
    env.install_workflow("loop", REVIEW_LOOP_YAML, true, false);

    // Start with `maxRounds: 1`: first step dispatches, second trips breaker.
    let started = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "loop",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "maxRounds": 1,
            "text": "Bounded run"
        }),
        None,
        T0,
    )
    .unwrap();
    let w1 = match &started.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &w1.round_id,
        "s-1",
        T0 + 10,
    )
    .unwrap();

    let tripped = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &w1.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Done work".to_owned()),
            ..Default::default()
        },
        T0 + 20,
    )
    .unwrap();
    assert!(tripped.actions.is_empty());
    let persisted = env.read_task(&started.task_id);
    assert_eq!(
        persisted["circuitBreaker"]["tripped"]["kind"],
        json!("max_rounds")
    );

    // Extending circuit breaker unpauses and dispatches `review`.
    let resumed = extend_circuit_breaker(
        env.profile(),
        &raw,
        &started.task_id,
        Some(2),
        None,
        false,
        Some("Allow review"),
        T0 + 120,
    )
    .unwrap();
    let rev1 = match &resumed.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected review dispatch after breaker extend, got {other:?}"),
    };
    assert_eq!(rev1.step_id, "review");
    let after_ext = env.read_task(&started.task_id);
    assert_eq!(after_ext["circuitBreaker"]["pausedMs"], json!(100));

    // Bind `review` session, then cancel -> emits CancelSession and settles task.
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &rev1.round_id,
        "s-rev-live",
        T0 + 130,
    )
    .unwrap();
    let cancelled = cancel(env.profile(), &started.task_id, T0 + 140).unwrap();
    assert_eq!(cancelled.status, "cancelled");
    assert_eq!(cancelled.actions.len(), 1);
    assert_eq!(
        cancelled.actions[0],
        ExecutionAction::CancelSession {
            task_id: started.task_id.clone(),
            round_id: rev1.round_id.clone(),
            session_id: "s-rev-live".to_owned(),
        }
    );

    // Second cancel is idempotent with zero actions and zero events.
    let cancelled_again = cancel(env.profile(), &started.task_id, T0 + 150).unwrap();
    assert_eq!(cancelled_again.status, "cancelled");
    assert!(cancelled_again.actions.is_empty());
    assert!(cancelled_again.events.is_empty());
    assert_eq!(cancelled_again.reply["idempotent"], json!(true));
}

#[test]
fn restart_recovery_requeues_starting_resumes_live_sticks_gone_and_honors_hold() {
    let env = ExecTestEnv::new("restart");
    let raw = env.settings();
    env.install_workflow("loop", REVIEW_LOOP_YAML, true, false);

    // Task A: crashed while `starting` (before begin_dispatch) -> recovered as DispatchAgent.
    let task_a = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "loop",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Task A starting"
        }),
        None,
        T0,
    )
    .unwrap();

    // Task B: crashed while `working` with a live session -> recovered with SendMessage resume.
    let task_b = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "loop",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Task B working live"
        }),
        None,
        T0 + 10,
    )
    .unwrap();
    let b_round = match &task_b.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.round_id.clone(),
        _ => panic!("expected dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &task_b.task_id,
        &b_round,
        "sess-b-live",
        T0 + 20,
    )
    .unwrap();

    // Task C: crashed while `working` with a gone session -> marked `stuck(session_gone)`.
    let task_c = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "loop",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Task C gone session"
        }),
        None,
        T0 + 30,
    )
    .unwrap();
    let c_round = match &task_c.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.round_id.clone(),
        _ => panic!("expected dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &task_c.task_id,
        &c_round,
        "sess-c-gone",
        T0 + 40,
    )
    .unwrap();

    // Task D: overdue duration breaker -> trips `max_duration` on restart and emits CancelSession.
    let task_d = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "loop",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "maxDurationMinutes": 1,
            "text": "Task D overdue"
        }),
        None,
        T0,
    )
    .unwrap();
    let d_round = match &task_d.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.round_id.clone(),
        _ => panic!("expected dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &task_d.task_id,
        &d_round,
        "sess-d-live",
        T0 + 50,
    )
    .unwrap();

    let mut live = HashSet::new();
    live.insert("sess-b-live".to_owned());
    live.insert("sess-d-live".to_owned());

    let report = recover_on_restart(
        env.profile(),
        &raw,
        RecoveryOptions {
            hold: false,
            live_sessions: Some(live.clone()),
        },
        T0 + 120_000,
    )
    .expect("recover_on_restart");

    assert!(report.recovered_tasks.contains(&task_a.task_id));
    assert!(report.recovered_tasks.contains(&task_b.task_id));
    assert!(report.recovered_tasks.contains(&task_c.task_id));
    assert!(report.recovered_tasks.contains(&task_d.task_id));

    assert!(report.actions.iter().any(|a| matches!(
        a,
        ExecutionAction::DispatchAgent(d) if d.task_id == task_a.task_id && d.step_id == "work"
    )));
    assert!(report.actions.iter().any(|a| matches!(
        a,
        ExecutionAction::SendMessage { task_id, session_id, .. }
            if task_id == &task_b.task_id && session_id == "sess-b-live"
    )));
    assert!(report.actions.iter().any(|a| matches!(
        a,
        ExecutionAction::CancelSession { task_id, session_id, .. }
            if task_id == &task_d.task_id && session_id == "sess-d-live"
    )));

    let c_after = env.read_task(&task_c.task_id);
    assert_eq!(c_after["rounds"][0]["state"], json!("stuck"));
    assert_eq!(
        c_after["rounds"][0]["stuck"]["reason"],
        json!("session_gone")
    );
    assert_eq!(c_after["rounds"][0]["sessionId"], Value::Null);

    let d_after = env.read_task(&task_d.task_id);
    assert_eq!(
        d_after["circuitBreaker"]["tripped"]["kind"],
        json!("max_duration")
    );

    // Hold mode settles Task A & Task B cleanly without emitting dispatches.
    let held = recover_on_restart(
        env.profile(),
        &raw,
        RecoveryOptions {
            hold: true,
            live_sessions: Some(live),
        },
        T0 + 121_000,
    )
    .expect("hold recovery");
    assert!(held.actions.is_empty());
    let a_held = env.read_task(&task_a.task_id);
    assert_eq!(a_held["rounds"][0]["state"], json!("stuck"));
    assert_eq!(
        a_held["rounds"][0]["stuck"]["reason"],
        json!("start_failed")
    );
    let b_held = env.read_task(&task_b.task_id);
    assert_eq!(b_held["rounds"][0]["state"], json!("stuck"));
    assert_eq!(b_held["rounds"][0]["stuck"]["reason"], json!("no_report"));

    // Subsequent recovery run on already settled stuck/paused tasks is an idempotent no-op.
    let noop = recover_on_restart(
        env.profile(),
        &raw,
        RecoveryOptions {
            hold: true,
            live_sessions: Some(HashSet::new()),
        },
        T0 + 122_000,
    )
    .expect("idempotent recovery");
    assert!(noop.recovered_tasks.is_empty());
    assert!(noop.actions.is_empty());
}

#[test]
fn permission_policy_clamps_plan_mode_and_never_widens() {
    let env = ExecTestEnv::new("perms");
    let raw = env.settings();
    let yaml = r#"format: 2
name: Perm Check
description: Verify step permission narrowing.
steps:
  - id: narrow
    name: Narrow
    mode: auto
    prompt: Edit files.
    next: done
    options:
      permission: accept-edits
"#;
    env.install_workflow("perm-wf", yaml, true, false);

    // Task starts in Codex collaboration plan mode -> clamped to `ask` (`read-only`),
    // and step cap `accept-edits` must NOT widen it above `ask`!
    let plan_start = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "perm-wf",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "options": { "collaboration_mode": "plan" },
            "text": "Check clamping"
        }),
        None,
        T0,
    )
    .unwrap();
    let d1 = match &plan_start.actions[0] {
        ExecutionAction::DispatchAgent(d) => d,
        _ => panic!("expected dispatch"),
    };
    assert_eq!(d1.permission_level.as_deref(), Some("ask"));
    assert_eq!(d1.mode.as_deref(), Some("read-only"));
    assert!(!d1.full_access);

    // Task starts with `full-access` -> step cap `accept-edits` narrows it to `workspace-write`.
    let full_start = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "perm-wf",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "permissionMode": "full-access",
            "text": "Check narrowing"
        }),
        None,
        T0 + 10,
    )
    .unwrap();
    let d2 = match &full_start.actions[0] {
        ExecutionAction::DispatchAgent(d) => d,
        _ => panic!("expected dispatch"),
    };
    assert_eq!(d2.permission_level.as_deref(), Some("accept-edits"));
    assert_eq!(d2.mode.as_deref(), Some("workspace-write"));
    assert!(!d2.full_access);
}

#[test]
fn workflows_service_wires_local_check_roles_and_keeps_start_delegated() {
    let env = ExecTestEnv::new("service-check-roles");
    let raw = env.settings();
    env.install_workflow("feature", FEATURE_FLOW_YAML, true, false);
    env.install_workflow("unapproved", FEATURE_FLOW_YAML, false, false);

    // Local approved workflow with missing role is answered natively via workflows::service.
    let missing = crate::desktop::workflows::service(
        env.profile(),
        &raw,
        "workflows",
        &json!({ "action": "checkRoles", "workflowId": "feature" }),
    )
    .expect("service checkRoles missing role");
    assert_eq!(missing["action"], json!("checkRoles"));
    assert_eq!(missing["missing"].as_array().unwrap().len(), 1);
    assert_eq!(missing["missing"][0]["role"], json!("architect"));
    assert_eq!(missing["unchecked"], json!([]));

    // Installing the role clears missing roles immediately.
    env.install_role("architect", ARCHITECT_ROLE_MD);
    let ok = crate::desktop::workflows::service(
        env.profile(),
        &raw,
        "workflows",
        &json!({ "action": "checkRoles", "workflowId": "feature" }),
    )
    .expect("service checkRoles satisfied");
    assert_eq!(ok["missing"], json!([]));

    // Inline text check works natively, and invalid workflow YAML returns empty lists (engine.ts parity).
    let invalid_text = crate::desktop::workflows::service(
        env.profile(),
        &raw,
        "workflows",
        &json!({ "action": "checkRoles", "text": "format: 2\nname: Bad\nsteps: []\n" }),
    )
    .expect("unparseable text checkRoles returns empty");
    assert_eq!(invalid_text["missing"], json!([]));
    assert_eq!(invalid_text["unchecked"], json!([]));

    // Unapproved workflowId is rejected with operation_restricted.
    assert_eq!(
        crate::desktop::workflows::service(
            env.profile(),
            &raw,
            "workflows",
            &json!({ "action": "checkRoles", "workflowId": "unapproved" }),
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // Missing workflowId returns not_found with zero side effects.
    assert_eq!(
        crate::desktop::workflows::service(
            env.profile(),
            &raw,
            "workflows",
            &json!({ "action": "checkRoles", "workflowId": "unknown-wf" }),
        )
        .unwrap_err(),
        "not_found"
    );

    // Role-bearing step targeting a remote host is reported in `unchecked`.
    let remote_checked = crate::desktop::workflows::service(
        env.profile(),
        &raw,
        "workflows",
        &json!({
            "action": "checkRoles",
            "workflowId": "feature",
            "stepOverrides": {
                "plan": { "agentId": "codex", "model": null, "effort": null, "host": "build-box" }
            }
        }),
    )
    .expect("remote role check reports unchecked host");
    assert_eq!(remote_checked["missing"], json!([]));
    assert_eq!(
        remote_checked["unchecked"],
        json!([{
            "host": "build-box",
            "why": "unsupported",
            "steps": [{ "id": "plan", "hostId": Value::Null, "host": "build-box" }]
        }])
    );

    // workflows::service never executes `start` directly (broker dispatches ExecutionOutcome).
    assert_eq!(
        crate::desktop::workflows::service(
            env.profile(),
            &raw,
            "workflows",
            &json!({
                "action": "start",
                "workflowId": "feature",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "text": "Start via service must route through broker"
            }),
        )
        .unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(env.task_count(), 0);
}

#[test]
fn readonly_permissions_and_status_helpers_report_truthful_state() {
    let env = ExecTestEnv::new("ro-status");
    let raw = env.settings();
    let cross_review_yaml = r#"format: 2
name: Cross Review
description: Build then review with distinct model.
steps:
  - id: build
    name: Build
    mode: auto
    prompt: Build feature.
    next: review
  - id: review
    name: Review
    mode: auto
    prompt: Review build.
    next: done
    options:
      review_of: [build]
"#;
    env.install_workflow("cross", cross_review_yaml, true, false);

    // Pure permission helpers match src/shared/permission-modes.ts.
    assert_eq!(mode_option_id("codex"), Some("mode"));
    assert_eq!(mode_option_id("droid"), Some("autonomy_level"));
    assert_eq!(mode_option_id("unknown-agent"), None);

    let narrowed = resolve_step_permission_mode(
        Some("full-access"),
        None,
        Some("accept-edits"),
        "codex",
        true,
    );
    assert_eq!(narrowed.permission_level.as_deref(), Some("accept-edits"));
    assert_eq!(narrowed.mode.as_deref(), Some("workspace-write"));
    assert!(!narrowed.read_only);

    let ro_perm =
        resolve_step_permission_mode(Some("auto"), None, Some("read-only"), "codex", true);
    assert!(ro_perm.read_only);
    assert_eq!(ro_perm.mode.as_deref(), Some("read-only"));

    // Empty profile reports no active tasks or sessions.
    assert!(active_task_ids(env.profile()).unwrap().is_empty());
    assert!(!has_open_task_of(env.profile(), "sess-none").unwrap());
    assert!(!is_active_step_session(env.profile(), "sess-none").unwrap());
    assert!(allows_auto_fallback(env.profile(), &raw, "sess-none", "codex", "gpt-5").unwrap());

    // Start an auto-pool task and bind `build` session.
    let started = start(
        env.profile(),
        &raw,
        &json!({
            "action": "start",
            "workflowId": "cross",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "autoAgent": true,
            "options": { "model": "gpt-5" },
            "stepModel": {
                "mode": "auto",
                "pool": [
                    { "agentId": "codex", "model": "gpt-5" },
                    { "agentId": "claude-code", "model": "claude-sonnet-4" }
                ]
            },
            "text": "Ship cross-reviewed change"
        }),
        None,
        T0,
    )
    .unwrap();
    let build_dispatch = match &started.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected build dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &build_dispatch.round_id,
        "sess-build-1",
        T0 + 10,
    )
    .unwrap();

    assert_eq!(
        active_task_ids(env.profile()).unwrap(),
        vec![started.task_id.clone()]
    );
    assert!(has_open_task_of(env.profile(), "sess-build-1").unwrap());
    assert!(is_active_step_session(env.profile(), "sess-build-1").unwrap());

    // Auto fallback honors pool membership and disabled agents.
    assert!(
        allows_auto_fallback(
            env.profile(),
            &raw,
            "sess-build-1",
            "claude-code",
            "claude-sonnet-4"
        )
        .unwrap()
    );
    assert!(
        !allows_auto_fallback(env.profile(), &raw, "sess-build-1", "codex", "not-in-pool").unwrap()
    );
    assert!(
        !allows_auto_fallback(env.profile(), &raw, "sess-build-1", "deepseek", "ds-1").unwrap()
    );

    // Complete `build` -> `review` starts; cross-review blocks codex/gpt-5 until allowSharedReview.
    let to_review = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &build_dispatch.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Built".to_owned()),
            ..Default::default()
        },
        T0 + 20,
    )
    .unwrap();
    let review_dispatch = match &to_review.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected review dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &review_dispatch.round_id,
        "sess-review-1",
        T0 + 30,
    )
    .unwrap();
    assert!(!allows_auto_fallback(env.profile(), &raw, "sess-review-1", "codex", "gpt-5").unwrap());
    assert!(
        allows_auto_fallback(
            env.profile(),
            &raw,
            "sess-review-1",
            "claude-code",
            "claude-sonnet-4"
        )
        .unwrap()
    );

    // allowSharedReview lifts cross-review collision for `review`.
    try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "allowSharedReview",
            "taskId": started.task_id,
            "stepId": "review"
        }),
        T0 + 40,
    )
    .expect("allowSharedReview")
    .expect("execution outcome");
    assert!(allows_auto_fallback(env.profile(), &raw, "sess-review-1", "codex", "gpt-5").unwrap());

    // Cancelling ends open-task and active-step status cleanly.
    cancel(env.profile(), &started.task_id, T0 + 50).unwrap();
    assert!(active_task_ids(env.profile()).unwrap().is_empty());
    assert!(!has_open_task_of(env.profile(), "sess-review-1").unwrap());
    assert!(!is_active_step_session(env.profile(), "sess-review-1").unwrap());
}

#[test]
fn preflight_and_try_execute_classify_non_execution_host_only_and_directive_ownership() {
    let env = ExecTestEnv::new("preflight-wire");
    let raw = env.settings();
    env.install_workflow("feature", FEATURE_FLOW_YAML, true, false);
    env.install_role("architect", ARCHITECT_ROLE_MD);

    let input_first_yaml = r#"format: 2
name: Human First
description: Starts with human input gate.
steps:
  - id: ask
    name: Ask
    mode: input
    prompt: Provide scope.
    input:
      required: true
    next: done
"#;
    env.install_workflow("human-first", input_first_yaml, true, false);

    // Non-execution actions return Ok(None) from both preflight_execute and try_execute.
    for (svc, payload) in [
        ("workflows", json!({ "action": "list" })),
        (
            "workflows",
            json!({ "action": "checkRoles", "workflowId": "feature" }),
        ),
        ("tasks", json!({ "action": "list" })),
        (
            "tasks",
            json!({ "action": "get", "taskId": "t-0123456789ab" }),
        ),
        (
            "tasks",
            json!({ "action": "update", "taskId": "t-0123456789ab", "unread": false }),
        ),
        (
            "tasks",
            json!({ "action": "delete", "taskId": "t-0123456789ab", "confirmed": true }),
        ),
        (
            "tasks",
            json!({ "action": "checkRoles", "workflowId": "feature" }),
        ),
        ("settings", json!({ "action": "workflowSettings" })),
        ("inbox", json!({ "action": "list" })),
    ] {
        assert!(!is_execution_action(
            svc,
            payload["action"].as_str().unwrap()
        ));
        assert_eq!(
            preflight_execute_at(env.profile(), &raw, svc, &payload, T0).unwrap(),
            None,
            "expected None preflight for {svc}.{payload}"
        );
        assert!(
            try_execute(env.profile(), &raw, svc, &payload, T0)
                .unwrap()
                .is_none(),
            "expected None try_execute for {svc}.{payload}"
        );
    }

    // Execution actions validate strictly and return precise domain errors before mutation.
    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "tasks",
            &json!({ "action": "runLocal", "taskId": "t-0123456789ab", "stepId": "plan", "extra": 1 }),
            T0,
        )
        .unwrap_err(),
        "unexpected_field"
    );
    for (req, expected) in [
        (
            json!({ "action": "runLocal", "taskId": "t-0123456789ab", "stepId": "plan" }),
            "not_found",
        ),
        (
            json!({ "action": "ignorePlanLimits", "taskId": "t-0123456789ab" }),
            "not_found",
        ),
        (
            json!({ "action": "overviewStep", "taskId": "t-0123456789ab", "stepId": "plan", "mode": "queue", "roundId": null, "text": "Hi" }),
            "not_found",
        ),
        (
            json!({ "action": "promptStepSession", "taskId": "t-0123456789ab", "sessionId": "s-1", "text": "Hi" }),
            "operation_restricted",
        ),
        (
            json!({ "action": "cancelStepSession", "taskId": "t-0123456789ab", "sessionId": "s-1" }),
            "operation_restricted",
        ),
    ] {
        assert!(is_execution_action(
            "tasks",
            req["action"].as_str().unwrap()
        ));
        assert_eq!(
            preflight_execute_at(env.profile(), &raw, "tasks", &req, T0).unwrap_err(),
            expected
        );
        assert_eq!(
            try_execute(env.profile(), &raw, "tasks", &req, T0).unwrap_err(),
            expected
        );
    }

    // Preflight for agent-first workflow predicts DispatchAgent + target_agents with ZERO DB writes.
    let start_agent_req = json!({
        "action": "start",
        "workflowId": "feature",
        "projectPath": env.project_str(),
        "agentId": "codex",
        "text": "Preflight agent start"
    });
    let pf_agent = preflight_execute_at(env.profile(), &raw, "workflows", &start_agent_req, T0)
        .expect("preflight start")
        .expect("execution preflight");
    assert!(pf_agent.may_emit_directives);
    assert_eq!(
        pf_agent.directive_kinds,
        vec![ExecutionDirectiveKind::DispatchAgent]
    );
    assert_eq!(pf_agent.target_agents, vec!["codex".to_owned()]);
    assert_eq!(env.task_count(), 0, "preflight must never write to SQLite");

    // Preflight for human-first workflow predicts NO directives with ZERO DB writes.
    let start_human_req = json!({
        "action": "start",
        "workflowId": "human-first",
        "projectPath": env.project_str(),
        "agentId": "codex",
        "text": "Preflight human start"
    });
    let pf_human = preflight_execute_at(env.profile(), &raw, "workflows", &start_human_req, T0)
        .expect("preflight human start")
        .expect("execution preflight");
    assert!(!pf_human.may_emit_directives);
    assert!(pf_human.directive_kinds.is_empty());
    assert!(pf_human.target_agents.is_empty());
    assert_eq!(env.task_count(), 0);

    // Pin-level project override fails closed with operation_restricted before any DB write.
    let step_proj_yaml = r#"format: 2
name: Step Project
description: Local step overridden with separate project path.
steps:
  - id: other
    name: Other
    mode: auto
    prompt: Work elsewhere.
    next: done
"#;
    env.install_workflow("step-proj", step_proj_yaml, true, false);
    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "workflows",
            &json!({
                "action": "start",
                "workflowId": "step-proj",
                "projectPath": env.project_str(),
                "agentId": "codex",
                "stepOverrides": {
                    "other": {
                        "agentId": "codex",
                        "model": null,
                        "effort": null,
                        "project": "/other/repo"
                    }
                },
                "text": "Should fail closed"
            }),
            T0,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(env.task_count(), 0);
}

#[test]
fn try_execute_task_wire_parity_cancellation_retry_collab_and_retrigger() {
    let env = ExecTestEnv::new("wire-parity");
    let raw = env.settings();
    let collab_flow_yaml = r#"format: 2
name: Collab Flow
description: Collab step followed by input gate and review loop.
limits:
  send_back: 1
steps:
  - id: collab
    name: Collaborate
    mode: collab
    prompt: Discuss approach.
    next: gate
  - id: gate
    name: Gate
    mode: input
    prompt: Pick path.
    input:
      required: true
      choices: [Proceed, Stop]
    branches:
      - label: Proceed
        to: verify
      - label: Stop
        end: dropped
  - id: verify
    name: Verify
    mode: auto
    prompt: Verify changes.
    branches:
      - label: Done
        end: done
      - label: Fix
        to: collab
"#;
    env.install_workflow("collab", collab_flow_yaml, true, false);

    // 1. Start via try_execute.
    let started = try_execute(
        env.profile(),
        &raw,
        "workflows",
        &json!({
            "action": "start",
            "workflowId": "collab",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Run collab workflow"
        }),
        T0,
    )
    .expect("start")
    .expect("outcome");
    assert_eq!(started.reply["action"], json!("start"));
    assert_eq!(started.events[0]["event"], json!("taskChanged"));
    let collab_r1 = match &started.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected DispatchAgent, got {other:?}"),
    };

    // 2. Bind session, ask question via report_step, then clearAsking via try_execute.
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &collab_r1.round_id,
        "sess-collab-1",
        T0 + 10,
    )
    .unwrap();
    // clearAsking rejects when round is not asking.
    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "tasks",
            &json!({
                "action": "clearAsking",
                "taskId": started.task_id,
                "stepId": "collab",
                "roundId": collab_r1.round_id,
                "confirmed": true
            }),
            T0 + 15,
        )
        .unwrap_err(),
        "conflict"
    );
    report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &collab_r1.round_id,
        StepReportInput {
            question: Some("Which target?".to_owned()),
            ..Default::default()
        },
        T0 + 20,
    )
    .unwrap();
    let cleared = try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "clearAsking",
            "taskId": started.task_id,
            "stepId": "collab",
            "roundId": collab_r1.round_id,
            "confirmed": true
        }),
        T0 + 25,
    )
    .unwrap()
    .unwrap();
    assert_eq!(cleared.reply["action"], json!("clearAsking"));
    assert!(matches!(
        cleared.actions[0],
        ExecutionAction::SendMessage { .. }
    ));

    // 3. completeStep on collab step cancels active working turn and advances to `gate`.
    let completed = try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "completeStep",
            "taskId": started.task_id,
            "stepId": "collab",
            "roundId": collab_r1.round_id,
            "note": "Agreed on design",
            "confirmed": true
        }),
        T0 + 30,
    )
    .unwrap()
    .unwrap();
    assert_eq!(completed.reply["action"], json!("completeStep"));
    assert_eq!(
        completed.actions[0],
        ExecutionAction::CancelSession {
            task_id: started.task_id.clone(),
            round_id: collab_r1.round_id.clone(),
            session_id: "sess-collab-1".to_owned(),
        }
    );

    // 4. triggerInput enforces valid choices & fails closed on non-empty attachments before mutation.
    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "tasks",
            &json!({
                "action": "triggerInput",
                "taskId": started.task_id,
                "stepId": "gate",
                "choice": "InvalidChoice"
            }),
            T0 + 35,
        )
        .unwrap_err(),
        "invalid_request"
    );
    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "tasks",
            &json!({
                "action": "triggerInput",
                "taskId": started.task_id,
                "stepId": "gate",
                "choice": "Proceed",
                "attachments": [{
                    "kind": "image",
                    "name": "shot.png",
                    "dataUrl": "data:image/png;base64,AAAA"
                }]
            }),
            T0 + 36,
        )
        .unwrap_err(),
        "operation_restricted"
    );
    let gated = try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "triggerInput",
            "taskId": started.task_id,
            "stepId": "gate",
            "choice": "Proceed",
            "text": "Go ahead",
            "attachments": [{ "kind": "file", "name": "spec.md", "path": "/tmp/spec.md" }]
        }),
        T0 + 40,
    )
    .unwrap()
    .unwrap();
    let stored_after_gate = env.read_task(&started.task_id);
    let gate_round = stored_after_gate["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["stepId"] == "gate")
        .expect("gate round");
    assert_eq!(
        gate_round["userInput"]["attachments"][0]["name"],
        json!("spec.md")
    );
    let verify_r1 = match &gated.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected verify DispatchAgent, got {other:?}"),
    };

    // 5. Launch failure -> retry requires exact latest stuck roundId on wire, then dispatches r2.
    fail_dispatch(
        env.profile(),
        &raw,
        &started.task_id,
        &verify_r1.round_id,
        "spawn failed",
        T0 + 50,
    )
    .unwrap();
    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "tasks",
            &json!({
                "action": "retry",
                "taskId": started.task_id,
                "stepId": "verify"
            }),
            T0 + 55,
        )
        .unwrap_err(),
        "conflict"
    );
    let retried = try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "retry",
            "taskId": started.task_id,
            "stepId": "verify",
            "roundId": verify_r1.round_id,
            "note": "Retry verify"
        }),
        T0 + 60,
    )
    .unwrap()
    .unwrap();
    assert_eq!(retried.reply["action"], json!("retry"));
    let verify_r2 = match &retried.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected verify r2 dispatch, got {other:?}"),
    };

    // 6. Complete verify -> task ends `done`, then retriggerStep reopens and dispatches again.
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &verify_r2.round_id,
        "sess-verify-2",
        T0 + 70,
    )
    .unwrap();
    let ended = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &verify_r2.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Verified".to_owned()),
            ..Default::default()
        },
        T0 + 80,
    )
    .unwrap();
    assert_eq!(ended.status, "done");

    // Stale expectedRoundId rejected with conflict.
    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "tasks",
            &json!({
                "action": "retriggerStep",
                "taskId": started.task_id,
                "stepId": "verify",
                "expectedRoundId": verify_r1.round_id,
                "text": "Run again",
                "confirmed": true
            }),
            T0 + 85,
        )
        .unwrap_err(),
        "conflict"
    );
    let retriggered = try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "retriggerStep",
            "taskId": started.task_id,
            "stepId": "verify",
            "expectedRoundId": verify_r2.round_id,
            "text": "Re-verify after tweak",
            "confirmed": true
        }),
        T0 + 90,
    )
    .unwrap()
    .unwrap();
    assert_eq!(retriggered.reply["action"], json!("retriggerStep"));
    assert_eq!(retriggered.status, "running");
    let verify_r3 = match &retriggered.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected verify r3 dispatch, got {other:?}"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &verify_r3.round_id,
        "sess-verify-3",
        T0 + 95,
    )
    .unwrap();

    // 7. Preflight cancel predicts CancelSession without cancelling; wire cancel requires confirmed: true,
    // emits CancelSession, and rejects a second cancel with conflict (live-tasks.ts parity).
    let cancel_req = json!({
        "action": "cancel",
        "taskId": started.task_id,
        "confirmed": true
    });
    let pf_cancel = preflight_execute_at(env.profile(), &raw, "tasks", &cancel_req, T0 + 100)
        .unwrap()
        .unwrap();
    assert!(pf_cancel.may_emit_directives);
    assert_eq!(
        pf_cancel.directive_kinds,
        vec![ExecutionDirectiveKind::CancelSession]
    );
    assert_eq!(env.read_task(&started.task_id)["status"], json!("running"));

    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "tasks",
            &json!({ "action": "cancel", "taskId": started.task_id, "confirmed": false }),
            T0 + 101,
        )
        .unwrap_err(),
        "invalid_request"
    );
    let cancelled = try_execute(env.profile(), &raw, "tasks", &cancel_req, T0 + 105)
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.status, "cancelled");
    assert_eq!(
        cancelled.actions,
        vec![ExecutionAction::CancelSession {
            task_id: started.task_id.clone(),
            round_id: verify_r3.round_id.clone(),
            session_id: "sess-verify-3".to_owned(),
        }]
    );
    assert_eq!(
        try_execute(env.profile(), &raw, "tasks", &cancel_req, T0 + 110).unwrap_err(),
        "conflict"
    );
}

#[test]
fn send_back_limit_blocks_reopen_round_and_succeeds_via_extend_send_back_limit_wire() {
    let env = ExecTestEnv::new("send-back-wire");
    let raw = env.settings();
    env.install_workflow("loop", REVIEW_LOOP_YAML, true, false);

    let started = try_execute(
        env.profile(),
        &raw,
        "workflows",
        &json!({
            "action": "start",
            "workflowId": "loop",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Test send-back wire"
        }),
        T0,
    )
    .unwrap()
    .unwrap();
    let w1 = match &started.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected work dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &w1.round_id,
        "s-w1",
        T0 + 10,
    )
    .unwrap();
    let to_r1 = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &w1.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Done".to_owned()),
            ..Default::default()
        },
        T0 + 20,
    )
    .unwrap();
    let r1 = match &to_r1.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected review dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &r1.round_id,
        "s-r1",
        T0 + 30,
    )
    .unwrap();
    let back1 = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &r1.round_id,
        StepReportInput {
            outcome: Some("Needs fixes".to_owned()),
            note: Some("Fix 1".to_owned()),
            ..Default::default()
        },
        T0 + 40,
    )
    .unwrap();
    let w2 = match &back1.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected work r2"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &w2.round_id,
        "s-w1",
        T0 + 50,
    )
    .unwrap();
    let to_r2 = report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &w2.round_id,
        StepReportInput {
            outcome: Some("Done".to_owned()),
            note: Some("Fixed 1".to_owned()),
            ..Default::default()
        },
        T0 + 60,
    )
    .unwrap();
    let r2 = match &to_r2.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected review r2"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &r2.round_id,
        "s-r1",
        T0 + 70,
    )
    .unwrap();
    report_step(
        env.profile(),
        &raw,
        &started.task_id,
        &r2.round_id,
        StepReportInput {
            outcome: Some("Needs fixes".to_owned()),
            note: Some("Fix 2".to_owned()),
            ..Default::default()
        },
        T0 + 80,
    )
    .unwrap();

    // reopenRound must NOT bypass send_back_limit (live-tasks.ts parity -> operation_restricted).
    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "tasks",
            &json!({
                "action": "reopenRound",
                "taskId": started.task_id,
                "stepId": "review",
                "roundId": r2.round_id,
                "confirmed": true
            }),
            T0 + 85,
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // extendSendBackLimit returns action: "extendSendBackLimit" and dispatches work r3.
    let extended = try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "extendSendBackLimit",
            "taskId": started.task_id,
            "stepId": "review"
        }),
        T0 + 90,
    )
    .unwrap()
    .unwrap();
    assert_eq!(extended.reply["action"], json!("extendSendBackLimit"));
    assert!(matches!(
        extended.actions.first(),
        Some(ExecutionAction::DispatchAgent(d)) if d.step_id == "work" && d.round_n == 3
    ));
}

#[test]
fn single_writer_serializes_concurrent_notes_and_racing_cancellations() {
    let env = ExecTestEnv::new("single-writer");
    let raw = env.settings();
    env.install_workflow("loop", REVIEW_LOOP_YAML, true, false);

    let started = try_execute(
        env.profile(),
        &raw,
        "workflows",
        &json!({
            "action": "start",
            "workflowId": "loop",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Concurrent single-writer test"
        }),
        T0,
    )
    .unwrap()
    .unwrap();
    let w1 = match &started.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        _ => panic!("expected dispatch"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &w1.round_id,
        "sess-concurrent",
        T0 + 10,
    )
    .unwrap();

    // 8 concurrent note writers must all commit without lost updates.
    let profile = env.profile().to_path_buf();
    let task_id = started.task_id.clone();
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for idx in 0..8 {
            let p = profile.clone();
            let r = raw.clone();
            let tid = task_id.clone();
            handles.push(s.spawn(move || {
                try_execute(
                    &p,
                    &r,
                    "tasks",
                    &json!({
                        "action": "note",
                        "taskId": tid,
                        "text": format!("Note #{idx}")
                    }),
                    T0 + 20 + idx as i64,
                )
            }));
        }
        for handle in handles {
            let outcome = handle
                .join()
                .expect("note thread panicked")
                .expect("note commit succeeded")
                .expect("note outcome present");
            assert_eq!(outcome.reply["action"], json!("note"));
            assert_eq!(outcome.actions.len(), 1);
            assert!(matches!(
                outcome.actions[0],
                ExecutionAction::SendMessage { .. }
            ));
        }
    });

    let persisted = env.read_task(&started.task_id);
    let notes = persisted["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 8, "all 8 concurrent notes must be persisted");
    for idx in 0..8 {
        let expected = format!("Note #{idx}");
        assert!(
            notes
                .iter()
                .any(|n| n["text"].as_str() == Some(expected.as_str())),
            "missing persisted note {expected}"
        );
    }

    // 4 racing wire cancellations: exactly 1 succeeds with CancelSession, 3 get conflict.
    let mut succeeded = 0usize;
    let mut conflicts = 0usize;
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for idx in 0..4 {
            let p = profile.clone();
            let r = raw.clone();
            let tid = task_id.clone();
            handles.push(s.spawn(move || {
                try_execute(
                    &p,
                    &r,
                    "tasks",
                    &json!({
                        "action": "cancel",
                        "taskId": tid,
                        "confirmed": true
                    }),
                    T0 + 100 + idx as i64,
                )
            }));
        }
        for handle in handles {
            match handle.join().expect("cancel thread panicked") {
                Ok(Some(outcome)) => {
                    succeeded += 1;
                    assert_eq!(outcome.status, "cancelled");
                    assert_eq!(outcome.actions.len(), 1);
                    assert!(matches!(
                        outcome.actions[0],
                        ExecutionAction::CancelSession { .. }
                    ));
                }
                Err("conflict") => conflicts += 1,
                other => panic!("unexpected cancel race outcome: {other:?}"),
            }
        }
    });
    assert_eq!(succeeded, 1, "exactly one concurrent cancel must win");
    assert_eq!(conflicts, 3, "other concurrent cancels must see conflict");
}

#[test]
fn run_local_ignore_plan_limits_overview_step_and_session_helpers() {
    let env = ExecTestEnv::new("local-escapes-overview");
    let raw = env.settings();
    let simple_yaml = r#"format: 2
name: Simple Flow
description: Single agent step.
steps:
  - id: work
    name: Work
    mode: auto
    prompt: Do the work.
    next: done
"#;
    env.install_workflow("simple", simple_yaml, true, false);

    let started = try_execute(
        env.profile(),
        &raw,
        "workflows",
        &json!({
            "action": "start",
            "workflowId": "simple",
            "projectPath": env.project_str(),
            "agentId": "codex",
            "text": "Run task"
        }),
        T0,
    )
    .unwrap()
    .unwrap();
    let first = match &started.actions[0] {
        ExecutionAction::DispatchAgent(d) => d.clone(),
        other => panic!("expected DispatchAgent, got {other:?}"),
    };
    begin_dispatch(
        env.profile(),
        &started.task_id,
        &first.round_id,
        "s-work-1",
        T0 + 1,
    )
    .unwrap();
    record_turn_started(
        env.profile(),
        &started.task_id,
        &first.round_id,
        false,
        T0 + 2,
    )
    .unwrap();

    // `overviewStep` in `queue` mode emits SendMessage for an active working step.
    let queued = try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "overviewStep",
            "taskId": started.task_id,
            "stepId": "work",
            "mode": "queue",
            "roundId": first.round_id,
            "text": "Check edge cases too"
        }),
        T0 + 5,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        queued.reply,
        json!({
            "action": "overviewStep",
            "taskId": started.task_id,
            "stepId": "work",
            "mode": "queue"
        })
    );
    assert!(matches!(
        &queued.actions[..],
        [ExecutionAction::SendMessage { session_id, text, .. }]
            if session_id == "s-work-1" && text == "Check edge cases too"
    ));

    // Wrong mode for an active working step rejects with conflict.
    assert_eq!(
        try_execute(
            env.profile(),
            &raw,
            "tasks",
            &json!({
                "action": "overviewStep",
                "taskId": started.task_id,
                "stepId": "work",
                "mode": "retrigger",
                "roundId": first.round_id,
                "text": "Cannot retrigger while queueable"
            }),
            T0 + 6,
        )
        .unwrap_err(),
        "conflict"
    );

    // Mark the live round as limit-paused, then clear via `ignorePlanLimits`.
    {
        let mut conn = store::open_threads_rw(env.profile()).unwrap();
        let mut task = store::load_task(&conn, &started.task_id).unwrap().unwrap();
        task["rounds"][0]["limited"] = json!({ "at": T0 + 7, "detail": "quota" });
        store::save_task(&mut conn, &task).unwrap();
    }
    let resumed = try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "ignorePlanLimits",
            "taskId": started.task_id,
            "stepId": "work",
            "note": "Use extra credits"
        }),
        T0 + 8,
    )
    .unwrap()
    .unwrap();
    assert!(matches!(
        &resumed.actions[..],
        [ExecutionAction::SendMessage { session_id, text, .. }]
            if session_id == "s-work-1" && text.contains("Use extra credits")
    ));
    let after_limit = env.read_task(&started.task_id);
    assert_eq!(after_limit["ignorePlanLimits"], json!(true));
    assert_eq!(after_limit["rounds"][0]["limited"], Value::Null);

    // Simulate a stuck remote round and recover it locally via `runLocal`.
    {
        let mut conn = store::open_threads_rw(env.profile()).unwrap();
        let mut task = store::load_task(&conn, &started.task_id).unwrap().unwrap();
        task["rounds"][0]["state"] = json!("stuck");
        task["rounds"][0]["hostId"] = json!("remote-box");
        store::save_task(&mut conn, &task).unwrap();
    }
    let local_res = try_execute(
        env.profile(),
        &raw,
        "tasks",
        &json!({
            "action": "runLocal",
            "taskId": started.task_id,
            "stepId": "work"
        }),
        T0 + 10,
    )
    .unwrap()
    .unwrap();
    assert!(
        local_res
            .actions
            .iter()
            .any(|a| matches!(a, ExecutionAction::DispatchAgent(d) if d.step_id == "work"))
    );
    let after_local = env.read_task(&started.task_id);
    assert_eq!(after_local["pins"]["work"]["host"], Value::Null);

    // `session_source` resolves persisted task session metadata and rejects cross-task access.
    env.write_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [{
                "id": "s-work-1",
                "origin": "task",
                "archivedAt": Value::Null,
                "task": { "taskId": started.task_id, "stepId": "work", "roundId": first.round_id }
            }]
        }),
    );
    let found = session_source(env.profile(), &started.task_id, "work", "s-work-1")
        .unwrap()
        .expect("session source found");
    assert_eq!(found["taskId"], json!(started.task_id));
    assert_eq!(
        session_source(env.profile(), "other-task", "work", "s-work-1").unwrap_err(),
        "operation_restricted"
    );
    assert_eq!(
        session_source(env.profile(), &started.task_id, "work", "missing-sid").unwrap(),
        None
    );

    // `default_safe_step_mode` returns rank-1 safe defaults for ranked harnesses and None for external.
    assert_eq!(default_safe_step_mode("codex"), Some("read-only"));
    assert_eq!(default_safe_step_mode("claude-code"), Some("default"));
    assert_eq!(default_safe_step_mode("droid"), Some("normal"));
    assert_eq!(default_safe_step_mode("fake-agent"), None);
}
