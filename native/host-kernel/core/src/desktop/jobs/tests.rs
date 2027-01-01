use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{clear_profile_state, service, service_with_events};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

const NOW: i64 = 1_781_524_800_000;

struct TempProfile {
    dir: PathBuf,
}

impl TempProfile {
    fn new(label: &str) -> Self {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kettu-jobs-test-{}-{}-{}",
            std::process::id(),
            label,
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp profile dir");
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, content).expect("write test file");
    }

    fn write_json(&self, rel: &str, val: &Value) {
        self.write(rel, &serde_json::to_string_pretty(val).unwrap());
    }

    fn read_json(&self, rel: &str) -> Value {
        let raw = fs::read_to_string(self.dir.join(rel)).expect("read json");
        serde_json::from_str(&raw).expect("parse json")
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        clear_profile_state(&self.dir);
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn create_threads_db(p: &TempProfile) -> Connection {
    fs::create_dir_all(p.path().join("state")).unwrap();
    let conn = Connection::open(p.path().join("state/threads.db")).unwrap();
    conn.execute_batch(
        "PRAGMA user_version = 20;
         CREATE TABLE threads (
           session_id TEXT PRIMARY KEY,
           agent_id TEXT NOT NULL,
           acp_session_id TEXT NOT NULL,
           session_json TEXT NOT NULL,
           next_pos INTEGER NOT NULL
         );
         CREATE TABLE entries (
           session_id TEXT NOT NULL,
           pos INTEGER NOT NULL,
           turn INTEGER,
           entry_id TEXT,
           kind TEXT NOT NULL,
           json TEXT NOT NULL,
           PRIMARY KEY (session_id, pos)
         );
         CREATE TABLE workflow_tasks (
           task_id TEXT PRIMARY KEY,
           project_path TEXT NOT NULL,
           status TEXT NOT NULL,
           updated_at INTEGER NOT NULL,
           json TEXT NOT NULL
         ) STRICT, WITHOUT ROWID;",
    )
    .unwrap();
    conn
}

fn insert_task(conn: &Connection, task: &Value) {
    conn.execute(
        "INSERT INTO workflow_tasks (task_id, project_path, status, updated_at, json) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            task["id"].as_str().unwrap(),
            task["projectPath"].as_str().unwrap(),
            task["status"].as_str().unwrap(),
            task["updatedAt"].as_i64().unwrap(),
            serde_json::to_string(task).unwrap(),
        ],
    )
    .unwrap();
}

