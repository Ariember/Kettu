//! Offline unit tests for `settings::agent_profile`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::commands::handle_with_revealer;
use super::details::{PlatformKind, handle_agent_details_with_env, scan_dsh_diagnostics};
use super::models::{
    handle_verify_account_with_opener, reorder_pinned_models, validate_https_browser_url,
};
use super::state::now_ms;
use super::{handles, service};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "kettu-agent-profile-test-{}-{}-{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write(&self, rel: &str, body: &str) {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(full, body).expect("write test file");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn handles_only_owned_actions() {
    for action in [
        "agentPage",
        "agentDetails",
        "agentLightModels",
        "agentCommands",
        "agentShowCommand",
    ] {
        assert!(handles(action), "expected handles({action}) == true");
    }
    for other in ["get", "patch", "agentsOverview", "agentCheck", "themeState"] {
        assert!(!handles(other), "expected handles({other}) == false");
    }
    let tmp = TempDir::new("unsupported");
    assert_eq!(
        service(
            tmp.path(),
            &json!({}),
            &json!({}),
            &json!({ "action": "unknown" })
        ),
        Err("unsupported_op")
    );
}

#[test]
fn user_commands_list_validate_and_reveal_safely() {
    let tmp = TempDir::new("commands");
    tmp.write(
        "marketplace/commands/review.md",
        "---\ndescription: Review changes carefully\n---\nCheck the diff.\n",
    );
    let raw = json!({ "version": 1 });

    let (res, next) = service(
        tmp.path(),
        &raw,
        &json!({}),
        &json!({ "action": "agentCommands" }),
    )
    .expect("agentCommands succeeds");
    assert!(next.is_none());
    assert_eq!(
        res,
        json!({
            "commands": [{ "name": "review", "description": "Review changes carefully" }]
        })
    );

    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({}),
            &json!({ "action": "agentCommands", "file": "extra" })
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({}),
            &json!({ "action": "agentShowCommand", "name": "../review" })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({}),
            &json!({ "action": "agentShowCommand", "name": "missing-cmd" })
        ),
        Err("not_found")
    );
    assert_eq!(
        service(
            Path::new("relative-profile"),
            &raw,
            &json!({}),
            &json!({ "action": "agentCommands" })
        ),
        Err("operation_restricted")
    );

    let revealed: RefCell<Option<(PathBuf, bool)>> = RefCell::new(None);
    let req = json!({ "action": "agentShowCommand", "name": "review" });
    let (show_res, show_next) = handle_with_revealer(
        tmp.path(),
        &raw,
        "agentShowCommand",
        req.as_object().unwrap(),
        |path, is_dir| {
            *revealed.borrow_mut() = Some((path.to_path_buf(), is_dir));
            Ok(())
        },
    )
    .expect("show specific command");
    assert!(show_next.is_none());
    assert_eq!(show_res["commands"][0]["name"], "review");
    let (target, is_dir) = revealed.borrow().clone().expect("revealer called");
    assert!(!is_dir);
    assert!(target.ends_with("review.md"));

    // Omitting `name` creates `<profile>/marketplace/commands` if missing and reveals directory.
    let empty_tmp = TempDir::new("commands-empty");
    let dir_req = json!({ "action": "agentShowCommand" });
    let revealed_dir: RefCell<Option<(PathBuf, bool)>> = RefCell::new(None);
    let (dir_res, _) = handle_with_revealer(
        empty_tmp.path(),
        &raw,
        "agentShowCommand",
        dir_req.as_object().unwrap(),
        |path, is_dir| {
            *revealed_dir.borrow_mut() = Some((path.to_path_buf(), is_dir));
            Ok(())
        },
    )
    .expect("show commands folder");
    assert_eq!(dir_res, json!({ "commands": [] }));
    let (dir_target, was_dir) = revealed_dir.borrow().clone().expect("dir revealer called");
    assert!(was_dir);
    assert!(dir_target.is_dir());
}

