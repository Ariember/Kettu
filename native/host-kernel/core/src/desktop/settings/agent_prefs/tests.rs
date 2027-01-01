//! Focused offline unit tests for native `settings::agent_prefs` handlers.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::auto_compact::{
    ConfigEnv, canonical_claude_model, handle_read_with_env, handle_write_with_env,
    is_synthetic_claude_gateway_alias,
};
use super::{handles, service};
use crate::desktop::settings::{SETTINGS_FILE_NAME, load_settings};

struct TempProfile(PathBuf);

impl TempProfile {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "oinas-agent-prefs-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp profile dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &str) {
        let target = self.0.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(target, content).expect("write temp file");
    }

    fn read_json(&self, rel: &str) -> Value {
        let text = fs::read_to_string(self.0.join(rel)).expect("read json");
        serde_json::from_str(&text).expect("parse json")
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn find_agent<'a>(overview: &'a Value, id: &str) -> &'a Value {
    overview["agents"]
        .as_array()
        .expect("overview agents array")
        .iter()
        .find(|item| item["id"] == id)
        .expect("agent present in overview")
}

#[test]
fn handles_only_supported_agent_pref_actions() {
    for action in [
        "agentToggle",
        "agentStartMode",
        "agentRename",
        "agentSetColor",
        "agentSetPinnedModels",
        "agentAutoCompact",
        "agentSetAutoCompact",
    ] {
        assert!(handles(action), "expected handles({action}) == true");
    }
    for other in [
        "get",
        "patch",
        "agentAdd",
        "agentRemove",
        "unknownAction",
        "",
    ] {
        assert!(!handles(other), "expected handles({other}) == false");
    }

    let dir = TempProfile::new("unsupported");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");
    assert_eq!(
        service(dir.path(), &raw, &snap, &json!({ "action": "agentAdd" })),
        Err("unsupported_op")
    );
    assert!(!dir.path().join(SETTINGS_FILE_NAME).exists());
}

#[test]
fn agent_toggle_persists_idempotently_and_preserves_untouched_fields() {
    let dir = TempProfile::new("toggle");
    let initial = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "networkProxy": { "sealedUrl": "opaque-secret", "noProxy": "localhost" },
        "detected": ["claude-code", "codex"],
        "onboarding": { "done": true, "step": "agents" }
    });
    dir.write(SETTINGS_FILE_NAME, &initial.to_string());
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // Disable codex.
    let (ov, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentToggle", "agentId": "codex", "enabled": false }),
    )
    .expect("disable codex");
    let (raw1, snap1) = next.expect("should persist change");
    assert_eq!(raw1["disabledAgents"], json!(["codex"]));
    assert_eq!(raw1["networkProxy"]["sealedUrl"], json!("opaque-secret"));
    assert_eq!(find_agent(&ov, "codex")["disabled"], json!(true));
    assert_eq!(
        dir.read_json(SETTINGS_FILE_NAME)["disabledAgents"],
        json!(["codex"])
    );

    // Repeating same toggle is a no-op with None state update.
    let (ov_same, next_same) = service(
        dir.path(),
        &raw1,
        &snap1,
        &json!({ "action": "agentToggle", "agentId": "codex", "enabled": false }),
    )
    .expect("idempotent disable");
    assert!(next_same.is_none());
    assert_eq!(find_agent(&ov_same, "codex")["disabled"], json!(true));

    // Re-enabling codex removes disabledAgents completely.
    let (ov2, next2) = service(
        dir.path(),
        &raw1,
        &snap1,
        &json!({ "action": "agentToggle", "agentId": "codex", "enabled": true }),
    )
    .expect("re-enable codex");
    let (raw2, _snap2) = next2.expect("should persist re-enable");
    assert!(raw2.get("disabledAgents").is_none());
    assert_eq!(find_agent(&ov2, "codex")["disabled"], json!(false));

    // Reject fake-agent, bad types, and extra fields.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentToggle", "agentId": "fake-agent", "enabled": false }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentToggle", "agentId": "codex", "enabled": "no" }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentToggle", "agentId": "codex", "enabled": false, "extra": 1 }),
        ),
        Err("invalid_request")
    );
}