fn sample_task(
    id: &str,
    status: &str,
    project_path: &str,
    updated_at: i64,
    workflow_id: &str,
    workflow_hash: &str,
    step_session_id: Option<&str>,
) -> Value {
    let rounds = match step_session_id {
        Some(sid) => json!([
            {
                "id": "r-1",
                "stepId": "plan",
                "n": 1,
                "state": if status == "running" { "working" } else { "done" },
                "by": { "agentId": "codex", "model": "gpt-5", "effort": "high" },
                "pickedBy": { "kind": "first" },
                "reason": null,
                "sessionId": sid,
                "lane": "main",
                "queuedAt": updated_at - 5000,
                "startedAt": updated_at - 4000,
                "endedAt": if status == "running" { Value::Null } else { json!(updated_at - 1000) },
                "outcome": if status == "running" { Value::Null } else { json!("ready") },
                "note": "Plan drafted",
                "document": { "artifactId": "art-1", "version": 2, "title": "Design Doc" },
                "deliverables": [
                    { "kind": "file", "title": "Spec", "detail": "Updated", "path": "/repo/spec.md" },
                    { "kind": "link", "title": "Build", "detail": null, "url": "https://ci.example.com/1" },
                    { "kind": "link", "title": "Secret", "detail": null, "url": "https://user:pass@ci.example.com/2" }
                ],
                "sentBack": null,
                "retryNote": null,
                "stuck": null,
                "asking": false,
                "merge": null,
                "reminded": false,
                "turned": true,
                "picks": null,
                "reviewShared": false
            }
        ]),
        None => json!([]),
    };

    json!({
        "id": id,
        "projectPath": project_path,
        "title": "Build native jobs",
        "text": "Implement tasks and inbox",
        "workflowId": workflow_id,
        "workflowName": "Ship Feature",
        "workflowSource": "agent",
        "workflowHash": workflow_hash,
        "workflow": {
            "format": 2,
            "name": "Ship Feature",
            "shortName": "Ship",
            "description": "End-to-end feature flow",
            "locales": {
                "zh-CN": {
                    "name": "交付功能",
                    "shortName": "交付",
                    "steps": { "plan": "规划方案", "approve": "人工确认" },
                    "outcomes": { "plan": { "ready": "已就绪" } }
                }
            },
            "sendBackLimit": 3,
            "steps": [
                {
                    "id": "plan",
                    "name": "Plan",
                    "prompt": "Draft the plan",
                    "by": "agent",
                    "handIn": "document",
                    "youReview": false,
                    "hint": null,
                    "reviewOf": [],
                    "tools": { "mcp": [], "skills": [] },
                    "outcomes": [
                        { "name": "ready", "to": ["approve"], "end": null, "limit": null },
                        { "name": "redo", "to": ["plan"], "end": null, "limit": 2 }
                    ]
                },
                {
                    "id": "approve",
                    "name": "Approve",
                    "prompt": "Confirm release",
                    "by": "you",
                    "handIn": "outcome",
                    "youReview": false,
                    "hint": null,
                    "reviewOf": [],
                    "tools": { "mcp": [], "skills": [] },
                    "outcomes": [
                        { "name": "ship", "to": [], "end": "done", "limit": null }
                    ]
                }
            ]
        },
        "first": { "agentId": "codex", "options": {} },
        "pins": {},
        "status": status,
        "end": if status == "done" { json!("done") } else { Value::Null },
        "rounds": rounds,
        "waiting": [],
        "lanes": [
            {
                "id": "main",
                "parent": null,
                "worktree": { "path": project_path, "branch": "feat/jobs", "base": "main", "baseOid": "abc" },
                "base": null,
                "state": "open",
                "createdAt": updated_at - 6000
            }
        ],
        "arrows": { "plan/ready": 1 },
        "extra": {},
        "ahead": {},
        "notes": [{ "at": updated_at - 2000, "text": "Keep it focused" }],
        "ending": null,
        "needing": false,
        "from": { "sessionId": "origin-sess" },
        "pinnedAt": null,
        "archivedAt": null,
        "unread": true,
        "createdAt": updated_at - 6000,
        "updatedAt": updated_at,
        "endedAt": if status == "running" { Value::Null } else { json!(updated_at) }
    })
}

fn sample_inbox_item(
    id: &str,
    session_id: &str,
    kind: &str,
    render_kind: &str,
    status: &str,
    created_at: i64,
    task_id: Option<&str>,
) -> Value {
    let mut obj = json!({
        "id": id,
        "sessionId": session_id,
        "sender": if let Some(tid) = task_id {
            json!({ "kind": "task", "id": tid })
        } else {
            json!({ "kind": "session", "id": session_id })
        },
        "kind": kind,
        "renderKind": render_kind,
        "title": format!("Item {id}"),
        "taskTitle": "Task title",
        "createdAt": created_at,
        "updatedAt": created_at,
        "unread": status == "open",
        "status": status,
        "agentId": "codex",
        "projectPath": "/work/repo"
    });
    if let Some(tid) = task_id {
        obj["taskId"] = json!(tid);
    }
    if status == "done" {
        obj["done"] = json!({
            "answer": "archive",
            "at": created_at + 100,
            "label": "Archived",
            "outcome": "Archived"
        });
    }
    obj
}

fn write_migrated_inbox(p: &TempProfile, items: Vec<Value>, muted: Vec<Value>) {
    p.write_json(
        "state/agent-inbox.json",
        &json!({
            "version": 1,
            "items": items,
            "muted": muted,
            "legacyAutoReportsArchivedAt": NOW - 10_000,
            "inboxOnlySentCleanedAt": NOW - 10_000,
        }),
    );
}

