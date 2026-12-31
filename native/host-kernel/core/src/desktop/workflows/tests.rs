use super::*;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempProfile {
    dir: PathBuf,
}

impl TempProfile {
    fn new(label: &str) -> Self {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kettu-workflows-test-{}-{}-{}",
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
        let _ = fs::remove_dir_all(&self.dir);
    }
}

const VALID_V2_YAML: &str = r#"# Feature delivery workflow
format: 2
name: Ship Feature
short_name: Ship
description: Plan, implement and verify a feature safely.
when: When shipping a multi-step feature
limits:
  send_back: 4
  max_rounds: 20
  max_minutes: 60
steps:
  - id: plan
    name: Plan
    mode: review
    output: document
    prompt: |
      Write a concise plan.
    next: human-gate
    options:
      model_hint: Prefer strong reasoning
  - id: human-gate
    name: Approve spec
    mode: input
    prompt: Confirm scope before coding.
    branches:
      - label: Approved
        to: implement
      - label: Cancel
        end: dropped
  - id: implement
    name: Implement
    mode: auto
    prompt: Implement and test.
    next: done
"#;

const UPDATED_V2_YAML: &str = r#"format: 2
name: Ship Feature v2
short_name: Ship
description: Updated flow with new MCP tool and removed review gate.
steps:
  - id: plan
    name: Plan
    mode: auto
    output: document
    prompt: Write a concise plan automatically.
    next: implement
    options:
      tools:
        mcp:
          - github
        skills:
          - release-check
  - id: implement
    name: Implement
    mode: auto
    prompt: Implement changes and run tests.
    next: done
"#;

const VALID_V1_YAML: &str = r#"format: 1
name: Legacy Flow
description: A format 1 workflow.
send_back_limit: 2
steps:
  - id: draft
    name: Draft
    by: agent
    hand_in: document
    you_review: true
    prompt: Draft the document.
    outcomes:
      - name: Next
        to: ship
  - id: ship
    name: Ship
    by: agent
    hand_in: note
    prompt: Ship it.
    outcomes:
      - name: Done
        end: done
"#;

fn settings_with_agents() -> Value {
    json!({
        "version": 1,
        "agentRegistrationVersion": 1,
        "agents": {
            "codex": { "enabled": true },
            "claude-code": { "enabled": true },
            "deepseek": { "enabled": true },
            "pi": { "enabled": true, "uninstalled": true },
            "opencode": { "enabled": true, "hidden": true }
        },
        "disabledAgents": ["claude-code"],
        "marketplace": {
            "mcp": [{ "id": "mcp-1", "name": "github" }],
            "skills": [{ "id": "skill-1", "name": "release-check" }]
        }
    })
}

