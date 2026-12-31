//! Focused protocol-shape tests for remote workspace create, context, requests,
//! prompt attachments, host mentions, and incremental session patch streaming.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

use crate::desktop::ssh::hub::{HubError, HubEvent};
use crate::transport::session::{HOST_FS_FEATURE, LOAD_FEATURE, PortError, PortErrorCode};

use super::{
    AGENT_UNAVAILABLE, INVALID_REQUEST, OPERATION_RESTRICTED, PROJECT_UNAVAILABLE,
    SESSION_NOT_STARTED, UNEXPECTED_FIELD, WorkspaceCapabilities, WorkspaceRpcChannel, Workspaces,
};

#[derive(Clone, Debug)]
struct CallRecord {
    method: String,
    params: Value,
}

type Responder = Arc<dyn Fn(&str, &Value) -> Result<Value, HubError> + Send + Sync + 'static>;

struct FakeChannel {
    host_id: String,
    generation: u64,
    active: AtomicBool,
    calls: Mutex<Vec<CallRecord>>,
    responder: Responder,
}

impl FakeChannel {
    fn new<F>(host_id: &str, generation: u64, responder: F) -> Arc<Self>
    where
        F: Fn(&str, &Value) -> Result<Value, HubError> + Send + Sync + 'static,
    {
        Arc::new(Self {
            host_id: host_id.to_owned(),
            generation,
            active: AtomicBool::new(true),
            calls: Mutex::new(Vec::new()),
            responder: Arc::new(responder),
        })
    }