#[test]
fn empty_profile_answers_automatic_tasks_and_inbox_lists_and_layout() {
    let missing = std::env::temp_dir().join(format!(
        "kettu-jobs-missing-{}-{}",
        std::process::id(),
        TEST_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let tasks = service(&missing, "tasks", &json!({ "action": "list" })).unwrap();
    assert_eq!(tasks["action"], "list");
    assert_eq!(tasks["tasks"], json!([]));
    assert!(tasks["revision"].as_u64().unwrap() >= 1);

    let inbox = service(
        &missing,
        "inbox",
        &json!({ "action": "list", "status": "all" }),
    )
    .unwrap();
    assert_eq!(inbox["action"], "list");
    assert_eq!(inbox["status"], "all");
    assert_eq!(inbox["items"], json!([]));
    assert_eq!(inbox["muted"], json!([]));

    // Unknown service returns unsupported_op.
    assert_eq!(
        service(&missing, "workflows", &json!({ "action": "list" })),
        Err("unsupported_op")
    );

    // Overview layout round-trip requires overviewLayout before saveOverviewLayout.
    let p = TempProfile::new("layout");
    assert_eq!(
        service(
            p.path(),
            "inbox",
            &json!({ "action": "saveOverviewLayout", "inbox": true, "watermark": 10, "dismissed": [] })
        ),
        Err("conflict")
    );
    let initial = service(p.path(), "inbox", &json!({ "action": "overviewLayout" })).unwrap();
    assert_eq!(
        initial,
        json!({ "available": true, "layout": { "inbox": false, "watermark": 0, "dismissed": [] } })
    );
    assert_eq!(
        service(
            p.path(),
            "inbox",
            &json!({
                "action": "saveOverviewLayout",
                "inbox": true,
                "watermark": 42,
                "dismissed": ["wait:session:s1", "sum:ibx-1"]
            })
        )
        .unwrap(),
        json!({ "available": true })
    );
    let reread = service(p.path(), "inbox", &json!({ "action": "overviewLayout" })).unwrap();
    assert_eq!(reread["layout"]["inbox"], true);
    assert_eq!(reread["layout"]["watermark"], 42);
    assert_eq!(
        reread["layout"]["dismissed"],
        json!(["wait:session:s1", "sum:ibx-1"])
    );
    // Reject invalid dismissed prefix.
    assert_eq!(
        service(
            p.path(),
            "inbox",
            &json!({
                "action": "saveOverviewLayout",
                "inbox": true,
                "watermark": 42,
                "dismissed": ["bad:prefix"]
            })
        ),
        Err("invalid_request")
    );
}

#[test]
fn tasks_sqlite_list_get_localization_saved_workflow_and_step_session() {
    let p = TempProfile::new("tasks-read");
    let conn = create_threads_db(&p);

    let wf_yaml = "format: 2\nname: Saved Ship Flow\nsteps:\n  - id: plan\n";
    let mut hasher = Sha256::new();
    hasher.update(wf_yaml.as_bytes());
    let wf_hash = format!("{:x}", hasher.finalize());
    p.write("workflows/saved-ship.yaml", wf_yaml);
    p.write_json(
        "state/workflows.json",
        &json!({
            "version": 2,
            "entries": {
                "saved-ship": {
                    "source": "user",
                    "origin": null,
                    "addedAt": NOW - 5000,
                    "approved": wf_hash,
                    "enabled": true
                }
            },
            "pins": {},
            "suggest": true,
            "autoPick": { "agents": {}, "pool": null }
        }),
    );

    p.write_json(
        "state/projects.json",
        &json!({
            "version": 1,
            "projects": [
                { "path": "/work/authorized", "name": "authorized", "addedAt": 1, "lastOpenedAt": 2 },
                { "path": "/work/archived", "name": "archived", "addedAt": 1, "lastOpenedAt": 2, "archivedAt": 100 }
            ]
        }),
    );
    p.write_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                {
                    "id": "step-sess-1",
                    "agentId": "codex",
                    "title": "Plan step",
                    "updatedAt": NOW - 1000,
                    "task": { "taskId": "t-000000000001", "stepId": "plan", "roundId": "r-1" },
                    "pullRequests": ["https://github.com/org/repo/pull/7"]
                }
            ]
        }),
    );
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            "step-sess-1",
            0,
            1,
            "e1",
            "user",
            r#"{"kind":"user","id":"e1","content":[{"type":"text","text":"Draft plan"}],"at":100}"#
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            "step-sess-1",
            1,
            1,
            "e2",
            "agent",
            r#"{"kind":"agent","id":"e2","markdown":"Here is the plan.","streaming":false,"at":200}"#
        ],
    )
    .unwrap();

    let t1 = sample_task(
        "t-000000000001",
        "done",
        "/work/authorized",
        NOW - 100,
        "draft:abcdefgh2345",
        &wf_hash,
        Some("step-sess-1"),
    );
    let t2 = sample_task(
        "t-000000000002",
        "cancelled",
        "/work/archived",
        NOW - 500,
        "custom-wf",
        &wf_hash,
        None,
    );
    insert_task(&conn, &t1);
    insert_task(&conn, &t2);
    drop(conn);

    // List orders newest updatedAt first and strips unauthorized/archived projectPath.
    let (list, events) = service_with_events(
        p.path(),
        "tasks",
        &json!({ "action": "list" }),
        None,
        "zh-CN",
        NOW,
    )
    .unwrap();
    assert!(events.is_empty());
    let tasks = list["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0]["id"], "t-000000000001");
    assert_eq!(tasks[0]["projectPath"], "/work/authorized");
    assert_eq!(tasks[0]["projectName"], "authorized");
    assert_eq!(tasks[0]["workflowShortName"], "交付");
    assert_eq!(tasks[0]["steps"][0]["displayName"], "规划方案");
    assert_eq!(tasks[0]["edges"][0]["label"], "已就绪");
    assert_eq!(tasks[0]["edges"][1]["back"], true);
    assert_eq!(tasks[0]["edges"][1]["limit"], 2);
    assert_eq!(tasks[1]["id"], "t-000000000002");
    assert!(tasks[1].get("projectPath").is_none());
    assert_eq!(tasks[1]["projectName"], "archived");

    // Get returns localized view, deliverables (with credential URL stripped), and saved workflow.
    let (got, _) = service_with_events(
        p.path(),
        "tasks",
        &json!({ "action": "get", "taskId": "t-000000000001" }),
        None,
        "zh-CN",
        NOW,
    )
    .unwrap();
    let view = &got["task"];
    assert_eq!(view["workflowName"], "交付功能");
    assert_eq!(view["workflowSteps"][0]["name"], "规划方案");
    assert_eq!(view["steps"][0]["name"], "规划方案");
    assert_eq!(view["saveWorkflow"]["eligible"], true);
    assert_eq!(view["saveWorkflow"]["canPublish"], true);
    assert_eq!(view["saveWorkflow"]["saved"]["id"], "saved-ship");
    assert_eq!(view["saveWorkflow"]["saved"]["usable"], true);
    let delivs = view["deliverables"].as_array().unwrap();
    assert_eq!(delivs.len(), 4);
    assert_eq!(delivs[0]["kind"], "pull_request");
    assert_eq!(delivs[0]["url"], "https://github.com/org/repo/pull/7");
    assert_eq!(delivs[1]["kind"], "file");
    assert_eq!(delivs[2]["kind"], "link");
    assert_eq!(delivs[2]["url"], "https://ci.example.com/1");
    assert_eq!(delivs[3]["kind"], "document");
    assert_eq!(delivs[3]["artifactId"], "art-1");

    // Overview detail returns steps with retrigger mode on done task.
    let detail = service(
        p.path(),
        "tasks",
        &json!({ "action": "overviewDetail", "taskId": "t-000000000001" }),
    )
    .unwrap();
    assert_eq!(detail["action"], "overviewDetail");
    assert_eq!(detail["steps"][0]["id"], "plan");
    assert_eq!(detail["steps"][0]["mode"], "retrigger");

    // Sessions and step session transcript read enforce ownership.
    let sess_resp = service(
        p.path(),
        "tasks",
        &json!({ "action": "sessions", "taskId": "t-000000000001" }),
    )
    .unwrap();
    assert_eq!(sess_resp["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(sess_resp["sessions"][0]["id"], "step-sess-1");
    assert_eq!(sess_resp["sessions"][0]["status"], "closed");

    let transcript = service(
        p.path(),
        "tasks",
        &json!({
            "action": "readStepSession",
            "taskId": "t-000000000001",
            "sessionId": "step-sess-1"
        }),
    )
    .unwrap();
    assert_eq!(transcript["totalEntries"], 2);
    assert_eq!(transcript["entries"][0]["role"], "user");
    assert_eq!(transcript["entries"][1]["role"], "assistant");
    assert_eq!(
        service(
            p.path(),
            "tasks",
            &json!({
                "action": "readStepSession",
                "taskId": "t-000000000001",
                "sessionId": "other-sess"
            }),
        ),
        Err("not_found")
    );
}

#[test]
fn tasks_sqlite_update_pin_delete_and_cross_service_inbox_notifications() {
    let p = TempProfile::new("tasks-mutate");
    let conn = create_threads_db(&p);
    let wf_hash = "a".repeat(64);
    let t = sample_task(
        "t-0000000000aa",
        "done",
        "/work/repo",
        NOW - 2000,
        "my-wf",
        &wf_hash,
        None,
    );
    insert_task(&conn, &t);
    drop(conn);

    p.write_json(
        "state/workflows.json",
        &json!({
            "version": 2,
            "entries": {},
            "pins": { "my-wf": { "plan": { "agentId": "codex", "model": "gpt-5", "effort": null } } },
            "suggest": true,
            "autoPick": { "agents": {}, "pool": null }
        }),
    );
    p.write_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [{ "id": "s-task", "agentId": "codex", "updatedAt": NOW - 2000 }]
        }),
    );
    write_migrated_inbox(
        &p,
        vec![sample_inbox_item(
            "ibx-t1",
            "s-task",
            "report",
            "report",
            "open",
            NOW - 1500,
            Some("t-0000000000aa"),
        )],
        vec![],
    );

    // Pin step, then clear back to Auto (records ignoredWorkflowPins).
    let (pinned, pin_events) = service_with_events(
        p.path(),
        "tasks",
        &json!({
            "action": "pin",
            "taskId": "t-0000000000aa",
            "stepId": "plan",
            "pick": { "agentId": "claude-code", "model": "claude-sonnet-5-5", "effort": "medium" }
        }),
        None,
        "en",
        NOW,
    )
    .unwrap();
    assert_eq!(pinned["task"]["pins"]["plan"]["agentId"], "claude-code");
    assert_eq!(pin_events.len(), 1);
    assert_eq!(pin_events[0].0, "tasks");
    assert_eq!(pin_events[0].1["event"], "changed");

    // Person step cannot be pinned.
    assert_eq!(
        service(
            p.path(),
            "tasks",
            &json!({ "action": "pin", "taskId": "t-0000000000aa", "stepId": "approve", "pick": null })
        ),
        Err("conflict")
    );

    // Update: pin task, rename (no local step sessions so allowed), then archive (clears pin & resolves open inbox item).
    let (updated, _) = service_with_events(
        p.path(),
        "tasks",
        &json!({
            "action": "update",
            "taskId": "t-0000000000aa",
            "title": "Renamed Task",
            "pinned": true,
            "unread": false,
            "permissionMode": "auto"
        }),
        None,
        "en",
        NOW + 100,
    )
    .unwrap();
    assert_eq!(updated["task"]["title"], "Renamed Task");
    assert_eq!(updated["task"]["pinned"], true);
    assert_eq!(updated["task"]["unread"], false);
    assert_eq!(updated["task"]["permissionLevel"], "auto");

    let (archived, arch_events) = service_with_events(
        p.path(),
        "tasks",
        &json!({ "action": "update", "taskId": "t-0000000000aa", "archived": true }),
        None,
        "en",
        NOW + 200,
    )
    .unwrap();
    assert_eq!(archived["task"]["archived"], true);
    assert_eq!(archived["task"]["pinned"], false);
    assert!(arch_events.iter().any(|(svc, ev)| *svc == "inbox"
        && ev["item"]["id"] == "ibx-t1"
        && ev["item"]["status"] == "done"
        && ev["item"]["done"]["outcome"] == "Task archived"));
    assert!(
        arch_events
            .iter()
            .any(|(svc, ev)| *svc == "tasks" && ev["event"] == "changed")
    );

    // Delete removes SQLite row and task inbox items, emitting both removed events.
    assert_eq!(
        service(
            p.path(),
            "tasks",
            &json!({ "action": "delete", "taskId": "t-0000000000aa", "confirmed": false })
        ),
        Err("invalid_request")
    );
    let (deleted, del_events) = service_with_events(
        p.path(),
        "tasks",
        &json!({ "action": "delete", "taskId": "t-0000000000aa", "confirmed": true }),
        None,
        "en",
        NOW + 300,
    )
    .unwrap();
    assert_eq!(deleted["action"], "delete");
    assert_eq!(deleted["taskId"], "t-0000000000aa");
    assert!(
        del_events
            .iter()
            .any(|(svc, ev)| *svc == "tasks" && ev["event"] == "removed")
    );
    assert!(
        del_events
            .iter()
            .any(|(svc, ev)| *svc == "inbox" && ev["removedId"] == "ibx-t1")
    );

    let after_list = service(p.path(), "tasks", &json!({ "action": "list" })).unwrap();
    assert_eq!(after_list["tasks"], json!([]));
    let inbox_disk = p.read_json("state/agent-inbox.json");
    assert_eq!(inbox_disk["items"], json!([]));
}