#[test]
fn workflow_settings_read_update_and_persist_v2_schema() {
    let profile = TempProfile::new("settings-rw");
    let raw = settings_with_agents();
    profile.write_json(
        "state/agents.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": { "account": { "kind": "account", "label": "Plus" }, "limits": [] },
                "deepseek": { "account": null, "limits": [], "apiKey": true }
            }
        }),
    );

    assert!(is_settings_action("workflowSettings"));
    assert!(is_settings_action("updateWorkflowSettings"));
    assert!(!is_settings_action("get"));

    let initial = service(
        profile.path(),
        &raw,
        "settings",
        &json!({ "action": "workflowSettings" }),
    )
    .expect("read initial workflowSettings");
    assert_eq!(initial["suggest"], json!(true));
    assert_eq!(initial["autoModelPool"], Value::Null);
    assert_eq!(
        initial["agents"],
        json!([
            { "agentId": "codex", "allowed": true, "byDefault": true },
            { "agentId": "deepseek", "allowed": false, "byDefault": false }
        ])
    );

    let pair = json!({ "agentId": "codex", "model": "  gpt-5  " });
    let updated = service(
        profile.path(),
        &raw,
        "settings",
        &json!({
            "action": "workflowSettings",
            "change": {
                "suggest": false,
                "autoPick": { "codex": false, "deepseek": true },
                "autoModelPool": [pair.clone(), { "agentId": "codex", "model": "gpt-5" }]
            }
        }),
    )
    .expect("update workflowSettings");
    assert_eq!(updated["suggest"], json!(false));
    assert_eq!(
        updated["agents"],
        json!([
            { "agentId": "codex", "allowed": false, "byDefault": true },
            { "agentId": "deepseek", "allowed": true, "byDefault": false }
        ])
    );
    assert_eq!(
        updated["autoModelPool"],
        json!([{ "agentId": "codex", "model": "gpt-5" }])
    );

    let persisted = profile.read_json("state/workflows.json");
    assert_eq!(persisted["version"], json!(2));
    assert_eq!(persisted["suggest"], json!(false));
    assert_eq!(persisted["autoPick"]["agents"]["codex"], json!(false));
    assert_eq!(persisted["autoPick"]["agents"]["deepseek"], json!(true));
    assert_eq!(
        persisted["autoPick"]["pool"],
        json!([{ "agentId": "codex", "model": "gpt-5" }])
    );

    // `updateWorkflowSettings` supports both `{ change }` and direct fields, and resets via null.
    let reset = service(
        profile.path(),
        &raw,
        "settings",
        &json!({
            "action": "updateWorkflowSettings",
            "autoPick": { "codex": null },
            "autoModelPool": null
        }),
    )
    .expect("reset via updateWorkflowSettings");
    assert_eq!(reset["agents"][0]["allowed"], json!(true));
    assert_eq!(reset["autoModelPool"], Value::Null);

    let empty_pool = service(
        profile.path(),
        &raw,
        "settings",
        &json!({
            "action": "updateWorkflowSettings",
            "change": { "autoModelPool": [] }
        }),
    )
    .expect("empty pool via updateWorkflowSettings");
    assert_eq!(empty_pool["autoModelPool"], json!([]));
}

#[test]
fn workflow_settings_rejects_invalid_requests_and_delegates_unsupported_versions() {
    let profile = TempProfile::new("settings-validation");
    let raw = settings_with_agents();

    for bad in [
        json!({ "action": "workflowSettings", "extra": 1 }),
        json!({ "action": "workflowSettings", "change": { "other": true } }),
        json!({ "action": "updateWorkflowSettings", "other": true }),
    ] {
        assert_eq!(
            service(profile.path(), &raw, "settings", &bad).unwrap_err(),
            "unexpected_field"
        );
    }

    let mut too_many = Vec::new();
    for i in 0..65 {
        too_many.push(json!({ "agentId": "codex", "model": format!("m-{i}") }));
    }
    for bad in [
        json!({ "action": "workflowSettings", "change": {} }),
        json!({ "action": "workflowSettings", "change": { "suggest": "true" } }),
        json!({ "action": "workflowSettings", "change": { "autoPick": { "codex": 1 } } }),
        json!({ "action": "workflowSettings", "change": { "autoPick": { "not-an-agent": true } } }),
        json!({ "action": "workflowSettings", "change": { "autoModelPool": too_many } }),
        json!({ "action": "workflowSettings", "change": { "autoModelPool": [{ "agentId": "codex", "model": "m", "extra": 1 }] } }),
        json!({ "action": "workflowSettings", "change": { "autoModelPool": [{ "agentId": "codex", "model": "   " }] } }),
        json!({ "action": "workflowSettings", "change": { "autoModelPool": [{ "agentId": "codex", "model": "bad\0id" }] } }),
        json!({ "action": "updateWorkflowSettings" }),
    ] {
        assert_eq!(
            service(profile.path(), &raw, "settings", &bad).unwrap_err(),
            "invalid_request",
            "expected invalid_request for {bad}"
        );
    }

    // Legacy v1 state/workflows.json delegates to Node host for migration.
    profile.write_json(
        "state/workflows.json",
        &json!({ "version": 1, "entries": {}, "pins": {}, "suggest": true, "autoPick": { "codex": false } }),
    );
    assert_eq!(
        service(
            profile.path(),
            &raw,
            "settings",
            &json!({ "action": "workflowSettings" })
        )
        .unwrap_err(),
        "needs_host"
    );

    // Active remote hosting delegates mutations to Node host before writing.
    profile.write_json(
        "state/workflows.json",
        &json!({ "version": 2, "entries": {}, "pins": {}, "suggest": true, "autoPick": { "agents": {}, "pool": null } }),
    );
    let hosting_raw = json!({ "version": 1, "hosting": { "enabled": true } });
    assert_eq!(
        service(
            profile.path(),
            &hosting_raw,
            "settings",
            &json!({ "action": "workflowSettings", "change": { "suggest": false } })
        )
        .unwrap_err(),
        "needs_host"
    );
}