#[test]
fn agent_details_resolves_locations_env_overrides_and_added_folders() {
    let tmp = TempDir::new("details");
    let home = tmp.path().join("home");
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    fs::write(codex_dir.join("config.toml"), "model = \"gpt-6\"\n").expect("write config");

    let custom_dir = home.join("work-codex");
    fs::create_dir_all(&custom_dir).expect("create work dir");

    let raw = json!({
        "version": 1,
        "agentRegistrationVersion": 1,
        "agents": { "codex": { "enabled": true } },
        "addedAgents": [
            {
                "id": "codex~work",
                "name": "Work Codex",
                "configDir": custom_dir.to_string_lossy(),
                "created": true
            }
        ]
    });

    let empty_env: HashMap<String, String> = HashMap::new();
    let get_env = |name: &str| empty_env.get(name).cloned();

    let req = json!({ "action": "agentDetails", "agentId": "codex" });
    let (res, next) = handle_agent_details_with_env(
        tmp.path(),
        &raw,
        req.as_object().unwrap(),
        &home,
        PlatformKind::Linux,
        &get_env,
    )
    .expect("codex details");
    assert!(next.is_none());
    assert_eq!(res["agentId"], "codex");
    let config = res["config"].as_array().unwrap();
    assert_eq!(config.len(), 3);
    assert_eq!(
        config[0],
        json!({ "id": "folder", "label": "~/.codex", "exists": true, "envVar": null })
    );
    assert_eq!(
        config[1],
        json!({ "id": "settings", "label": "~/.codex/config.toml", "exists": true, "envVar": null })
    );
    assert_eq!(
        config[2],
        json!({ "id": "instructions", "label": "~/.codex/AGENTS.md", "exists": false, "envVar": null })
    );

    // Added agent uses its chosen configDir and omits envVar.
    let work_req = json!({ "action": "agentDetails", "agentId": "codex~work" });
    let (work_res, _) = handle_agent_details_with_env(
        tmp.path(),
        &raw,
        work_req.as_object().unwrap(),
        &home,
        PlatformKind::Linux,
        &get_env,
    )
    .expect("added agent details");
    assert_eq!(work_res["config"][0]["label"], "~/work-codex");
    assert_eq!(work_res["config"][0]["exists"], true);
    assert_eq!(work_res["config"][0]["envVar"], Value::Null);

    // Unregistered added agent and fake-agent are rejected.
    let missing_req = json!({ "action": "agentDetails", "agentId": "codex~unknown" });
    assert_eq!(
        handle_agent_details_with_env(
            tmp.path(),
            &raw,
            missing_req.as_object().unwrap(),
            &home,
            PlatformKind::Linux,
            &get_env,
        ),
        Err("invalid_request")
    );
    let fake_req = json!({ "action": "agentDetails", "agentId": "fake-agent" });
    assert_eq!(
        handle_agent_details_with_env(
            tmp.path(),
            &raw,
            fake_req.as_object().unwrap(),
            &home,
            PlatformKind::Linux,
            &get_env,
        ),
        Err("invalid_request")
    );
    let extra_req = json!({ "action": "agentDetails", "agentId": "codex", "extra": 1 });
    assert_eq!(
        handle_agent_details_with_env(
            tmp.path(),
            &raw,
            extra_req.as_object().unwrap(),
            &home,
            PlatformKind::Linux,
            &get_env,
        ),
        Err("unexpected_field")
    );
}