#[test]
fn tasks_read_and_manage_running_tasks_and_reject_unsupported_live_actions() {
    let p = TempProfile::new("tasks-fail-closed");
    let conn = create_threads_db(&p);
    let wf_hash = "b".repeat(64);
    let running = sample_task(
        "t-000000000099",
        "running",
        "/work/repo",
        NOW,
        "wf-1",
        &wf_hash,
        Some("live-s1"),
    );
    insert_task(&conn, &running);
    drop(conn);
    p.write_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [{
                "id": "live-s1",
                "agentId": "codex",
                "updatedAt": NOW,
                "task": { "taskId": "t-000000000099", "stepId": "plan", "roundId": "r-1", "taskTitle": "Old" }
            }]
        }),
    );

    // Running tasks are readable natively without host fallback.
    let listed = service(p.path(), "tasks", &json!({ "action": "list" })).unwrap();
    assert_eq!(listed["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(listed["tasks"][0]["id"], "t-000000000099");

    // Pinning and renaming work natively (propagating taskTitle to sessions.json).
    let updated = service(
        p.path(),
        "tasks",
        &json!({ "action": "update", "taskId": "t-000000000099", "pinned": true, "title": "Renamed Live" }),
    )
    .unwrap();
    assert_eq!(updated["task"]["pinned"], true);
    assert_eq!(updated["task"]["title"], "Renamed Live");
    let sessions_disk = p.read_json("state/sessions.json");
    assert_eq!(
        sessions_disk["sessions"][0]["task"]["taskTitle"],
        "Renamed Live"
    );

    // Archiving or deleting a running task fails with conflict.
    assert_eq!(
        service(
            p.path(),
            "tasks",
            &json!({ "action": "update", "taskId": "t-000000000099", "archived": true })
        ),
        Err("conflict")
    );
    assert_eq!(
        service(
            p.path(),
            "tasks",
            &json!({ "action": "delete", "taskId": "t-000000000099", "confirmed": true })
        ),
        Err("conflict")
    );

    // Validation errors still fire before unsupported_op on workflow-execution actions.
    assert_eq!(
        service(
            p.path(),
            "tasks",
            &json!({ "action": "note", "taskId": "t-000000000099", "text": "   " })
        ),
        Err("empty_text")
    );
    assert_eq!(
        service(
            p.path(),
            "tasks",
            &json!({ "action": "note", "taskId": "t-000000000099", "text": "Continue" })
        ),
        Err("unsupported_op")
    );
    assert_eq!(
        service(
            p.path(),
            "tasks",
            &json!({ "action": "list", "extra": true })
        ),
        Err("unexpected_field")
    );

    // Pending profile recovery markers fail closed with profile_busy.
    p.write_json("update-resume.json", &json!({ "version": 1 }));
    assert_eq!(
        service(p.path(), "tasks", &json!({ "action": "list" })),
        Err("profile_busy")
    );
}

#[test]
fn inbox_pagination_mutations_silent_answers_and_sender_undo() {
    let p = TempProfile::new("inbox-full");
    p.write_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                { "id": "s-1", "agentId": "codex", "updatedAt": NOW - 5000, "unread": false },
                { "id": "s-2", "agentId": "codex", "updatedAt": NOW - 5000, "unread": false }
            ]
        }),
    );

    let mut default_chosen = sample_inbox_item(
        "ibx-dc",
        "s-1",
        "default_chosen",
        "pick",
        "open",
        NOW - 1000,
        None,
    );
    default_chosen["options"] = json!([
        { "id": "opt-a", "title": "Keep A", "recommended": true },
        { "id": "opt-b", "title": "Switch B" }
    ]);
    let hand_off = sample_inbox_item(
        "ibx-ho",
        "s-1",
        "hand_off",
        "question",
        "open",
        NOW - 2000,
        None,
    );
    let report = sample_inbox_item(
        "ibx-rp",
        "s-2",
        "report",
        "report",
        "open",
        NOW - 3000,
        None,
    );
    let done_item = sample_inbox_item(
        "ibx-dn",
        "s-2",
        "report",
        "report",
        "done",
        NOW - 4000,
        None,
    );
    let mut fake_item =
        sample_inbox_item("ibx-fk", "s-2", "report", "report", "open", NOW - 500, None);
    fake_item["agentId"] = json!("fake-agent");
    fake_item["harness"] = json!("fake-agent");

    write_migrated_inbox(
        &p,
        vec![default_chosen, hand_off, report, done_item, fake_item],
        vec![],
    );

    // Paginate 2 items per page.
    let (page1, _) = service_with_events(
        p.path(),
        "inbox",
        &json!({ "action": "list", "status": "all", "limit": 2 }),
        None,
        "en",
        NOW,
    )
    .unwrap();
    assert_eq!(page1["items"].as_array().unwrap().len(), 1); // fake-agent skipped from first 2 raw items
    assert_eq!(page1["items"][0]["id"], "ibx-dc");
    let cursor1 = page1["nextCursor"].as_str().unwrap().to_owned();

    // Wrong cursor fails with conflict.
    assert_eq!(
        service(
            p.path(),
            "inbox",
            &json!({ "action": "list", "status": "all", "limit": 2, "cursor": "open:1:wrong" })
        ),
        Err("conflict")
    );

    let (page2, _) = service_with_events(
        p.path(),
        "inbox",
        &json!({ "action": "list", "status": "all", "limit": 2, "cursor": cursor1 }),
        None,
        "en",
        NOW,
    )
    .unwrap();
    assert_eq!(page2["items"][0]["id"], "ibx-ho");
    assert_eq!(page2["items"][1]["id"], "ibx-rp");
    let cursor2 = page2["nextCursor"].as_str().unwrap().to_owned();

    let (page3, _) = service_with_events(
        p.path(),
        "inbox",
        &json!({ "action": "list", "status": "all", "limit": 2, "cursor": cursor2 }),
        None,
        "en",
        NOW,
    )
    .unwrap();
    assert_eq!(page3["items"][0]["id"], "ibx-dn");
    assert!(page3.get("nextCursor").is_none());

    // Snooze (`later`) open item, then reopen.
    let (snoozed, snooze_ev) = service_with_events(
        p.path(),
        "inbox",
        &json!({ "action": "later", "id": "ibx-ho", "until": NOW + 60_000 }),
        None,
        "en",
        NOW,
    )
    .unwrap();
    assert_eq!(snoozed["item"]["laterAt"], NOW + 60_000);
    assert_eq!(snoozed["item"]["unread"], false);
    assert_eq!(snooze_ev[0].1["event"], "changed");

    let (reopened, _) = service_with_events(
        p.path(),
        "inbox",
        &json!({ "action": "reopen", "id": "ibx-ho" }),
        None,
        "en",
        NOW + 10,
    )
    .unwrap();
    assert!(reopened["item"].get("laterAt").is_none());

    // Session-notifying answer (`hand_off` approve) is refused BEFORE mutating disk!
    assert_eq!(
        service_with_events(
            p.path(),
            "inbox",
            &json!({ "action": "answer", "id": "ibx-ho", "answer": "approve" }),
            None,
            "en",
            NOW + 20,
        ),
        Err("operation_restricted")
    );
    let disk_after_delegate = p.read_json("state/agent-inbox.json");
    let ho_on_disk = disk_after_delegate["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "ibx-ho")
        .unwrap();
    assert_eq!(ho_on_disk["status"], "open");

    // Silent answer (`default_chosen` approving recommended option) commits locally!
    let (answered, ans_ev) = service_with_events(
        p.path(),
        "inbox",
        &json!({
            "action": "answer",
            "id": "ibx-dc",
            "answer": { "option": "opt-a" },
            "expectedUpdatedAt": NOW - 1000
        }),
        None,
        "en",
        NOW + 30,
    )
    .unwrap();
    assert_eq!(answered["item"]["status"], "done");
    assert_eq!(answered["item"]["done"]["label"], "Kept the default");
    assert_eq!(answered["item"]["done"]["outcome"], "Kept the default");
    assert_eq!(ans_ev[0].1["item"]["id"], "ibx-dc");

    // Duplicate answer returns permission_already_answered.
    assert_eq!(
        service(
            p.path(),
            "inbox",
            &json!({ "action": "answer", "id": "ibx-dc", "answer": "approve" })
        ),
        Err("permission_already_answered")
    );

    // The store archives both reports. Only the real agent is projected to the desktop.
    let (arch_rep, _) = service_with_events(
        p.path(),
        "inbox",
        &json!({ "action": "archiveReports", "autoGeneratedOnly": false }),
        None,
        "en",
        NOW + 40,
    )
    .unwrap();
    assert_eq!(arch_rep["count"], 2);
    let persisted = std::fs::read(p.path().join("state/agent-inbox.json")).unwrap();
    let persisted = serde_json::from_slice::<Value>(&persisted).unwrap();
    let rows = persisted["items"].as_array().unwrap();
    for (id, status) in [("ibx-rp", "done"), ("ibx-fk", "done"), ("ibx-ho", "open")] {
        assert_eq!(
            rows.iter().find(|item| item["id"] == id).unwrap()["status"],
            status
        );
    }

    // Remove sender and restore within 8s undo window.
    let sender = json!({ "kind": "session", "id": "s-2" });
    let (removed, rem_ev) = service_with_events(
        p.path(),
        "inbox",
        &json!({ "action": "removeSender", "sender": sender }),
        None,
        "en",
        NOW + 50,
    )
    .unwrap();
    assert_eq!(removed["removedIds"].as_array().unwrap().len(), 3); // ibx-rp, ibx-dn, ibx-fk
    assert_eq!(rem_ev.len(), 3);

    let (restored, res_ev) = service_with_events(
        p.path(),
        "inbox",
        &json!({ "action": "restoreSender", "sender": sender }),
        None,
        "en",
        NOW + 1000,
    )
    .unwrap();
    assert_eq!(restored["items"].as_array().unwrap().len(), 2); // ibx-fk filtered on wire
    assert_eq!(res_ev.len(), 2);
}