#[test]
fn list_read_and_validate_cover_v1_v2_security_diff_and_no_secret_leak() {
    let profile = TempProfile::new("list-read-validate");
    let raw = settings_with_agents();

    // Empty library returns defaultYaml immediately.
    let empty = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "list" }),
    )
    .expect("list empty");
    assert_eq!(empty["action"], json!("list"));
    assert_eq!(empty["workflows"], json!([]));
    assert!(empty["defaultYaml"].as_str().unwrap().contains("format: 2"));

    // Seed an approved v1 workflow and a changed v2 workflow with approved baseline + agent origin.
    let v1_hash = sha256_hex(VALID_V1_YAML.as_bytes());
    let old_v2_hash = sha256_hex(VALID_V2_YAML.as_bytes());
    let secret_sid = "sess-secret-canary-9981";

    profile.write("workflows/legacy-flow.yml", VALID_V1_YAML);
    profile.write("workflows/ship-feature.yaml", UPDATED_V2_YAML);
    profile.write("workflow-approved/ship-feature.yaml", VALID_V2_YAML);
    profile.write_json(
        "state/workflows.json",
        &json!({
            "version": 2,
            "entries": {
                "legacy-flow": {
                    "source": "user",
                    "origin": null,
                    "addedAt": 1700000000000_i64,
                    "approved": v1_hash,
                    "approvedAt": 1700000001000_i64
                },
                "ship-feature": {
                    "source": "agent",
                    "origin": { "kind": "agent", "sessionId": secret_sid, "agentId": "codex" },
                    "addedAt": 1700000002000_i64,
                    "approved": old_v2_hash,
                    "approvedAt": 1700000003000_i64,
                    "changedHash": sha256_hex(UPDATED_V2_YAML.as_bytes()),
                    "changedAt": 1700000004000_i64
                }
            },
            "pins": {
                "ship-feature": {
                    "plan": { "agentId": "codex", "model": "gpt-5", "effort": "high" },
                    "removed-step": { "agentId": "codex", "model": null, "effort": null }
                }
            },
            "suggest": true,
            "autoPick": { "agents": {}, "pool": null }
        }),
    );

    let listed = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "list" }),
    )
    .expect("list populated");
    let listed_str = listed.to_string();
    assert!(
        !listed_str.contains(secret_sid),
        "must never leak origin.sessionId"
    );
    assert!(
        !listed_str.contains(&profile.path().to_string_lossy().to_string()),
        "must never leak host file path"
    );

    let items = listed["workflows"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], json!("legacy-flow"));
    assert_eq!(items[0]["approval"], json!("approved"));
    assert_eq!(items[0]["usable"], json!(true));
    assert_eq!(items[0]["format"], json!(1));
    assert_eq!(items[1]["id"], json!("ship-feature"));
    assert_eq!(items[1]["approval"], json!("changed"));
    assert_eq!(items[1]["usable"], json!(false));
    assert_eq!(items[1]["originKind"], json!("agent"));

    // Read changed workflow and verify structured security diff + baseline.
    let read = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "read", "workflowId": "ship-feature" }),
    )
    .expect("read ship-feature");
    assert_eq!(read["reviewable"], json!(true));
    assert_eq!(
        read["reviewHash"],
        json!(sha256_hex(UPDATED_V2_YAML.as_bytes()))
    );
    assert_eq!(read["approvedText"], json!(VALID_V2_YAML));
    assert_eq!(read["approvedChanged"], json!(true));
    assert_eq!(read["reviewSummary"]["hasBaseline"], json!(true));
    assert_eq!(read["reviewSummary"]["toolsAddedMcp"], json!(["github"]));
    assert_eq!(
        read["reviewSummary"]["toolsAddedSkills"],
        json!(["release-check"])
    );
    assert_eq!(read["reviewSummary"]["stepsRemoved"], json!(["human-gate"]));
    assert_eq!(read["reviewSummary"]["pinsKept"], json!(["plan"]));
    assert_eq!(
        read["reviewSummary"]["pinsDropped"],
        json!(["removed-step"])
    );
    let risk_flags = read["reviewSummary"]["riskFlags"].as_array().unwrap();
    assert!(risk_flags.contains(&json!("new_tools")));
    assert!(risk_flags.contains(&json!("review_gate_removed")));
    assert!(risk_flags.contains(&json!("prompt_changed")));

    // Validate valid YAML, invalid graph, alias rejection, and permission escalation rejection.
    let valid_res = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "validate", "text": VALID_V2_YAML }),
    )
    .expect("validate valid");
    assert_eq!(valid_res["valid"], json!(true));
    assert_eq!(valid_res["astMeta"]["hasComments"], json!(true));
    assert_eq!(valid_res["stepCount"], json!(3));

    let bad_perm_yaml = r#"format: 2