#[test]
fn dsh_diagnostics_scans_active_and_sibling_profiles_offline() {
    let tmp = TempDir::new("dsh");
    let dsh_home = tmp.path().join("dsh");
    fs::create_dir_all(dsh_home.join("profiles/sdk-preset/node_modules/my-plugin/locale"))
        .expect("create active plugin");
    fs::write(
        dsh_home.join("profiles/sdk-preset/package.json"),
        &json!({
            "dependencies": {
                "@deepseek-ai/dsh-base": "0.4.1",
                "my-plugin": "1.2.3"
            },
            "dsh": { "profile": { "bundles": ["my-plugin"] } }
        })
        .to_string(),
    )
    .expect("write active package.json");
    fs::write(
        dsh_home.join("profiles/sdk-preset/node_modules/my-plugin/package.json"),
        &json!({
            "name": "my-plugin",
            "version": "1.2.3",
            "description": "Fallback desc",
            "exports": { "./client": "./client.js" }
        })
        .to_string(),
    )
    .expect("write plugin manifest");
    fs::write(
        dsh_home.join("profiles/sdk-preset/node_modules/my-plugin/locale/en.json"),
        &json!({ "meta": { "title": "My Plugin", "description": "Helpful plugin" } }).to_string(),
    )
    .expect("write locale");
    fs::write(
        dsh_home.join("profiles/sdk-preset/compatibility.json"),
        "{corrupt-json",
    )
    .expect("write corrupt compatibility");

    // Sibling profile plugin.
    fs::create_dir_all(dsh_home.join("profiles/desktop")).expect("create desktop profile");
    fs::write(
        dsh_home.join("profiles/desktop/package.json"),
        &json!({ "dependencies": { "desktop-only-plugin": "0.9.0" } }).to_string(),
    )
    .expect("write desktop package.json");

    let diag = scan_dsh_diagnostics(&dsh_home, Some("0.4.1"), "en");
    assert_eq!(diag["profile"], "sdk-preset");
    assert_eq!(diag["supportsPresets"], true);
    assert_eq!(diag["profileExists"], true);
    assert_eq!(diag["active"].as_array().unwrap().len(), 1);
    assert_eq!(diag["active"][0]["name"], "my-plugin");
    assert_eq!(diag["active"][0]["title"], "My Plugin");
    assert_eq!(diag["active"][0]["description"], "Helpful plugin");
    assert_eq!(diag["active"][0]["version"], "1.2.3");
    assert_eq!(diag["active"][0]["clientUi"], true);
    assert_eq!(diag["active"][0]["status"], "enabled");
    assert_eq!(diag["others"].as_array().unwrap().len(), 1);
    assert_eq!(diag["others"][0]["name"], "desktop-only-plugin");
    assert_eq!(diag["others"][0]["profiles"], json!(["desktop"]));
    assert!(!diag["warnings"].as_array().unwrap().is_empty());

    // Non-deepseek agent is rejected.
    assert_eq!(
        service(
            tmp.path(),
            &json!({}),
            &json!({}),
            &json!({ "action": "agentPage", "op": "dsh", "agentId": "codex" })
        ),
        Err("invalid_request")
    );
}