    fn calls(&self) -> Vec<CallRecord> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn clear_calls(&self) {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

impl WorkspaceRpcChannel for FakeChannel {
    fn host_id(&self) -> &str {
        &self.host_id
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn request(
        &self,
        method: &str,
        params: Value,
        _timeout: Option<Duration>,
    ) -> Result<Value, HubError> {
        if !self.is_active() {
            return Err(HubError::NotOnline);
        }
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(CallRecord {
                method: method.to_owned(),
                params: params.clone(),
            });
        (self.responder)(method, &params)
    }

    fn notify(&self, _method: &str, _params: Value) -> Result<(), HubError> {
        Ok(())
    }

    fn terminal_request(
        &self,
        _method: &str,
        _params: Value,
        _timeout: Option<Duration>,
    ) -> Result<Value, HubError> {
        Err(HubError::OperationRestricted("unused"))
    }
}

fn linux_caps(host_id: &str) -> WorkspaceCapabilities {
    WorkspaceCapabilities {
        host_id: host_id.to_owned(),
        host_name: "Dev Linux".to_owned(),
        raw_platform: "linux".to_owned(),
        host_version: "2.1.0".to_owned(),
        via: Some("ssh".to_owned()),
        terminal_allowed: true,
        supports_load: true,
        supports_host_fs: true,
        supports_data_lane: true,
        features: vec![LOAD_FEATURE.to_owned(), HOST_FS_FEATURE.to_owned()],
        requires_host_fallback: false,
    }
}

fn rpc_internal(msg: &str) -> HubError {
    HubError::Rpc(PortError {
        code: PortErrorCode::Internal,
        message: msg.to_owned(),
        log: None,
        data: None,
    })
}

#[test]
fn create_flow_enforces_draft_project_scope_worktree_options_and_open_handoff() {
    let fail_open = Arc::new(AtomicBool::new(false));
    let fail_create = Arc::new(AtomicBool::new(false));
    let create_count = Arc::new(AtomicUsize::new(0));
    let fail_open_cl = Arc::clone(&fail_open);
    let fail_create_cl = Arc::clone(&fail_create);
    let create_count_cl = Arc::clone(&create_count);

    let ch = FakeChannel::new("host-lin", 1, move |method, params| match method {
        "projects.list" => Ok(json!([{
            "name": "repo",
            "path": "/home/alice/repo",
            "missing": false,
            "pinnedAt": null,
            "archivedAt": null,
            "repositories": [{ "git": true }]
        }])),
        "sessions.list" => Ok(json!([])),
        "agents.list" | "agents.check" => Ok(json!([
            { "id": "codex", "name": "Codex", "state": "ready", "registered": true }
        ])),
        "agents.options" => Ok(json!([{
            "agentId": "codex",
            "defaults": { "/home/alice/repo": { "model": "gpt-5" } },
            "config": [
                {
                    "id": "model",
                    "category": "model",
                    "value": "gpt-4",
                    "choices": [
                        { "value": "gpt-4", "name": "GPT-4" },
                        { "value": "gpt-5", "name": "GPT-5" }
                    ]
                },
                {
                    "id": "approval_mode",
                    "category": "mode",
                    "value": "asks",
                    "choices": [
                        { "value": "asks", "name": "Ask" },
                        { "value": "plan", "name": "Plan" }
                    ]
                }
            ]
        }])),
        "attachments.add" => {
            let rel = params["source"]["path"].as_str().unwrap_or("");
            let name = rel.rsplit('/').next().unwrap_or(rel);
            Ok(json!({
                "id": format!("att-{name}"),
                "type": "file",
                "name": name,
                "mimeType": "text/markdown",
                "size": 128,
                "sent": null,
                "thumb": null
            }))
        }
        "attachments.remove" => Ok(Value::Null),
        "sessions.create" => {
            let n = create_count_cl.fetch_add(1, Ordering::SeqCst) + 1;
            if fail_create_cl.load(Ordering::Acquire) {
                return Err(rpc_internal("create boom"));
            }
            let scratch = params["projectPath"].is_null();
            Ok(json!({
                "id": format!("sess-new-{n}"),
                "agentId": params["agentId"],
                "projectPath": if scratch { "" } else { params["projectPath"].as_str().unwrap_or("") },
                "scratch": scratch,
                "title": "New remote task",
                "status": "running",
                "origin": "user",
                "createdAt": 10_000,
                "updatedAt": 10_000,
                "permissionCount": 0,
                "pinnedAt": null,
                "archivedAt": null
            }))
        }
        "sessions.open" => {
            if fail_open_cl.load(Ordering::Acquire) {
                return Err(rpc_internal("open boom"));
            }
            let sid = params["sessionId"].as_str().unwrap_or("sess-new-1");
            Ok(json!({
                "session": {
                    "id": sid,
                    "agentId": "codex",
                    "projectPath": "/home/alice/repo",
                    "title": "New remote task",
                    "status": "running",
                    "origin": "user",
                    "createdAt": 10_000,
                    "updatedAt": 10_000,
                    "config": [],
                    "commands": [],
                    "queue": [],
                    "queuePaused": false
                },
                "entries": [
                    { "kind": "user", "id": "u-init", "content": [{ "type": "text", "text": "ship it" }] }
                ],
                "seq": 1,
                "older": null
            }))
        }
        "sessions.watch" | "sessions.show" | "sessions.unwatch" => Ok(Value::Null),
        _ => Err(rpc_internal("unexpected")),
    });

    let mut ws = Workspaces::new();
    let opened = ws
        .open_with_channel(
            Arc::clone(&ch) as Arc<dyn WorkspaceRpcChannel>,
            linux_caps("host-lin"),
            &json!({ "action": "open", "hostId": "host-lin", "generation": 1 }),
        )
        .unwrap();

    // 1. Create without prior checkagent fails closed with agent_unavailable and zero RPCs.
    ch.clear_calls();
    let no_draft = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "create", "epoch": 1,
                "project": "/home/alice/repo", "agent": "codex", "text": "hi"
            }
        }))
        .unwrap();
    assert_eq!(
        no_draft.notifications[0].to_wire_value()["frame"]["error"],
        AGENT_UNAVAILABLE
    );
    assert!(ch.calls().is_empty());

    // 2. Preview-only checkagent does NOT establish a creation draft.
    let _ = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "checkagent", "token": 1,
                "project": "/home/alice/repo", "agent": "codex", "preview": true
            }
        }))
        .unwrap();
    let still_no_draft = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "create", "epoch": 1,
                "project": "/home/alice/repo", "agent": "codex", "text": "hi"
            }
        }))
        .unwrap();
    assert_eq!(
        still_no_draft.notifications[0].to_wire_value()["frame"]["error"],
        AGENT_UNAVAILABLE
    );

    // 3. Establish real draft on row 1.
    let checked = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "checkagent", "token": 2,
                "project": "/home/alice/repo", "agent": "codex"
            }
        }))
        .unwrap();
    assert_eq!(
        checked.notifications[0].to_wire_value()["frame"]["agent"]["model"],
        "gpt-5"
    );

    // 4. Forged project path, bad worktree branch, and unknown model all fail before RPC.
    ch.clear_calls();
    let bad_proj = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "create", "epoch": 1,
                "project": "/etc/secret", "agent": "codex", "text": "hi"
            }
        }))
        .unwrap();
    assert_eq!(
        bad_proj.notifications[0].to_wire_value()["frame"]["error"],
        PROJECT_UNAVAILABLE
    );
    let bad_wt = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "create", "epoch": 1,
                "project": "/home/alice/repo", "agent": "codex",
                "worktree": { "base": "main", "branch": "feat.lock" },
                "text": "hi"
            }
        }))
        .unwrap();
    assert_eq!(
        bad_wt.notifications[0].to_wire_value()["frame"]["error"],
        INVALID_REQUEST
    );
    let bad_model = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "create", "epoch": 1,
                "project": "/home/alice/repo", "agent": "codex",
                "model": "forged-model", "text": "hi"
            }
        }))
        .unwrap();
    assert_eq!(
        bad_model.notifications[0].to_wire_value()["frame"]["error"],
        INVALID_REQUEST
    );
    assert!(ch.calls().is_empty());

    // 5. Failed sessions.create rolls back staged attachments via attachments.remove.
    fail_create.store(true, Ordering::Release);
    ch.clear_calls();
    let failed_create = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "create", "epoch": 1,
                "project": "/home/alice/repo", "agent": "codex",
                "text": "check docs",
                "attachments": [{ "kind": "file", "path": "README.md" }]
            }
        }))
        .unwrap();
    assert_eq!(
        failed_create.notifications[0].to_wire_value()["frame"]["op"],
        "failure"
    );
    let calls = ch.calls();
    assert!(calls.iter().any(|c| c.method == "attachments.add"));
    assert!(
        calls
            .iter()
            .any(|c| c.method == "attachments.remove" && c.params["id"] == "att-README.md")
    );

    // 6. Successful create with model, mode, worktree, hostMentions, terminalRefs, attachment.
    fail_create.store(false, Ordering::Release);
    ch.clear_calls();
    let created = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "create", "epoch": 1,
                "project": "/home/alice/repo", "agent": "codex",
                "model": "gpt-5", "mode": "plan",
                "worktree": { "base": "main", "branch": "feat/remote" },
                "text": "Inspect [@Build Box]",
                "hostMentions": [{
                    "marker": "[@Build Box]",
                    "hostId": "host-build",
                    "name": "Build Box",
                    "platform": "linux",
                    "status": "online"
                }],
                "terminalRefs": [{ "terminalId": "term-9", "name": "cargo test" }],
                "attachments": [{ "kind": "file", "path": "README.md" }]
            }
        }))
        .unwrap();
    assert_eq!(created.notifications.len(), 2);
    let created_frame = created.notifications[0].to_wire_value()["frame"].clone();
    assert_eq!(created_frame["op"], "created");
    assert_eq!(created_frame["id"], 1);
    let thread_frame = created.notifications[1].to_wire_value()["frame"].clone();
    assert_eq!(thread_frame["op"], "thread");
    assert_eq!(thread_frame["running"], true);
    assert_eq!(thread_frame["messages"][0]["kind"], "user");
    assert!(thread_frame["messages"][0]["anchor"].as_str().is_some());

    let create_call = ch
        .calls()
        .into_iter()
        .find(|c| c.method == "sessions.create")
        .unwrap();
    assert_eq!(create_call.params["options"]["model"], "gpt-5");
    assert_eq!(create_call.params["options"]["approval_mode"], "plan");
    assert_eq!(create_call.params["worktree"]["branch"], "feat/remote");
    let prompt_arr = create_call.params["prompt"].as_array().unwrap();
    assert_eq!(prompt_arr.len(), 3);
    assert!(
        prompt_arr[0]["text"]
            .as_str()
            .unwrap()
            .contains("`host`: `host-build`")
    );
    assert_eq!(prompt_arr[1]["ref"]["kind"], "terminal");
    assert_eq!(prompt_arr[1]["ref"]["terminalId"], "term-9");
    assert_eq!(prompt_arr[2]["ref"]["kind"], "attachment");
    assert_eq!(prompt_arr[2]["ref"]["attachment"]["id"], "att-README.md");

    // 7. Scratch session create with open failure emits `created` + open `failure` and never retries create.
    let _ = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 2, "op": "checkagent", "token": 3,
                "project": "", "agent": "codex"
            }
        }))
        .unwrap();
    let count_before = create_count.load(Ordering::SeqCst);
    fail_open.store(true, Ordering::Release);
    let open_fail_create = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 2, "op": "create", "epoch": 1,
                "project": "", "agent": "codex", "text": "scratch note"
            }
        }))
        .unwrap();
    assert_eq!(create_count.load(Ordering::SeqCst), count_before + 1);
    assert_eq!(open_fail_create.notifications.len(), 2);
    assert_eq!(
        open_fail_create.notifications[0].to_wire_value()["frame"]["op"],
        "created"
    );
    assert_eq!(
        open_fail_create.notifications[1].to_wire_value()["frame"]["op"],
        "failure"
    );
    assert_eq!(
        open_fail_create.notifications[1].to_wire_value()["frame"]["action"],
        "open"
    );
}