name: Escalate
steps:
  - id: a
    name: Step A
    prompt: Do work
    next: done
    options:
      permission: full-access
"#;
    let bad_perm = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "validate", "text": bad_perm_yaml }),
    )
    .expect("validate bad permission");
    assert_eq!(bad_perm["valid"], json!(false));
    assert!(
        bad_perm["problems"][0]["message"]
            .as_str()
            .unwrap()
            .contains("full-access")
    );

    let alias_yaml = "format: 2\nname: Alias\nsteps: *a\n";
    let alias_res = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "validate", "text": alias_yaml }),
    )
    .expect("validate alias");
    assert_eq!(alias_res["valid"], json!(false));
    assert!(
        alias_res["syntaxError"]
            .as_str()
            .unwrap()
            .contains("aliases")
    );

    // Exotic YAML (%YAML directive) fails closed to needs_host.
    assert_eq!(
        service(
            profile.path(),
            &raw,
            "workflows",
            &json!({ "action": "validate", "text": "%YAML 1.2\n---\nformat: 2\n" })
        )
        .unwrap_err(),
        "needs_host"
    );
}

#[test]
fn save_add_approve_keep_mine_undo_set_enabled_and_remove_lifecycle() {
    let profile = TempProfile::new("lifecycle");
    let raw = settings_with_agents();

    // 1. Invalid save returns saved: false without writing anything to disk.
    let (bad_save, bad_events) = service_with_events(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "save", "text": "format: 2\nname: Broken\nsteps: []\n" }),
    )
    .expect("invalid save response");
    assert_eq!(bad_save["saved"], json!(false));
    assert!(bad_events.is_empty());
    assert!(!profile.path().join("workflows").exists());

    // 2. Save new workflow with approve: true creates file, approved snapshot, and state entry.
    let (saved, events) = service_with_events(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "save", "text": VALID_V2_YAML, "approve": true }),
    )
    .expect("save new approved");
    assert_eq!(saved["saved"], json!(true));
    assert_eq!(saved["workflow"]["id"], json!("ship-feature"));
    assert_eq!(saved["workflow"]["approval"], json!("approved"));
    assert_eq!(saved["workflow"]["usable"], json!(true));
    assert_eq!(saved["refreshed"], json!(true));
    assert_eq!(events, vec![json!({ "event": "changed" })]);
    assert!(profile.path().join("workflows/ship-feature.yaml").is_file());
    assert!(
        profile
            .path()
            .join("workflow-approved/ship-feature.yaml")
            .is_file()
    );

    // 3. Add a local YAML file with colliding name -> gets -2 suffix and pending approval.
    let added = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({
            "action": "add",
            "kind": "file",
            "name": "ship-feature.yaml",
            "text": VALID_V2_YAML
        }),
    )
    .expect("add file");
    assert_eq!(added["workflow"]["id"], json!("ship-feature-2"));
    assert_eq!(added["workflow"]["source"], json!("file"));
    assert_eq!(added["workflow"]["fileName"], json!("ship-feature.yaml"));
    assert_eq!(added["workflow"]["approval"], json!("pending"));

    // 4. Approve with mismatched hash -> conflict; approve with matching hash -> approved.
    assert_eq!(
        service(
            profile.path(),
            &raw,
            "workflows",
            &json!({
                "action": "approve",
                "workflowId": "ship-feature-2",
                "hash": "0".repeat(64),
                "confirmed": true
            })
        )
        .unwrap_err(),
        "conflict"
    );
    let approved2 = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({
            "action": "approve",
            "workflowId": "ship-feature-2",
            "hash": sha256_hex(VALID_V2_YAML.as_bytes()),
            "confirmed": true
        }),
    )
    .expect("approve ship-feature-2");
    assert_eq!(approved2["workflow"]["approval"], json!("approved"));
    assert_eq!(approved2["replacedCopy"], Value::Null);

    // 5. Simulate a waiting pending update over a user-edited file -> approve creates replacedCopy
    //    and undoApprove restores the exact user-edited file + pending state.
    let pending_hash = sha256_hex(UPDATED_V2_YAML.as_bytes());
    profile.write("workflows/.pending/ship-feature.yaml", UPDATED_V2_YAML);
    let mut wf_state = profile.read_json("state/workflows.json");
    wf_state["entries"]["ship-feature"]["installed"] = json!("a".repeat(64)); // differs from file -> edited
    wf_state["entries"]["ship-feature"]["pending"] = json!({
        "hash": pending_hash,
        "origin": null,
        "at": 1700000050000_i64
    });
    profile.write_json("state/workflows.json", &wf_state);

    let read_with_pending = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "read", "workflowId": "ship-feature" }),
    )
    .expect("read pending version");
    assert_eq!(read_with_pending["pending"]["reviewable"], json!(true));
    assert_eq!(read_with_pending["pending"]["edited"], json!(true));
    assert_eq!(
        read_with_pending["pending"]["diffSummary"]["toolsAddedMcp"],
        json!(["github"])
    );

    let promoted = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({
            "action": "approve",
            "workflowId": "ship-feature",
            "hash": pending_hash,
            "confirmed": true
        }),
    )
    .expect("promote pending version");
    let copy_id = promoted["replacedCopy"]
        .as_str()
        .expect("replacedCopy returned")
        .to_owned();
    assert_eq!(promoted["workflow"]["name"], json!("Ship Feature v2"));
    assert_eq!(
        fs::read_to_string(profile.path().join("workflows/ship-feature.yaml")).unwrap(),
        UPDATED_V2_YAML
    );

    let undone = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({
            "action": "undoApprove",
            "workflowId": "ship-feature",
            "copyId": copy_id
        }),
    )
    .expect("undo approve");
    assert_eq!(undone["workflow"]["name"], json!("Ship Feature"));
    assert_eq!(
        fs::read_to_string(profile.path().join("workflows/ship-feature.yaml")).unwrap(),
        VALID_V2_YAML
    );
    assert!(
        profile
            .path()
            .join("workflows/.pending/ship-feature.yaml")
            .is_file()
    );

    // 6. keepMine drops the waiting pending file and marks kept = true.
    let kept = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({
            "action": "keepMine",
            "workflowId": "ship-feature",
            "hash": pending_hash
        }),
    )
    .expect("keepMine");
    assert_eq!(kept["workflow"]["kept"], json!(true));
    assert_eq!(kept["workflow"]["pending"], Value::Null);
    assert!(
        !profile
            .path()
            .join("workflows/.pending/ship-feature.yaml")
            .exists()
    );

    // 7. setEnabled toggles enabled & usable.
    let disabled = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({
            "action": "setEnabled",
            "workflowId": "ship-feature",
            "enabled": false
        }),
    )
    .expect("disable workflow");
    assert_eq!(disabled["workflow"]["enabled"], json!(false));
    assert_eq!(disabled["workflow"]["usable"], json!(false));

    // 8. remove cleans files, approved snapshot, and state records.
    let removed = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({
            "action": "remove",
            "workflowId": "ship-feature",
            "confirmed": true
        }),
    )
    .expect("remove workflow");
    assert_eq!(removed["workflowId"], json!("ship-feature"));
    assert!(!profile.path().join("workflows/ship-feature.yaml").exists());
    assert!(
        !profile
            .path()
            .join("workflow-approved/ship-feature.yaml")
            .exists()
    );
    let final_state = profile.read_json("state/workflows.json");
    assert!(final_state["entries"].get("ship-feature").is_none());
}