#[test]
fn inbox_migrates_reconciles_and_syncs_session_read_state_natively() {
    let p = TempProfile::new("inbox-reconcile");
    p.write_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [{ "id": "s-1", "agentId": "codex", "updatedAt": NOW, "unread": true }]
        }),
    );
    // 1. Unmigrated non-empty file migrates natively on load and stamps both upgrade markers.
    let mut legacy_auto =
        sample_inbox_item("ibx-1", "s-1", "report", "report", "open", NOW - 10, None);
    legacy_auto["autoGenerated"] = json!(true);
    p.write_json(
        "state/agent-inbox.json",
        &json!({
            "version": 1,
            "items": [legacy_auto]
        }),
    );
    let listed = service(
        p.path(),
        "inbox",
        &json!({ "action": "list", "status": "all" }),
    )
    .unwrap();
    assert_eq!(listed["items"][0]["id"], "ibx-1");
    assert_eq!(listed["items"][0]["status"], "done");
    let migrated_disk = p.read_json("state/agent-inbox.json");
    assert!(
        migrated_disk["legacyAutoReportsArchivedAt"]
            .as_i64()
            .is_some()
    );
    assert!(migrated_disk["inboxOnlySentCleanedAt"].as_i64().is_some());

    // 2. Open item referencing a missing session is reconciled (removed) natively.
    write_migrated_inbox(
        &p,
        vec![sample_inbox_item(
            "ibx-missing",
            "missing-sess",
            "report",
            "report",
            "open",
            NOW,
            None,
        )],
        vec![],
    );
    p.write_json(
        "state/sessions.json",
        &json!({ "version": 1, "sessions": [] }),
    );
    let after_reconcile = service(
        p.path(),
        "inbox",
        &json!({ "action": "list", "status": "all" }),
    )
    .unwrap();
    assert_eq!(after_reconcile["items"], json!([]));
    assert_eq!(p.read_json("state/agent-inbox.json")["items"], json!([]));

    // 3. markAllRead clears unread in both agent-inbox.json and state/sessions.json natively.
    p.write_json(
        "state/sessions.json",
        &json!({
            "version": 1,
            "sessions": [{
                "id": "s-live",
                "agentId": "codex",
                "updatedAt": NOW,
                "lastViewedAt": 0,
                "unread": true,
                "manualUnread": true
            }]
        }),
    );
    write_migrated_inbox(
        &p,
        vec![sample_inbox_item(
            "ibx-2", "s-live", "report", "report", "open", NOW, None,
        )],
        vec![],
    );
    let marked = service(p.path(), "inbox", &json!({ "action": "markAllRead" })).unwrap();
    assert_eq!(marked["count"], 1);
    let inbox_disk = p.read_json("state/agent-inbox.json");
    assert_eq!(inbox_disk["items"][0]["unread"], false);
    let sessions_disk = p.read_json("state/sessions.json");
    assert_eq!(sessions_disk["sessions"][0]["unread"], false);
    assert!(sessions_disk["sessions"][0].get("manualUnread").is_none());
    assert_eq!(sessions_disk["sessions"][0]["lastViewedAt"], NOW);
}