#[test]
fn agent_start_mode_validates_harnesses_sets_and_clears() {
    let dir = TempProfile::new("start-mode");
    let initial = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "detected": ["claude-code", "codex", "opencode"],
        "onboarding": { "done": true, "step": "agents" }
    });
    dir.write(SETTINGS_FILE_NAME, &initial.to_string());
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // Set start mode on codex.
    let (ov, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentStartMode", "agentId": "codex", "mode": "read-only" }),
    )
    .expect("set startMode");
    let (raw1, snap1) = next.expect("persisted");
    assert_eq!(raw1["startModes"]["codex"], json!("read-only"));
    assert_eq!(find_agent(&ov, "codex")["startMode"], json!("read-only"));

    // Idempotent set returns None.
    let (_, next_same) = service(
        dir.path(),
        &raw1,
        &snap1,
        &json!({ "action": "agentStartMode", "agentId": "codex", "mode": "read-only" }),
    )
    .expect("idempotent startMode");
    assert!(next_same.is_none());

    // Clear with null removes startModes key when empty.
    let (ov2, next2) = service(
        dir.path(),
        &raw1,
        &snap1,
        &json!({ "action": "agentStartMode", "agentId": "codex", "mode": null }),
    )
    .expect("clear startMode");
    let (raw2, _) = next2.expect("persisted clear");
    assert!(raw2.get("startModes").is_none());
    assert!(find_agent(&ov2, "codex")["startMode"].is_null());

    // Reject harness that does not take start mode, empty mode, or NUL byte.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentStartMode", "agentId": "opencode", "mode": "plan" }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentStartMode", "agentId": "codex", "mode": "" }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentStartMode", "agentId": "codex", "mode": "a\0b" }),
        ),
        Err("invalid_request")
    );
}

#[test]
fn agent_rename_and_set_color_handle_default_and_added_agents() {
    let dir = TempProfile::new("rename-color");
    let added_dir = dir.path().join("added-codex");
    fs::create_dir_all(&added_dir).expect("create added dir");
    let initial = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "detected": ["codex"],
        "agentOverrides": { "pi": { "permissionModes": true } },
        "addedAgents": [
            {
                "id": "codex~work",
                "name": "Codex Work",
                "configDir": added_dir.to_string_lossy(),
                "created": true,
                "color": "teal"
            }
        ],
        "onboarding": { "done": true, "step": "agents" }
    });
    dir.write(SETTINGS_FILE_NAME, &initial.to_string());
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // Rename default agent writes agentOverrides.codex.name and preserves pi.permissionModes.
    let (ov, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentRename", "agentId": "codex", "name": "  Primary Codex  " }),
    )
    .expect("rename default");
    let (raw1, snap1) = next.expect("persisted rename");
    assert_eq!(
        raw1["agentOverrides"]["codex"]["name"],
        json!("Primary Codex")
    );
    assert_eq!(raw1["agentOverrides"]["pi"]["permissionModes"], json!(true));
    assert_eq!(find_agent(&ov, "codex")["name"], json!("Primary Codex"));

    // Rename added agent updates addedAgents entry.
    let (ov2, next2) = service(
        dir.path(),
        &raw1,
        &snap1,
        &json!({ "action": "agentRename", "agentId": "codex~work", "name": "Team Codex" }),
    )
    .expect("rename added");
    let (raw2, snap2) = next2.expect("persisted added rename");
    assert_eq!(raw2["addedAgents"][0]["name"], json!("Team Codex"));
    assert_eq!(find_agent(&ov2, "codex~work")["name"], json!("Team Codex"));

    // Set color on added agent.
    let (ov3, next3) = service(
        dir.path(),
        &raw2,
        &snap2,
        &json!({ "action": "agentSetColor", "agentId": "codex~work", "color": "violet" }),
    )
    .expect("set color");
    let (raw3, snap3) = next3.expect("persisted color");
    assert_eq!(raw3["addedAgents"][0]["color"], json!("violet"));
    assert_eq!(find_agent(&ov3, "codex~work")["color"], json!("violet"));

    // Idempotent color returns None.
    let (_, next_same) = service(
        dir.path(),
        &raw3,
        &snap3,
        &json!({ "action": "agentSetColor", "agentId": "codex~work", "color": "violet" }),
    )
    .expect("idempotent color");
    assert!(next_same.is_none());

    // Reject invalid names, unknown added agent, default agent color, bad color.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentRename", "agentId": "codex", "name": "   " }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentRename", "agentId": "codex", "name": "bad\nname" }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentRename", "agentId": "codex~missing", "name": "X" }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentSetColor", "agentId": "codex", "color": "teal" }),
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentSetColor", "agentId": "codex~work", "color": "cyan" }),
        ),
        Err("invalid_request")
    );
}