#[test]
fn pin_validates_agent_step_and_unpins_cleanly() {
    let profile = TempProfile::new("pin-test");
    let raw = settings_with_agents();
    profile.write("workflows/ship-feature.yaml", VALID_V2_YAML);
    profile.write_json(
        "state/workflows.json",
        &json!({
            "version": 2,
            "entries": {
                "ship-feature": {
                    "source": "user",
                    "origin": null,
                    "addedAt": 1700000000000_i64,
                    "approved": sha256_hex(VALID_V2_YAML.as_bytes())
                }
            },
            "pins": {
                "ship-feature": {
                    "plan": { "agentId": "codex", "model": "gpt-5", "effort": "high" }
                }
            },
            "suggest": true,
            "autoPick": { "agents": {}, "pool": null }
        }),
    );

    // Human `by: you` step cannot be pinned.
    assert_eq!(
        service(
            profile.path(),
            &raw,
            "workflows",
            &json!({
                "action": "pin",
                "workflowId": "ship-feature",
                "stepId": "human-gate",
                "pick": null
            })
        )
        .unwrap_err(),
        "invalid_request"
    );

    // Disabled/unregistered agent is rejected with agent_unavailable.
    assert_eq!(
        service(
            profile.path(),
            &raw,
            "workflows",
            &json!({
                "action": "pin",
                "workflowId": "ship-feature",
                "stepId": "plan",
                "pick": { "agentId": "claude-code", "model": null, "effort": null }
            })
        )
        .unwrap_err(),
        "agent_unavailable"
    );

    // Unpinning with `pick: null` works locally and clears empty workflow pin map.
    let unpinned = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({
            "action": "pin",
            "workflowId": "ship-feature",
            "stepId": "plan",
            "pick": null
        }),
    )
    .expect("unpin plan step");
    assert_eq!(unpinned["stepId"], json!("plan"));
    let plan_step = unpinned["workflow"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "plan")
        .unwrap();
    assert_eq!(plan_step["pin"], Value::Null);
    let saved = profile.read_json("state/workflows.json");
    assert!(saved["pins"].get("ship-feature").is_none());
}