#[test]
fn prompt_and_queue_support_remote_attachments_mentions_terminal_refs_and_guards() {
    let fail_prompt = Arc::new(AtomicBool::new(false));
    let fail_prompt_cl = Arc::clone(&fail_prompt);

    let ch = FakeChannel::new("host-lin", 1, move |method, params| match method {
        "projects.list" => Ok(json!([{
            "name": "repo",
            "path": "/home/alice/repo",
            "missing": false,
            "pinnedAt": null,
            "archivedAt": null
        }])),
        "sessions.list" => Ok(json!([{
            "id": "sess-1",
            "agentId": "codex",
            "projectPath": "/home/alice/repo",
            "title": "Chat",
            "status": "running",
            "origin": "user",
            "createdAt": 1000,
            "updatedAt": 2000,
            "permissionCount": 0,
            "pinnedAt": null,
            "archivedAt": null
        }])),
        "agents.list" => Ok(json!([
            { "id": "codex", "name": "Codex", "state": "ready", "registered": true }
        ])),
        "sessions.open" => Ok(json!({
            "session": {
                "id": "sess-1",
                "agentId": "codex",
                "projectPath": "/home/alice/repo",
                "title": "Chat",
                "status": "running",
                "origin": "user",
                "createdAt": 1000,
                "updatedAt": 2000,
                "config": [],
                "commands": [],
                "queue": [],
                "queuePaused": false
            },
            "entries": [],
            "seq": 1,
            "older": null
        })),
        "sessions.watch" | "sessions.show" | "sessions.unwatch" | "sessions.steer" => {
            Ok(Value::Null)
        }
        "attachments.add" => {
            let rel = params["source"]["path"].as_str().unwrap_or("");
            let name = rel.rsplit('/').next().unwrap_or(rel);
            if rel == "bad-name.txt" {
                return Ok(json!({
                    "id": "att-bad",
                    "type": "file",
                    "name": "tampered.txt",
                    "mimeType": "text/plain",
                    "size": 10,
                    "sent": null,
                    "thumb": null
                }));
            }
            if rel == "src" {
                return Ok(json!({
                    "id": "att-folder",
                    "type": "folder",
                    "name": "src",
                    "mimeType": null,
                    "size": null,
                    "sent": null,
                    "thumb": null
                }));
            }
            Ok(json!({
                "id": format!("att-{name}"),
                "type": if name.ends_with(".png") { "image" } else { "file" },
                "name": name,
                "mimeType": if name.ends_with(".png") { "image/png" } else { "text/plain" },
                "size": 64,
                "sent": null,
                "thumb": params["thumb"]
            }))
        }
        "attachments.remove" => Ok(Value::Null),
        "sessions.prompt" => {
            if fail_prompt_cl.load(Ordering::Acquire) {
                Err(rpc_internal("prompt failed"))
            } else {
                Ok(Value::Null)
            }
        }
        "sessions.queue" => Ok(json!({ "itemId": "q-1" })),
        _ => Err(rpc_internal("unexpected")),
    });

    let mut ws = Workspaces::new();
    let opened = ws
        .open_with_channel(
            Arc::clone(&ch) as Arc<dyn WorkspaceRpcChannel>,
            linux_caps("host-lin"),
            &json!({ "action": "open", "hostId": "host-lin", "generation": 1 }),
        )
        .unwrap();
    let _ = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "open", "epoch": 1, "session": "sess-1" }
        }))
        .unwrap();

    // Sensitive file, local disk selection, and binary copy upload all fail closed with zero RPCs.
    ch.clear_calls();
    for (req, expected) in [
        (
            json!({
                "v": 1, "id": 1, "op": "prompt", "text": "",
                "attachments": [{ "kind": "file", "path": ".env.production" }]
            }),
            OPERATION_RESTRICTED,
        ),
        (
            json!({
                "v": 1, "id": 1, "op": "prompt", "text": "",
                "attachments": [{ "kind": "local", "localPath": "/tmp/a.txt", "size": 10, "modified": 1 }]
            }),
            OPERATION_RESTRICTED,
        ),
        (
            json!({
                "v": 1, "id": 1, "op": "prompt", "text": "",
                "attachments": [{ "kind": "copy", "name": "clip.txt", "data": "aGVsbG8=" }]
            }),
            OPERATION_RESTRICTED,
        ),
        (
            json!({
                "v": 1, "id": 1, "op": "prompt", "text": "check [@Off]",
                "hostMentions": [{
                    "marker": "[@Off]", "hostId": "h1", "name": "Off",
                    "platform": "linux", "status": "offline"
                }]
            }),
            INVALID_REQUEST,
        ),
    ] {
        let res = ws
            .send(&json!({
                "action": "send",
                "workspaceId": opened.workspace_id,
                "generation": 1,
                "request": req
            }))
            .unwrap();
        assert_eq!(
            res.notifications[0].to_wire_value()["frame"]["error"],
            expected
        );
    }
    assert!(ch.calls().is_empty());

    // Tampered attachment metadata triggers rollback of already staged attachments.
    ch.clear_calls();
    let tampered = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "prompt", "text": "",
                "attachments": [
                    { "kind": "folder", "path": "src" },
                    { "kind": "file", "path": "bad-name.txt" }
                ]
            }
        }))
        .unwrap();
    assert_eq!(
        tampered.notifications[0].to_wire_value()["frame"]["op"],
        "failure"
    );
    let calls = ch.calls();
    assert!(
        calls
            .iter()
            .any(|c| c.method == "attachments.remove" && c.params["id"] == "att-folder")
    );
    assert!(
        calls
            .iter()
            .any(|c| c.method == "attachments.remove" && c.params["id"] == "att-bad")
    );

    // Prompt with multiple colliding hostMentions + terminalRefs + image attachment succeeds.
    ch.clear_calls();
    let ok_prompt = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "prompt",
                "text": "Compare [@Box A] and [@Box B]",
                "hostMentions": [
                    {
                        "marker": "[@Box A]", "hostId": "h-a", "name": "Box",
                        "hostName": "box-a.internal", "platform": "linux", "status": "online"
                    },
                    {
                        "marker": "[@Box B]", "hostId": "h-b", "name": "Box",
                        "platform": "darwin", "status": "standby"
                    }
                ],
                "terminalRefs": [{ "terminalId": "t-1", "name": "bash" }],
                "attachments": [{
                    "kind": "image",
                    "path": "shot.png",
                    "thumb": "data:image/png;base64,iVBORw0KGgo="
                }]
            }
        }))
        .unwrap();
    assert_eq!(
        ok_prompt.notifications[0].to_wire_value()["frame"]["op"],
        "accepted"
    );
    let prompt_call = ch
        .calls()
        .into_iter()
        .find(|c| c.method == "sessions.prompt")
        .unwrap();
    let prompt_text = prompt_call.params["content"][0]["text"].as_str().unwrap();
    assert!(prompt_text.contains("Referenced computers"));
    assert!(prompt_text.contains("[@Box] (`host`: `h-a`"));
    assert!(prompt_text.contains("[@Box #2] (`host`: `h-b`"));
    assert_eq!(prompt_call.params["content"][1]["ref"]["kind"], "terminal");
    assert_eq!(
        prompt_call.params["content"][2]["ref"]["kind"],
        "attachment"
    );

    // Failed sessions.prompt rolls back staged attachment.
    fail_prompt.store(true, Ordering::Release);
    ch.clear_calls();
    let fail_res = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "prompt", "text": "",
                "attachments": [{ "kind": "file", "path": "notes.txt" }]
            }
        }))
        .unwrap();
    assert_eq!(
        fail_res.notifications[0].to_wire_value()["frame"]["op"],
        "failure"
    );
    assert!(
        ch.calls()
            .iter()
            .any(|c| c.method == "attachments.remove" && c.params["id"] == "att-notes.txt")
    );

    // Queue with now: true and quickReply: true steers when running.
    ch.clear_calls();
    let queued = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "queue", "token": 77,
                "now": true, "quickReply": true,
                "text": "focus tests",
                "attachments": [{ "kind": "folder", "path": "src" }]
            }
        }))
        .unwrap();
    assert_eq!(queued.notifications.len(), 1);
    assert_eq!(
        queued.notifications[0].to_wire_value()["frame"]["op"],
        "queued"
    );
    assert_eq!(
        queued.notifications[0].to_wire_value()["frame"]["entry"],
        "q-1"
    );
    assert!(
        ch.calls()
            .iter()
            .any(|c| c.method == "sessions.steer" && c.params["quickReply"] == true)
    );
}