#[test]
fn agent_set_pinned_models_persists_dedups_clears_and_enforces_limit() {
    let dir = TempProfile::new("pinned");
    let initial = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "detected": ["claude-code", "codex"],
        "onboarding": { "done": true, "step": "agents" }
    });
    dir.write(SETTINGS_FILE_NAME, &initial.to_string());
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load");

    // Creates provisional entry in state/agent-options.json and returns None for settings state.
    let (ov, next) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "agentSetPinnedModels",
            "agentId": "claude-code",
            "models": ["claude-opus-4-6", "claude-sonnet-4-6", "claude-opus-4-6"]
        }),
    )
    .expect("set pinned");
    assert!(next.is_none());
    assert_eq!(
        find_agent(&ov, "claude-code")["pinnedModels"],
        json!(["claude-opus-4-6", "claude-sonnet-4-6"])
    );
    let stored = dir.read_json("state/agent-options.json");
    assert_eq!(
        stored["agents"]["claude-code"]["pinned"],
        json!(["claude-opus-4-6", "claude-sonnet-4-6"])
    );
    assert_eq!(stored["agents"]["claude-code"]["provisional"], json!(true));

    // Preserves other top-level keys and agent entries, allows up to 8 pins.
    let eight: Vec<String> = (1..=8).map(|i| format!("m{i}")).collect();
    let (ov8, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "agentSetPinnedModels",
            "agentId": "claude-code",
            "models": eight
        }),
    )
    .expect("set 8 pins");
    assert_eq!(
        find_agent(&ov8, "claude-code")["pinnedModels"],
        json!(eight)
    );

    // Rejects 9 distinct models with conflict.
    let nine: Vec<String> = (1..=9).map(|i| format!("m{i}")).collect();
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({
                "action": "agentSetPinnedModels",
                "agentId": "claude-code",
                "models": nine
            }),
        ),
        Err("conflict")
    );

    // Rejects padded or control model ids with invalid_request.
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({
                "action": "agentSetPinnedModels",
                "agentId": "claude-code",
                "models": [" bad "]
            }),
        ),
        Err("invalid_request")
    );

    // Clearing with empty array removes pinned field.
    let (ov_clear, _) = service(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "agentSetPinnedModels",
            "agentId": "claude-code",
            "models": []
        }),
    )
    .expect("clear pins");
    assert_eq!(
        find_agent(&ov_clear, "claude-code")["pinnedModels"],
        json!([])
    );
    assert!(
        dir.read_json("state/agent-options.json")["agents"]["claude-code"]
            .get("pinned")
            .is_none()
    );

    // Corrupt agent-options.json fails closed with request_failed.
    dir.write("state/agent-options.json", "{not json");
    assert_eq!(
        service(
            dir.path(),
            &raw,
            &snap,
            &json!({
                "action": "agentSetPinnedModels",
                "agentId": "claude-code",
                "models": ["m1"]
            }),
        ),
        Err("request_failed")
    );
}