#[test]
fn suggestions_and_suggestion_file_read_verified_cards() {
    let profile = TempProfile::new("suggestions");
    let raw = settings_with_agents();

    // Missing workflow-suggestions.json returns empty list.
    let empty = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "suggestions", "sessionId": "s-1" }),
    )
    .expect("empty suggestions");
    assert_eq!(empty["suggestions"], json!([]));

    let card_hash = sha256_hex(VALID_V2_YAML.as_bytes());
    profile.write(&format!("workflow-cards/{card_hash}.yaml"), VALID_V2_YAML);
    profile.write_json(
        "state/workflow-suggestions.json",
        &json!({
            "version": 1,
            "drafts": {},
            "suggestions": {
                "wfs-abcdef234567": {
                    "sessionId": "s-1",
                    "purpose": "start",
                    "source": { "kind": "library", "workflowId": "ship-feature" },
                    "hash": card_hash,
                    "task": "Ship login feature",
                    "title": "Login",
                    "agentId": "codex",
                    "tools": [{ "kind": "mcp", "ref": "github", "title": "GitHub", "description": null, "setup": "none" }],
                    "facts": { "pastMs": 12000, "runs": 3, "worktree": true },
                    "answer": { "kind": "waiting" },
                    "added": null,
                    "createdAt": 1700000010000_i64
                }
            }
        }),
    );

    let list = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "suggestions", "sessionId": "s-1" }),
    )
    .expect("suggestions for s-1");
    let arr = list["suggestions"].as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["id"], json!("wfs-abcdef234567"));
    assert_eq!(arr[0]["workflowName"], json!("Ship Feature"));
    assert_eq!(arr[0]["approves"], json!(true)); // not yet approved in library
    assert_eq!(arr[0]["facts"]["runs"], json!(3));

    let file = service(
        profile.path(),
        &raw,
        "workflows",
        &json!({ "action": "suggestionFile", "id": "wfs-abcdef234567" }),
    )
    .expect("suggestionFile");
    assert_eq!(file["text"], json!(VALID_V2_YAML));

    assert_eq!(
        service(
            profile.path(),
            &raw,
            "workflows",
            &json!({ "action": "suggestionFile", "id": "wfs-zzzzzz234567" })
        )
        .unwrap_err(),
        "not_found"
    );
}