#[test]
fn agent_page_models_role_lines_origins_and_quotas() {
    let tmp = TempDir::new("models");
    let secret = "sk-never-leak-this-secret-value-123456";
    let future_reset = now_ms() + 600_000;

    tmp.write(
        "state/agents.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "account": { "kind": "account", "label": "ChatGPT Plus" },
                    "limits": [
                        {
                            "window": "five_hour",
                            "label": "5h",
                            "usedPercent": 40,
                            "resetsAt": future_reset,
                            "state": "ok",
                            "observedAt": now_ms()
                        }
                    ]
                },
                "antigravity": {
                    "limitsError": "VALIDATION_REQUIRED",
                    "limitsErrorAction": {
                        "url": format!("https://user:{secret}@example.com/bad"),
                        "learnMoreUrl": "https://support.google.com/accounts?p=al_alert"
                    }
                }
            }
        })
        .to_string(),
    );

    tmp.write(
        "state/agent-options.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "pinned": ["old", "missing", "a", "b"],
                    "observedAt": 1700000000000_i64,
                    "config": [
                        {
                            "id": "model",
                            "name": "Model",
                            "type": "select",
                            "category": "model",
                            "value": "b",
                            "choices": [
                                { "value": "old", "shownAs": "a", "name": "Alias" },
                                { "value": "a", "name": "First", "contextWindow": 128000 },
                                { "value": "b", "name": "Second" },
                                { "value": "kettu_partial", "name": "Internal" },
                                { "value": "kettu-provider:forged/hidden", "name": "Internal" }
                            ]
                        },
                        {
                            "id": "effort",
                            "name": "Effort",
                            "type": "select",
                            "category": "thought_level",
                            "value": "low",
                            "choices": [{ "value": "low", "name": "Low" }]
                        }
                    ],
                    "noLevels": ["b"]
                }
            }
        })
        .to_string(),
    );

    tmp.write(
        "state/providers.json",
        &json!({
            "version": 1,
            "providers": [
                {
                    "id": "r1",
                    "name": "Relay",
                    "endpoints": { "responses": format!("https://one.invalid/{secret}") },
                    "models": [
                        { "id": "one/mini", "name": "Mini", "enabled": true, "contextWindow": 120000, "codexKeepsWindow": true },
                        { "id": "two/mini", "name": "Mini", "enabled": true, "contextWindow": 250000 },
                        { "id": "off", "enabled": false },
                        { "id": "gone", "enabled": true, "missingUpstream": true }
                    ]
                },
                {
                    "id": "r2",
                    "name": "Relay",
                    "endpoints": { "responses": "https://two.invalid/v1" },
                    "models": [
                        { "id": "one/mini", "name": "Mini", "enabled": true, "contextWindow": 120000, "codexKeepsWindow": true },
                        { "id": "two/mini", "name": "Mini", "enabled": true, "contextWindow": 250000 }
                    ]
                }
            ]
        })
        .to_string(),
    );

    tmp.write(
        "state/agent-providers.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "officialDisabled": false,
                    "bindings": [
                        { "providerId": "r1" },
                        { "providerId": "r2", "terminal": { "enabled": true } }
                    ]
                }
            }
        })
        .to_string(),
    );

    let raw = json!({
        "version": 1,
        "agentRegistrationVersion": 1,
        "agents": {
            "codex": { "enabled": true },
            "antigravity": { "enabled": true }
        },
        "startModes": { "codex": "agent-full-access" }
    });
    let snapshot = json!({
        "appearance": {
            "modelLine": {
                "order": ["source", "model", "effort"],
                "hidden": ["effort"],
                "source": "nearest"
            }
        }
    });

    let (models_res, next) = service(
        tmp.path(),
        &raw,
        &snapshot,
        &json!({ "action": "agentPage", "agentId": "codex", "op": "models" }),
    )
    .expect("models ok");
    assert!(next.is_none());
    assert!(!models_res.to_string().contains(secret));
    assert_eq!(models_res["aliases"], json!({ "old": "a" }));
    assert_eq!(models_res["writes"], true);
    assert_eq!(models_res["storedModeDanger"], true);
    assert_eq!(models_res["refresh"], Value::Null);
    assert_eq!(models_res["quotas"]["codex"]["defaultModel"], "b");
    assert_eq!(models_res["quotas"]["codex"]["readings"][""]["left"], 60.0);

    let rows = models_res["rows"].as_array().unwrap();
    let row_ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(
        row_ids,
        vec![
            "a",
            "b",
            "kettu-provider:r1/one/mini",
            "kettu-provider:r1/two/mini",
            "kettu-provider:r2/one/mini",
            "kettu-provider:r2/two/mini",
        ]
    );
    assert_eq!(rows[0]["efforts"], json!([{ "id": "low", "name": "Low" }]));
    assert_eq!(rows[1]["efforts"], json!([]));
    assert_eq!(rows[0]["context"], "128K");
    assert_eq!(rows[2]["context"], "");
    assert_eq!(rows[3]["context"], "250K");
    assert_eq!(rows[2]["compactKey"], Value::Null);
    assert_eq!(rows[2]["source"], "Relay \u{00b7} one.invalid");
    assert_eq!(rows[2]["upstream"], "one");
    assert_eq!(rows[3]["upstream"], "two");

    // `refreshModels` reports "later" honestly without executing external CLIs.
    let (refresh_res, _) = service(
        tmp.path(),
        &raw,
        &snapshot,
        &json!({ "action": "agentPage", "agentId": "codex", "op": "refreshModels" }),
    )
    .expect("refreshModels ok");
    assert_eq!(refresh_res["refresh"], "later");

    // `roleModels` formats model line using snapshot appearance settings.
    let (role_lines, _) = service(
        tmp.path(),
        &raw,
        &snapshot,
        &json!({
            "action": "agentPage",
            "op": "roleModels",
            "roles": [["codex", "kettu-provider:r1/one/mini", "high"], ["codex", "", ""]]
        }),
    )
    .expect("roleModels ok");
    assert_eq!(role_lines, json!(["one \u{00b7} Mini", null]));

    // Verification notice rejects credential-bearing URL and falls back for antigravity.
    let (agy_res, _) = service(
        tmp.path(),
        &raw,
        &snapshot,
        &json!({ "action": "agentPage", "agentId": "antigravity", "op": "models" }),
    )
    .expect("antigravity models ok");
    assert_eq!(
        agy_res["verifyAccount"],
        json!({ "verify": true, "help": true, "fallback": true })
    );
    assert!(!agy_res.to_string().contains(secret));

    // `verifyAccount` launches validated HTTPS URL via opener.
    let opened: RefCell<Option<String>> = RefCell::new(None);
    let verify_req = json!({
        "action": "agentPage",
        "agentId": "antigravity",
        "op": "verifyAccount",
        "link": "verify"
    });
    let (verify_res, _) = handle_verify_account_with_opener(
        tmp.path(),
        &raw,
        "antigravity",
        verify_req.as_object().unwrap(),
        |url| {
            *opened.borrow_mut() = Some(url.to_owned());
            Ok(())
        },
    )
    .expect("verifyAccount ok");
    assert_eq!(
        verify_res,
        json!({ "agentId": "antigravity", "opened": true })
    );
    assert_eq!(
        opened.borrow().as_deref(),
        Some("https://myaccount.google.com/security")
    );
}