#[test]
fn context_and_requests_enforce_preconditions_and_project_real_wire_shapes() {
    let fail_context = Arc::new(AtomicBool::new(false));
    let fail_overview = Arc::new(AtomicBool::new(false));
    let fail_context_cl = Arc::clone(&fail_context);
    let fail_overview_cl = Arc::clone(&fail_overview);

    let ch = FakeChannel::new("host-lin", 3, move |method, params| match method {
        "projects.list" => Ok(json!([{
            "name": "repo",
            "path": "/home/alice/repo",
            "missing": false,
            "pinnedAt": null,
            "archivedAt": null
        }])),
        "sessions.list" => Ok(json!([{
            "id": "sess-ctx",
            "agentId": "codex",
            "projectPath": "/home/alice/repo",
            "title": "Inspector test",
            "status": "ready",
            "origin": "user",
            "createdAt": 1000,
            "updatedAt": 2000,
            "permissionCount": 0,
            "pinnedAt": null,
            "archivedAt": null
        }])),
        "agents.list" => Ok(json!([
            { "id": "codex", "name": "Codex", "state": "ready", "registered": true }
        ])),
        "sessions.open" => Ok(json!({
            "session": {
                "id": "sess-ctx",
                "agentId": "codex",
                "projectPath": "/home/alice/repo",
                "title": "Inspector test",
                "status": "ready",
                "origin": "user",
                "createdAt": 1000,
                "updatedAt": 2000,
                "config": [],
                "commands": [],
                "queue": [],
                "queuePaused": false
            },
            "entries": [
                { "kind": "user", "id": "u1", "content": [{ "type": "text", "text": "Explain the parser" }] }
            ],
            "seq": 1,
            "older": null
        })),
        "sessions.watch" | "sessions.show" | "sessions.unwatch" => Ok(Value::Null),
        "sessions.context" => {
            if fail_context_cl.load(Ordering::Acquire) {
                Err(rpc_internal("ctx failed"))
            } else {
                Ok(json!({ "ignoredRaw": "secret-should-never-escape" }))
            }
        }
        "sessions.modelRequests" => {
            if params.get("before").and_then(Value::as_str) == Some("cursor-older-1") {
                return Ok(json!({
                    "source": "codex",
                    "before": null,
                    "latest": false,
                    "turns": [{
                        "id": "turn-0",
                        "index": 1,
                        "prompt": "Secret injected system prompt not in thread",
                        "startedAt": 1000,
                        "requests": [{
                            "id": "req-0",
                            "turnId": "turn-0",
                            "model": "gpt-5",
                            "sentAt": 1000,
                            "endedAt": 1200,
                            "status": "done",
                            "stop": "end_turn",
                            "records": 2,
                            "actions": [{ "kind": "tool", "label": "secret_internal_tool", "count": 1 }],
                            "tokens": { "input": 100, "cacheRead": 50, "cacheWrite": 0, "output": 20, "reasoning": 0 },
                            "sent": [{ "kind": "prompt", "label": "raw", "preview": "secret", "count": 1 }],
                            "received": [{ "kind": "text", "label": "raw", "preview": "secret", "count": 1 }]
                        }]
                    }]
                }));
            }
            Ok(json!({
                "source": "codex",
                "before": "cursor-older-1",
                "latest": true,
                "turns": [{
                    "id": "turn-1",
                    "index": 2,
                    "prompt": "Explain the parser",
                    "startedAt": 2000,
                    "requests": [{
                        "id": "req-1",
                        "turnId": "turn-1",
                        "model": "gpt-5",
                        "sentAt": 2000,
                        "endedAt": 2450,
                        "status": "done",
                        "stop": "end_turn",
                        "records": 3,
                        "actions": [
                            { "kind": "read", "label": "Read", "count": 1 },
                            { "kind": "thinking", "label": "think", "count": 1 }
                        ],
                        "tokens": { "input": 200, "cacheRead": 100, "cacheWrite": 0, "output": 40, "reasoning": 10 },
                        "sent": [
                            { "kind": "prompt", "label": "raw", "preview": "do not leak", "count": 1 },
                            { "kind": "tool-result", "label": "raw", "preview": "do not leak", "count": 2 }
                        ],
                        "received": [
                            { "kind": "text", "label": "raw", "preview": "do not leak", "count": 1 }
                        ]
                    }]
                }]
            }))
        }
        "sessions.modelRequestsOverview" => {
            if fail_overview_cl.load(Ordering::Acquire) {
                Err(rpc_internal("overview failed"))
            } else {
                Ok(json!({
                    "source": "codex",
                    "requests": 2,
                    "costUsd": 0.042,
                    "tokens": { "input": 300, "cacheRead": 150, "cacheWrite": 0, "output": 60, "reasoning": 10 }
                }))
            }
        }
        _ => Err(rpc_internal("unexpected")),
    });

    let mut ws = Workspaces::new();
    let opened = ws
        .open_with_channel(
            Arc::clone(&ch) as Arc<dyn WorkspaceRpcChannel>,
            linux_caps("host-lin"),
            &json!({ "action": "open", "hostId": "host-lin", "generation": 1 }),
        )
        .unwrap();

    // Unbound context and requests fail with session_not_started.
    let unbound_ctx = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "context" }
        }))
        .unwrap();
    assert_eq!(
        unbound_ctx.notifications[0].to_wire_value()["frame"]["error"],
        SESSION_NOT_STARTED
    );
    let unbound_req = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "requests", "token": 10 }
        }))
        .unwrap();
    assert_eq!(
        unbound_req.notifications[0].to_wire_value()["frame"]["error"],
        SESSION_NOT_STARTED
    );

    // Open session on row 1.
    let _ = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "open", "epoch": 1, "session": "sess-ctx" }
        }))
        .unwrap();

    // Ready user session succeeds on context.
    let ctx_ok = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "context" }
        }))
        .unwrap();
    assert_eq!(
        ctx_ok.notifications[0].to_wire_value()["frame"],
        json!({ "v": 1, "op": "context", "id": 1, "epoch": 1, "failed": false })
    );

    // Context RPC error reports failed: true.
    fail_context.store(true, Ordering::Release);
    let ctx_err = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "context" }
        }))
        .unwrap();
    assert_eq!(
        ctx_err.notifications[0].to_wire_value()["frame"],
        json!({ "v": 1, "op": "context", "id": 1, "epoch": 1, "failed": true })
    );
    fail_context.store(false, Ordering::Release);

    // Reject simultaneous older + refresh on requests.
    let both = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "requests", "token": 11, "older": 1, "refresh": 1 }
        }))
        .unwrap();
    assert_eq!(
        both.notifications[0].to_wire_value()["frame"]["error"],
        UNEXPECTED_FIELD
    );

    // Initial requests read projects opaque ids, allowlisted tools, visible prompt only, summary.
    let req1 = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "requests", "token": 20 }
        }))
        .unwrap();
    let page1 = &req1.notifications[0].to_wire_value()["frame"]["page"];
    assert_eq!(page1["source"], "codex");
    assert_eq!(page1["more"], true);
    assert_eq!(page1["overviewFailed"], false);
    assert_eq!(page1["summary"]["requests"], 2);
    let row0 = &page1["rows"][0];
    assert_eq!(row0["id"].as_str().unwrap().len(), 32);
    assert_eq!(row0["turn"].as_str().unwrap().len(), 32);
    assert_eq!(row0["turnPrompt"], "Explain the parser");
    assert_eq!(row0["toolName"], "Read");
    assert_eq!(row0["singleTool"], true);
    assert_eq!(row0["elapsed"], 450);
    assert_eq!(row0["sent"][0]["preview"], "");

    // Older pagination uses opaque token 20 and strips unmatched prompt + unknown toolName.
    let req_older = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "requests", "token": 21, "older": 20 }
        }))
        .unwrap();
    let older_page = &req_older.notifications[0].to_wire_value()["frame"]["page"];
    assert_eq!(older_page["more"], false);
    assert_eq!(older_page["rows"][0]["turnPrompt"], "");
    assert!(older_page["rows"][0].get("toolName").is_none());

    // Expired older token returns page: null without calling RPC.
    ch.clear_calls();
    let expired = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "requests", "token": 22, "older": 999 }
        }))
        .unwrap();
    assert!(expired.notifications[0].to_wire_value()["frame"]["page"].is_null());
    assert!(ch.calls().is_empty());

    // Transition to running via session.update: context fails closed with zero RPC, and
    // streaming requests refresh reuses cached overview and sets merge: true.
    let _ = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 3,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-ctx",
                "seq": 2,
                "patches": [{ "op": "session.update", "changes": { "status": "running" } }]
            }
        }),
    });
    ch.clear_calls();
    let ctx_running = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "context" }
        }))
        .unwrap();
    assert_eq!(
        ctx_running.notifications[0].to_wire_value()["frame"]["failed"],
        true
    );
    assert!(ch.calls().is_empty());

    let refresh_res = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "requests", "token": 23, "refresh": 21 }
        }))
        .unwrap();
    let refreshed = &refresh_res.notifications[0].to_wire_value()["frame"]["page"];
    assert_eq!(refreshed["merge"], true);
    assert!(
        !ch.calls()
            .iter()
            .any(|c| c.method == "sessions.modelRequestsOverview")
    );

    // Overview failure still returns rows with overviewFailed: true.
    fail_overview.store(true, Ordering::Release);
    let fresh_fail_ov = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "requests", "token": 24 }
        }))
        .unwrap();
    let ov_page = &fresh_fail_ov.notifications[0].to_wire_value()["frame"]["page"];
    assert_eq!(ov_page["overviewFailed"], true);
    assert!(ov_page["summary"].is_null());
    assert_eq!(ov_page["rows"].as_array().unwrap().len(), 1);
}