#[test]
fn auto_compact_claude_code_json_and_synthetic_alias_filtering() {
    assert_eq!(
        canonical_claude_model("Claude-Opus-4-6-20260101[1m]"),
        "claude-opus-4-6"
    );
    assert!(is_synthetic_claude_gateway_alias(
        "anthropic/magpie-6893172139"
    ));
    assert!(is_synthetic_claude_gateway_alias(
        "mythos-magpie-4311473857"
    ));
    assert!(is_synthetic_claude_gateway_alias(
        "magpie-1234567890.anthropic.claude-opus-5-5"
    ));
    assert!(!is_synthetic_claude_gateway_alias("claude-sonnet-5-5"));

    let dir = TempProfile::new("ac-claude");
    let home = dir.path().join("home");
    fs::create_dir_all(home.join(".claude")).expect("create .claude");
    dir.write(
        "home/.claude/settings.json",
        &json!({
            "theme": "dark",
            "autoCompactWindow": 200000,
            "modelSettings": {
                "claude-opus-4-6-20260101": { "autoCompactWindow": 256000, "extra": true },
                "anthropic/magpie-6893172139": { "autoCompactWindow": 160000 }
            }
        })
        .to_string(),
    );
    dir.write(
        "state/agent-options.json",
        &json!({
            "version": 1,
            "agents": {
                "claude-code": {
                    "config": [
                        {
                            "id": "model",
                            "name": "Model",
                            "category": "model",
                            "type": "select",
                            "value": "opus",
                            "choices": [
                                { "value": "opus", "name": "Opus 4.6", "modelId": "claude-opus-4-6-20260101" },
                                { "value": "sonnet", "name": "Sonnet 4.6", "modelId": "claude-sonnet-4-6" }
                            ]
                        }
                    ],
                    "remembered": {}
                }
            }
        })
        .to_string(),
    );

    let raw = json!({ "version": 1, "detected": ["claude-code"] });
    let snap = json!({});
    let env = ConfigEnv::synthetic(home.clone(), vec![]);

    let (read_val, next) = handle_read_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({ "action": "agentAutoCompact", "agentId": "claude-code" })
            .as_object()
            .unwrap(),
        "claude-code",
        &env,
    )
    .expect("read claude autoCompact");
    assert!(next.is_none());
    assert_eq!(read_val["status"], json!("ready"));
    assert_eq!(read_val["unit"], json!("window"));
    assert_eq!(read_val["all"], json!(200_000));
    assert!(read_val.get("file").is_none());
    let models = read_val["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["model"], json!("claude-opus-4-6"));
    assert_eq!(models[0]["value"], json!(256_000));
    assert_eq!(models[1]["model"], json!("claude-sonnet-4-6"));
    assert!(models[1]["value"].is_null());

    // Update per-model window and confirm existing spelling & extra keys are preserved.
    let (saved, _) = handle_write_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({
            "action": "agentSetAutoCompact",
            "agentId": "claude-code",
            "model": "claude-opus-4-6",
            "value": 300_000
        })
        .as_object()
        .unwrap(),
        "claude-code",
        &env,
    )
    .expect("write claude model window");
    assert_eq!(saved["models"][0]["value"], json!(300_000));
    let on_disk = dir.read_json("home/.claude/settings.json");
    assert_eq!(on_disk["theme"], json!("dark"));
    assert_eq!(
        on_disk["modelSettings"]["claude-opus-4-6-20260101"]["autoCompactWindow"],
        json!(300_000)
    );
    assert_eq!(
        on_disk["modelSettings"]["claude-opus-4-6-20260101"]["extra"],
        json!(true)
    );

    // Clear per-model window keeps `extra: true`.
    let (cleared, _) = handle_write_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({
            "action": "agentSetAutoCompact",
            "agentId": "claude-code",
            "model": "claude-opus-4-6",
            "value": null
        })
        .as_object()
        .unwrap(),
        "claude-code",
        &env,
    )
    .expect("clear claude model window");
    assert!(cleared["models"][0]["value"].is_null());
    let on_disk2 = dir.read_json("home/.claude/settings.json");
    assert!(
        on_disk2["modelSettings"]["claude-opus-4-6-20260101"]
            .get("autoCompactWindow")
            .is_none()
    );
    assert_eq!(
        on_disk2["modelSettings"]["claude-opus-4-6-20260101"]["extra"],
        json!(true)
    );

    // Unsupported harness returns status=unsupported on read and unsupported_op on write.
    let (unsup, _) = handle_read_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({ "action": "agentAutoCompact", "agentId": "antigravity" })
            .as_object()
            .unwrap(),
        "antigravity",
        &env,
    )
    .expect("unsupported read");
    assert_eq!(
        unsup,
        json!({ "agentId": "antigravity", "status": "unsupported" })
    );
    assert_eq!(
        handle_write_with_env(
            dir.path(),
            &raw,
            &snap,
            json!({
                "action": "agentSetAutoCompact",
                "agentId": "antigravity",
                "model": null,
                "value": 200_000
            })
            .as_object()
            .unwrap(),
            "antigravity",
            &env,
        ),
        Err("unsupported_op")
    );
}