#[test]
fn agent_page_unpin_reorder_and_gateway_mutations_persist_atomically() {
    let tmp = TempDir::new("mutations");
    let raw = json!({
        "version": 1,
        "agentRegistrationVersion": 1,
        "agents": { "codex": { "enabled": true } }
    });
    tmp.write(
        "state/agent-options.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "pinned": ["old", "missing", "a", "b"],
                    "config": [
                        {
                            "id": "model",
                            "name": "Model",
                            "type": "select",
                            "category": "model",
                            "value": "a",
                            "choices": [
                                { "value": "old", "shownAs": "a", "name": "Alias" },
                                { "value": "a", "name": "First" },
                                { "value": "b", "name": "Second" }
                            ]
                        }
                    ],
                    "remembered": {}
                }
            }
        })
        .to_string(),
    );

    // Pure reorder helper matches TS contract.
    assert_eq!(
        reorder_pinned_models(
            &["old".into(), "missing".into(), "a".into(), "b".into()],
            &["b".into(), "old".into(), "a".into()]
        ),
        vec!["b", "missing", "old", "a"]
    );

    let (reordered_ov, next) = service(
        tmp.path(),
        &raw,
        &json!({}),
        &json!({ "action": "agentPage", "agentId": "codex", "op": "reorder", "ids": ["b", "a"] }),
    )
    .expect("reorder ok");
    assert!(next.is_none());
    assert_eq!(
        reordered_ov["agents"][0]["pinnedModels"],
        json!(["b", "missing", "old", "a"])
    );

    let (unpinned_ov, _) = service(
        tmp.path(),
        &raw,
        &json!({}),
        &json!({ "action": "agentPage", "agentId": "codex", "op": "unpin", "ids": ["a"] }),
    )
    .expect("unpin ok");
    assert_eq!(
        unpinned_ov["agents"][0]["pinnedModels"],
        json!(["b", "missing"])
    );

    // Gateway cached read, ticks, and policy updates.
    tmp.write(
        "state/agent-gateways.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "address": "127.0.0.1:8080",
                    "checkedAt": 1,
                    "newModels": "all",
                    "models": [
                        { "id": "gpt-6", "name": "GPT 6", "enabled": true, "contextWindow": 200000 },
                        { "id": "claude-sonnet-5", "name": "Sonnet 5", "enabled": false, "contextWindow": 1000000 },
                        { "id": "gone", "name": "Gone", "enabled": true, "missingUpstream": true }
                    ]
                }
            }
        })
        .to_string(),
    );

    let (gw_stale, _) = service(
        tmp.path(),
        &raw,
        &json!({}),
        &json!({ "action": "agentPage", "agentId": "codex", "op": "gateway" }),
    )
    .expect("stale gateway read");
    assert_eq!(gw_stale["refreshFailed"], true);
    assert_eq!(gw_stale["models"].as_array().unwrap().len(), 2);
    // Anthropic sorts before OpenAI per MAKERS order.
    assert_eq!(gw_stale["models"][0]["maker"], "Anthropic");
    assert_eq!(gw_stale["models"][0]["context"], "1M");
    assert_eq!(gw_stale["models"][1]["maker"], "OpenAI");

    let (gw_readonly, _) = service(
        tmp.path(),
        &raw,
        &json!({}),
        &json!({ "action": "agentPage", "agentId": "codex", "op": "readGateway" }),
    )
    .expect("readGateway ok");
    assert_eq!(gw_readonly["refreshFailed"], false);

    let (gw_ticked, _) = service(
        tmp.path(),
        &raw,
        &json!({}),
        &json!({
            "action": "agentPage",
            "agentId": "codex",
            "op": "gatewayTicks",
            "ids": ["claude-sonnet-5"],
            "enabled": true
        }),
    )
    .expect("gatewayTicks ok");
    assert_eq!(gw_ticked["models"][0]["enabled"], true);

    let (gw_policy, _) = service(
        tmp.path(),
        &raw,
        &json!({}),
        &json!({
            "action": "agentPage",
            "agentId": "codex",
            "op": "gatewayPolicy",
            "newModels": "none"
        }),
    )
    .expect("gatewayPolicy ok");
    assert_eq!(gw_policy["newModels"], "none");

    // Validation errors on gateway ops.
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({}),
            &json!({ "action": "agentPage", "agentId": "codex", "op": "gatewayTicks", "ids": ["a", "a"], "enabled": true })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({}),
            &json!({ "action": "agentPage", "agentId": "codex", "op": "gatewayPolicy", "newModels": "bad" })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({}),
            &json!({ "action": "agentPage", "agentId": "codex", "op": "gateway", "extra": 1 })
        ),
        Err("unexpected_field")
    );
}