#[test]
fn host_dependent_actions_validate_and_delegate_before_mutation() {
    let profile = TempProfile::new("delegations");
    let raw = settings_with_agents();

    for req in [
        json!({ "action": "options" }),
        json!({ "action": "options", "prepare": ["codex"] }),
        json!({ "action": "editAst", "text": VALID_V2_YAML, "op": "upgradeToV2" }),
        json!({ "action": "add", "kind": "url", "url": "https://github.com/org/repo/blob/main/flow.yaml" }),
        json!({ "action": "plan", "prompt": "Build a CI workflow" }),
        json!({ "action": "cancelPlan", "planId": "plan-1" }),
        json!({ "action": "update", "workflowId": "ship-feature" }),
        json!({ "action": "duplicate", "workflowId": "ship-feature", "approve": true }),
        json!({ "action": "checkRoles", "workflowId": "ship-feature" }),
        json!({ "action": "start", "workflowId": "ship-feature" }),
        json!({ "action": "answerSuggestion", "id": "wfs-abcdef234567", "answer": "decline" }),
        json!({ "action": "communityWorkflow", "id": "abcdefgh23" }),
        json!({ "action": "addCommunityWorkflow", "id": "abcdefgh23", "approve": true }),
    ] {
        assert_eq!(
            service(profile.path(), &raw, "workflows", &req).unwrap_err(),
            "needs_host",
            "expected needs_host for {req}"
        );
    }

    // Unknown action returns unsupported_op.
    assert_eq!(
        service(
            profile.path(),
            &raw,
            "workflows",
            &json!({ "action": "nonExistent" })
        )
        .unwrap_err(),
        "unsupported_op"
    );

    // Invalid URL credentials rejected before needs_host.
    assert_eq!(
        service(
            profile.path(),
            &raw,
            "workflows",
            &json!({ "action": "add", "kind": "url", "url": "https://user:pass@github.com/a/b" })
        )
        .unwrap_err(),
        "invalid_request"
    );
}

#[test]
fn unicode_workflow_slug_matches_ts_fallback() {
    assert_eq!(
        workflow_slug("Feature Delivery Flow"),
        "feature-delivery-flow"
    );
    let cjk = workflow_slug("发布流程");
    assert!(cjk.starts_with("workflow-"));
    assert_eq!(cjk.len(), "workflow-".len() + 8);
}