#[test]
fn auto_compact_toml_yaml_jsonc_pi_and_dsh_roundtrips() {
    let dir = TempProfile::new("ac-formats");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let env = ConfigEnv::synthetic(home.clone(), vec![]);

    let raw = json!({
        "version": 1,
        "detected": ["codex", "vtcode", "kimi", "opencode", "pi", "omp", "deepseek"]
    });
    let snap = json!({});

    // 1. Codex TOML preserves comments, datetimes, and tables; rejects per-model and out-of-range.
    dir.write(
        "home/.codex/config.toml",
        "# user comment\nmodel = \"gpt-5\"\nupdated = 2026-01-01T00:00:00Z\n\n[features]\nfast = true\n",
    );
    let (codex_set, _) = handle_write_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({
            "action": "agentSetAutoCompact",
            "agentId": "codex",
            "model": null,
            "value": 128_000
        })
        .as_object()
        .unwrap(),
        "codex",
        &env,
    )
    .expect("codex write");
    assert_eq!(codex_set["unit"], json!("trigger"));
    assert_eq!(codex_set["all"], json!(128_000));
    let codex_text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(codex_text.contains("# user comment"));
    assert!(codex_text.contains("model_auto_compact_token_limit = 128000"));
    assert!(
        codex_text.find("model_auto_compact_token_limit").unwrap()
            < codex_text.find("[features]").unwrap()
    );

    assert_eq!(
        handle_write_with_env(
            dir.path(),
            &raw,
            &snap,
            json!({
                "action": "agentSetAutoCompact",
                "agentId": "codex",
                "model": "gpt-5",
                "value": 128_000
            })
            .as_object()
            .unwrap(),
            "codex",
            &env,
        ),
        Err("invalid_request")
    );
    assert_eq!(
        handle_write_with_env(
            dir.path(),
            &raw,
            &snap,
            json!({
                "action": "agentSetAutoCompact",
                "agentId": "codex",
                "model": null,
                "value": 5
            })
            .as_object()
            .unwrap(),
            "codex",
            &env,
        ),
        Err("invalid_request")
    );

    // 2. Kimi TOML nested table with fraction scaling (50..=99).
    let (kimi_set, _) = handle_write_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({
            "action": "agentSetAutoCompact",
            "agentId": "kimi",
            "model": null,
            "value": 85
        })
        .as_object()
        .unwrap(),
        "kimi",
        &env,
    )
    .expect("kimi write");
    assert_eq!(kimi_set["all"], json!(85));
    let kimi_text = fs::read_to_string(home.join(".kimi-code/config.toml")).unwrap();
    assert!(kimi_text.contains("[loop_control]"));
    assert!(kimi_text.contains("compaction_trigger_ratio = 0.85"));

    // 3. OpenCode JSONC read & string `other` value + write override.
    dir.write(
        "home/.config/opencode/opencode.jsonc",
        "{\n  // comment\n  \"compaction\": { \"buffer\": \"15%\", },\n}\n",
    );
    let (oc_read, _) = handle_read_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({ "action": "agentAutoCompact", "agentId": "opencode" })
            .as_object()
            .unwrap(),
        "opencode",
        &env,
    )
    .expect("opencode read");
    assert!(oc_read["all"].is_null());
    assert_eq!(oc_read["allOther"], json!("15%"));

    // 4. Pi per-model gated by version >= 0.86.0.
    dir.write(
        "state/agents.json",
        &json!({
            "version": 1,
            "agents": { "pi": { "init": { "version": "0.86.0", "capabilities": {} } } }
        })
        .to_string(),
    );
    let (pi_set, _) = handle_write_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({
            "action": "agentSetAutoCompact",
            "agentId": "pi",
            "model": "gpt-5",
            "value": 32_000
        })
        .as_object()
        .unwrap(),
        "pi",
        &env,
    )
    .expect("pi per-model write");
    assert_eq!(pi_set["models"][0]["model"], json!("gpt-5"));
    assert_eq!(pi_set["models"][0]["value"], json!(32_000));

    // 5. OMP YAML nested mapping write & clear.
    let (omp_set, _) = handle_write_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({
            "action": "agentSetAutoCompact",
            "agentId": "omp",
            "model": null,
            "value": 256_000
        })
        .as_object()
        .unwrap(),
        "omp",
        &env,
    )
    .expect("omp write");
    assert_eq!(omp_set["all"], json!(256_000));
    let (omp_clear, _) = handle_write_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({
            "action": "agentSetAutoCompact",
            "agentId": "omp",
            "model": null,
            "value": null
        })
        .as_object()
        .unwrap(),
        "omp",
        &env,
    )
    .expect("omp clear");
    assert!(omp_clear["all"].is_null());

    // 6. DeepSeek Harness cordis.patch.yml adds/updates/clears compaction-basic row.
    dir.write(
        "home/.dsh/profiles/sdk/cordis.patch.yml",
        "- id: keep-me\n  config:\n    enabled: true\n",
    );
    let (dsh_set, _) = handle_write_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({
            "action": "agentSetAutoCompact",
            "agentId": "deepseek",
            "model": null,
            "value": 75
        })
        .as_object()
        .unwrap(),
        "deepseek",
        &env,
    )
    .expect("dsh write");
    assert_eq!(dsh_set["all"], json!(75));
    let dsh_text = fs::read_to_string(home.join(".dsh/profiles/sdk/cordis.patch.yml")).unwrap();
    assert!(dsh_text.contains("id: keep-me"));
    assert!(dsh_text.contains("thresholdRatio: 0.75"));

    let (dsh_clear, _) = handle_write_with_env(
        dir.path(),
        &raw,
        &snap,
        json!({
            "action": "agentSetAutoCompact",
            "agentId": "deepseek",
            "model": null,
            "value": null
        })
        .as_object()
        .unwrap(),
        "deepseek",
        &env,
    )
    .expect("dsh clear");
    assert!(dsh_clear["all"].is_null());
    let dsh_after = fs::read_to_string(home.join(".dsh/profiles/sdk/cordis.patch.yml")).unwrap();
    assert!(dsh_after.contains("id: keep-me"));
    assert!(!dsh_after.contains("compaction-basic"));

    // 7. Unregistered agent fails with not_found; corrupt config fails closed with request_failed.
    assert_eq!(
        handle_read_with_env(
            dir.path(),
            &raw,
            &snap,
            json!({ "action": "agentAutoCompact", "agentId": "claude-code~ghost" })
                .as_object()
                .unwrap(),
            "claude-code~ghost",
            &env,
        ),
        Err("not_found")
    );
    dir.write("home/.codex/config.toml", "not valid = [toml");
    assert_eq!(
        handle_write_with_env(
            dir.path(),
            &raw,
            &snap,
            json!({
                "action": "agentSetAutoCompact",
                "agentId": "codex",
                "model": null,
                "value": 128_000
            })
            .as_object()
            .unwrap(),
            "codex",
            &env,
        ),
        Err("request_failed")
    );
}