#[test]
fn light_models_filters_by_eligibility_and_projects_provider_models() {
    let tmp = TempDir::new("light");
    tmp.write(
        "state/agents.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": { "init": { "version": "0.178.0", "capabilities": {} } },
                "antigravity": { "init": { "version": "1.5.12", "capabilities": {} } },
                "deepseek": { "init": { "version": "0.4.1", "capabilities": {} } }
            }
        })
        .to_string(),
    );
    tmp.write(
        "state/agent-options.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "config": [
                        {
                            "id": "model",
                            "name": "Model",
                            "type": "select",
                            "category": "model",
                            "value": "gpt-6",
                            "choices": [
                                { "value": "gpt-6", "name": "GPT-6", "group": "Official" },
                                { "value": "gpt-6-old", "name": "Old", "shownAs": "gpt-6" }
                            ]
                        }
                    ]
                }
            }
        })
        .to_string(),
    );
    tmp.write(
        "state/providers.json",
        &json!({
            "version": 1,
            "providers": [
                {
                    "id": "relay",
                    "name": "Relay",
                    "endpoints": { "responses": "https://relay.example.com/v1" },
                    "models": [
                        { "id": "fast/mini", "name": "Fast Mini", "enabled": true }
                    ]
                }
            ]
        })
        .to_string(),
    );
    tmp.write(
        "state/agent-providers.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "officialDisabled": false,
                    "bindings": [{ "providerId": "relay" }]
                }
            }
        })
        .to_string(),
    );

    let raw = json!({
        "version": 1,
        "agentRegistrationVersion": 1,
        "agents": {
            "codex": { "enabled": true },
            "antigravity": { "enabled": true },
            "deepseek": { "enabled": true },
            "pi": { "enabled": true }
        },
        "disabledAgents": ["pi"]
    });

    assert_eq!(
        service(
            tmp.path(),
            &raw,
            &json!({}),
            &json!({ "action": "agentLightModels", "read": "true" })
        ),
        Err("invalid_request")
    );

    let (res, next) = service(
        tmp.path(),
        &raw,
        &json!({}),
        &json!({ "action": "agentLightModels", "read": false }),
    )
    .expect("light models ok");
    assert!(next.is_none());
    let list = res.as_array().unwrap();
    // Only codex is eligible: antigravity 1.5.12 < 1.5.19, deepseek is not light-eligible, pi is disabled.
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], "codex");
    assert_eq!(list[0]["failed"], false);
    let models = list[0]["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["id"], "gpt-6");
    assert_eq!(models[0]["provider"], false);
    assert_eq!(models[0]["aliases"], json!(["gpt-6-old"]));
    assert_eq!(models[1]["id"], "kettu-provider:relay/fast/mini");
    assert_eq!(models[1]["provider"], true);
    assert_eq!(models[1]["group"], "Relay");
}

#[test]
fn https_browser_url_validator_rejects_unsafe_inputs() {
    assert!(validate_https_browser_url("https://myaccount.google.com/security").is_some());
    assert!(validate_https_browser_url("http://myaccount.google.com/security").is_none());
    assert!(validate_https_browser_url("https://user:pass@example.com/path").is_none());
    assert!(validate_https_browser_url("https://internal.local/path").is_none());
    assert!(validate_https_browser_url("https://192.168.1.1/admin").is_none());
    assert!(validate_https_browser_url("https://singlelabel/path").is_none());
    assert!(validate_https_browser_url("https://example.com/a\nb").is_none());
}