#[test]
fn incremental_session_patches_stream_text_tools_permissions_and_resync() {
    let ch = FakeChannel::new("host-lin", 5, move |method, params| match method {
        "projects.list" => Ok(json!([{
            "name": "repo",
            "path": "/home/alice/repo",
            "missing": false,
            "pinnedAt": null,
            "archivedAt": null
        }])),
        "sessions.list" => Ok(json!([{
            "id": "sess-stream",
            "agentId": "codex",
            "projectPath": "/home/alice/repo",
            "title": "Streaming",
            "status": "running",
            "origin": "user",
            "createdAt": 1000,
            "updatedAt": 2000,
            "permissionCount": 0,
            "pinnedAt": null,
            "archivedAt": null
        }])),
        "agents.list" => Ok(json!([
            { "id": "codex", "name": "Codex", "state": "ready", "registered": true }
        ])),
        "sessions.open" => Ok(json!({
            "session": {
                "id": "sess-stream",
                "agentId": "codex",
                "projectPath": "/home/alice/repo",
                "title": "Streaming",
                "status": "running",
                "origin": "user",
                "createdAt": 1000,
                "updatedAt": 2000,
                "config": [],
                "commands": [],
                "queue": [],
                "queuePaused": false
            },
            "entries": [
                { "kind": "user", "id": "u1", "content": [{ "type": "text", "text": "run checks" }] },
                { "kind": "agent", "id": "a1", "markdown": "Hello", "streaming": true }
            ],
            "seq": 1,
            "older": 2
        })),
        "sessions.page" => Ok(json!({
            "entries": [
                { "kind": "user", "id": "u0", "content": [{ "type": "text", "text": "older prompt" }] }
            ],
            "older": null
        })),
        "sessions.snapshot" => Ok(json!({
            "session": {
                "id": "sess-stream",
                "agentId": "codex",
                "projectPath": "/home/alice/repo",
                "title": "Streaming",
                "status": "ready",
                "origin": "user",
                "createdAt": 1000,
                "updatedAt": 3000,
                "config": [],
                "commands": [],
                "queue": [],
                "queuePaused": false
            },
            "entries": [
                { "kind": "user", "id": "u1", "content": [{ "type": "text", "text": "run checks" }] },
                { "kind": "agent", "id": "a1", "markdown": "Resynced reply", "streaming": false }
            ],
            "seq": 20,
            "older": null
        })),
        "sessions.watch" | "sessions.show" | "sessions.unwatch" | "permissions.respond" => {
            Ok(Value::Null)
        }
        _ => {
            let _ = params;
            Err(rpc_internal("unexpected"))
        }
    });

    let mut ws = Workspaces::new();
    let opened = ws
        .open_with_channel(
            Arc::clone(&ch) as Arc<dyn WorkspaceRpcChannel>,
            linux_caps("host-lin"),
            &json!({ "action": "open", "hostId": "host-lin", "generation": 1 }),
        )
        .unwrap();

    let open_res = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "open", "epoch": 1, "session": "sess-stream" }
        }))
        .unwrap();
    let init_frame = &open_res.notifications[0].to_wire_value()["frame"];
    assert_eq!(init_frame["from"], 0);
    assert_eq!(init_frame["running"], true);
    assert_eq!(init_frame["more"], true);
    assert_eq!(init_frame["messages"].as_array().unwrap().len(), 2);

    // 1. Streaming assistant appendText produces GPUI ThreadAppend delta.
    let delta1 = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 2,
                "patches": [{ "op": "entry.appendText", "id": "a1", "text": " world" }]
            }
        }),
    });
    assert_eq!(delta1.notifications.len(), 1);
    let append_frame = &delta1.notifications[0].to_wire_value()["frame"];
    assert_eq!(append_frame["op"], "thread");
    assert_eq!(append_frame["from"], 2);
    assert_eq!(append_frame["messages"].as_array().unwrap().len(), 0);
    assert_eq!(append_frame["append"]["index"], 1);
    assert_eq!(append_frame["append"]["kind"], "assistant");
    assert_eq!(append_frame["append"]["baseBytes"], 5);
    assert_eq!(append_frame["append"]["text"], " world");

    // 2. Streaming thought entry + appendText produces thinking ThreadAppend delta.
    let thought_add = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 3,
                "patches": [{ "op": "entry.add", "entry": { "kind": "thought", "id": "th1", "markdown": "Step 1" } }]
            }
        }),
    });
    assert_eq!(
        thought_add.notifications[0].to_wire_value()["frame"]["messages"][0]["title"],
        "Thinking"
    );
    let thought_delta = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 4,
                "patches": [{ "op": "entry.appendText", "id": "th1", "text": ", Step 2" }]
            }
        }),
    });
    let td_frame = &thought_delta.notifications[0].to_wire_value()["frame"];
    assert_eq!(td_frame["append"]["kind"], "thinking");
    assert_eq!(td_frame["append"]["text"], ", Step 2");

    // 3. Streaming tool output accumulation via entry.appendOutput.
    let _ = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 5,
                "patches": [{
                    "op": "entry.add",
                    "entry": {
                        "kind": "tool",
                        "id": "t1",
                        "toolKind": "execute",
                        "title": "Run tests",
                        "status": "in_progress",
                        "content": [],
                        "locations": []
                    }
                }]
            }
        }),
    });
    let _ = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 6,
                "patches": [{ "op": "entry.appendOutput", "id": "t1", "text": "line 1\n" }]
            }
        }),
    });
    let tool_out2 = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 7,
                "patches": [{ "op": "entry.appendOutput", "id": "t1", "text": "line 2\n" }]
            }
        }),
    });
    let body = tool_out2.notifications[0].to_wire_value()["frame"]["messages"][0]["body"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(body.contains("line 1\nline 2"));

    // 4. Streaming permission card -> binding validation, note validation, duplicate guard, settle.
    let perm_ev = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 8,
                "patches": [
                    {
                        "op": "entry.add",
                        "entry": {
                            "kind": "tool",
                            "id": "p1",
                            "toolKind": "execute",
                            "title": "Run rm -rf",
                            "status": "pending",
                            "content": [],
                            "locations": [],
                            "permission": {
                                "requestId": "req-perm-8",
                                "risk": "destructive",
                                "options": [
                                    { "id": "allow", "name": "Allow", "kind": "allow_once" },
                                    { "id": "reject_note", "name": "Reject with note", "kind": "reject_once", "note": true }
                                ]
                            }
                        }
                    },
                    { "op": "session.update", "changes": { "status": "awaiting_permission" } }
                ]
            }
        }),
    });
    let perm_frame = &perm_ev.notifications[0].to_wire_value()["frame"];
    assert_eq!(perm_frame["info"]["status"], "awaiting_permission");
    let perm_card = &perm_frame["messages"][0];
    assert_eq!(perm_card["kind"], "permission");
    assert_eq!(perm_card["risk"], "destructive");
    let binding = perm_card["binding"].as_str().unwrap().to_owned();
    assert_eq!(binding.len(), 64);

    // Wrong binding rejected with zero RPC.
    ch.clear_calls();
    let bad_binding = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "choose",
                "entry": "p1", "request": "req-perm-8", "option": "allow",
                "binding": "0".repeat(64)
            }
        }))
        .unwrap();
    assert_eq!(
        bad_binding.notifications[0].to_wire_value()["frame"]["error"],
        "permission_request_mismatch"
    );
    assert!(ch.calls().is_empty());

    // Note on option without note: true rejected with zero RPC.
    let bad_note = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "choose",
                "entry": "p1", "request": "req-perm-8", "option": "allow",
                "binding": binding, "note": "not allowed here"
            }
        }))
        .unwrap();
    assert_eq!(
        bad_note.notifications[0].to_wire_value()["frame"]["error"],
        "invalid_permission_note"
    );
    assert!(ch.calls().is_empty());

    // Exact binding + valid note succeeds and prevents duplicate reply before settlement.
    let ok_choose = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "choose",
                "entry": "p1", "request": "req-perm-8", "option": "reject_note",
                "binding": binding, "note": "skip destructive step"
            }
        }))
        .unwrap();
    assert!(ok_choose.notifications.is_empty());
    let respond_call = ch
        .calls()
        .into_iter()
        .find(|c| c.method == "permissions.respond")
        .unwrap();
    assert_eq!(respond_call.params["optionId"], "reject_note");
    assert_eq!(respond_call.params["note"], "skip destructive step");

    ch.clear_calls();
    let dup_choose = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": {
                "v": 1, "id": 1, "op": "choose",
                "entry": "p1", "request": "req-perm-8", "option": "reject_note",
                "binding": binding
            }
        }))
        .unwrap();
    assert_eq!(
        dup_choose.notifications[0].to_wire_value()["frame"]["error"],
        "permission_already_answered"
    );
    assert!(ch.calls().is_empty());

    // 5. Settling entry.update + session.update updates status, context, queue, paused.
    let settle_ev = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 9,
                "patches": [
                    {
                        "op": "entry.update",
                        "id": "p1",
                        "changes": {
                            "permission": null,
                            "permissionResult": { "kind": "reject_once" },
                            "status": "cancelled"
                        }
                    },
                    {
                        "op": "session.update",
                        "changes": {
                            "status": "ready",
                            "queuePaused": true,
                            "queue": [{ "id": "q-9", "content": [{ "type": "text", "text": "next step" }] }],
                            "context": {
                                "loading": false,
                                "error": false,
                                "categories": [{ "name": "Messages", "tokens": 1200 }]
                            }
                        }
                    }
                ]
            }
        }),
    });
    let settle_frame = &settle_ev.notifications[0].to_wire_value()["frame"];
    assert_eq!(settle_frame["running"], false);
    assert_eq!(settle_frame["paused"], true);
    assert_eq!(settle_frame["queue"][0]["entry"], "q-9");
    assert_eq!(settle_frame["queue"][0]["editable"], true);
    assert_eq!(
        settle_frame["info"]["context"]["categories"][0]["tokens"],
        1200
    );

    // 6. sessions.page prepends older history ahead of persistent entries.
    let paged = ws
        .send(&json!({
            "action": "send",
            "workspaceId": opened.workspace_id,
            "generation": 1,
            "request": { "v": 1, "id": 1, "op": "page" }
        }))
        .unwrap();
    let page_frame = &paged.notifications[0].to_wire_value()["frame"];
    assert_eq!(page_frame["from"], 0);
    assert_eq!(page_frame["more"], false);
    assert_eq!(page_frame["messages"][0]["text"], "older prompt");
    assert_eq!(page_frame["messages"][1]["text"], "run checks");

    // 7. thread.truncate drops tail from persistent state.
    let trunc = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 10,
                "patches": [{ "op": "thread.truncate", "id": "th1" }]
            }
        }),
    });
    let trunc_frame = &trunc.notifications[0].to_wire_value()["frame"];
    assert_eq!(trunc_frame["from"], 0);
    assert_eq!(trunc_frame["messages"].as_array().unwrap().len(), 3);

    // 8. Sequence gap triggers automatic sessions.snapshot resync; stale hub generation is ignored.
    let stale_ev = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 4,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 20,
                "patches": [{ "op": "thread.reset" }]
            }
        }),
    });
    assert!(stale_ev.notifications.is_empty());

    ch.clear_calls();
    let resync_ev = ws.on_hub_event(&HubEvent::HostEvent {
        generation: 5,
        host_id: "host-lin".to_owned(),
        event: json!({
            "type": "session.patches",
            "batch": {
                "sessionId": "sess-stream",
                "seq": 19,
                "patches": [{ "op": "entry.appendText", "id": "a1", "text": "!" }]
            }
        }),
    });
    assert!(ch.calls().iter().any(|c| c.method == "sessions.snapshot"));
    let resync_frame = &resync_ev.notifications[0].to_wire_value()["frame"];
    assert_eq!(resync_frame["from"], 0);
    assert_eq!(resync_frame["messages"][1]["text"], "Resynced reply");
}
