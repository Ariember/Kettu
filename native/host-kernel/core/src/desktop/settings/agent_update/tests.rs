//! Focused offline tests for `desktop::settings::agent_update`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::super::{SETTINGS_FILE_NAME, load_settings};
use super::meta::ToolEnv;
use super::state::{compare_versions, fingerprint_of, is_valid_fingerprint};
use super::{handles, service_with_env};

struct TempProfile(PathBuf);

impl TempProfile {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "oinas-agent-update-{label}-{}-{n}",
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
        let text = fs::read_to_string(self.0.join(rel)).expect("read temp json");
        serde_json::from_str(&text).expect("parse temp json")
    }

    fn install_managed_package(&self, harness_id: &str, pkg: &str, version: &str) {
        let base = format!("harnesses/{harness_id}/{version}");
        self.write(
            &format!("{base}/installed.json"),
            &json!({
                "package": pkg,
                "version": version,
                "installedAt": 1_700_000_000_000.0
            })
            .to_string(),
        );
        self.write(
            &format!("{base}/node_modules/{pkg}/package.json"),
            &json!({
                "name": pkg,
                "version": version,
                "bin": "bin/cli.js"
            })
            .to_string(),
        );
        self.write(
            &format!("{base}/node_modules/{pkg}/bin/cli.js"),
            "// stub\n",
        );
    }

    fn install_managed_archive(&self, harness_id: &str, version: &str, exe: &str) {
        let base = format!("harnesses/{harness_id}/{version}");
        self.write(
            &format!("{base}/installed.json"),
            &json!({
                "version": version,
                "url": "https://example.invalid/archive.zip",
                "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "cmd": format!("./{exe}"),
                "installedAt": 1_700_000_000_000.0
            })
            .to_string(),
        );
        let bin_path = self.0.join(format!("{base}/{exe}"));
        self.write(&format!("{base}/{exe}"), "stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&bin_path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&bin_path, perms).unwrap();
        }
        let _ = bin_path;
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn synthetic_env(is_windows: bool) -> ToolEnv {
    ToolEnv {
        is_windows,
        arch: "x86_64".to_owned(),
        node: true,
        npm: true,
        uvx: true,
        brew: !is_windows,
        winget: is_windows,
    }
}

#[test]
fn handles_only_the_six_agent_update_actions() {
    for action in [
        "agentSkipUpdate",
        "agentUnskipUpdate",
        "harnessAutoUpdate",
        "agentInstallOffer",
        "agentUpdatePlan",
        "agentCheckUpdates",
    ] {
        assert!(handles(action), "should handle {action}");
    }
    for other in [
        "get",
        "patch",
        "agentInstall",
        "agentUpdate",
        "agentCancelTask",
        "harnessUninstall",
        "harnessReinstall",
        "harnessUpdateCli",
        "agentsOverview",
    ] {
        assert!(!handles(other), "should not handle {other}");
    }
}

#[test]
fn agent_check_updates_returns_cached_overview_and_rejects_extra_fields() {
    let dir = TempProfile::new("check-updates");
    let env = synthetic_env(cfg!(windows));
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "detected": ["nova"],
            "onboarding": { "done": true, "step": "welcome" }
        })
        .to_string(),
    );
    dir.install_managed_package("nova", "@compass-ai/nova", "1.0.0");
    dir.write(
        "state/agent-updates.json",
        &json!({
            "version": 1,
            "agents": {
                "nova": {
                    "checkedAt": 1_700_000_200_000_i64,
                    "attemptedAt": 1_700_000_200_000_i64,
                    "latest": { "adapterVersion": "2.2.0", "cliVersion": null }
                }
            }
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load settings");

    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentCheckUpdates", "extra": true }),
            &env,
        ),
        Err("unexpected_field")
    );

    let (res, updated) = service_with_env(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentCheckUpdates" }),
        &env,
    )
    .expect("check updates succeeds");
    assert!(updated.is_none());

    let nova = res["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "nova")
        .expect("nova row");
    assert_eq!(nova["updateAvailable"], true);
    assert_eq!(nova["updateVersion"], "2.2.0");
    assert_eq!(nova["updateSkipped"], false);
    assert_eq!(nova["updateCheckedAt"], 1_700_000_200_000_i64);
    assert_eq!(nova["canUpdate"], true);
    assert_eq!(nova["managedUpdateVersion"], "2.2.0");
}

#[test]
fn agent_check_updates_rejects_corrupt_updates_file() {
    let dir = TempProfile::new("corrupt-updates");
    let env = synthetic_env(cfg!(windows));
    dir.write("state/agent-updates.json", "{ not-json");
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load settings");

    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentCheckUpdates" }),
            &env,
        ),
        Err("request_failed")
    );
}

#[test]
fn update_plan_and_skip_unskip_round_trip_with_drift_protection() {
    let dir = TempProfile::new("skip-unskip");
    let env = synthetic_env(cfg!(windows));
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "detected": ["nova"],
            "onboarding": { "done": true, "step": "welcome" }
        })
        .to_string(),
    );
    dir.install_managed_package("nova", "@compass-ai/nova", "1.4.0");
    dir.write(
        "state/agent-updates.json",
        &json!({
            "version": 1,
            "agents": {
                "nova": {
                    "checkedAt": 1_700_000_200_000_i64,
                    "attemptedAt": 1_700_000_200_000_i64,
                    "latest": { "adapterVersion": "1.5.0", "cliVersion": "1.5.0" },
                    "ran": "1.4.0",
                    "stay": "1.4.0"
                }
            }
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load settings");

    // Validation errors.
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentUpdatePlan", "agentId": "fake-agent" }),
            &env,
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentUpdatePlan", "agentId": "nova", "extra": 1 }),
            &env,
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentUpdatePlan", "agentId": "codex~missing" }),
            &env,
        ),
        Err("not_found")
    );

    let (plan, updated) = service_with_env(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentUpdatePlan", "agentId": "nova" }),
        &env,
    )
    .expect("update plan succeeds");
    assert!(updated.is_none());
    assert_eq!(plan["agentId"], "nova");
    assert_eq!(plan["eligible"], true);
    assert_eq!(plan["currentVersion"], "1.4.0");
    assert_eq!(plan["targetVersion"], "1.5.0");
    assert_eq!(plan["adapterVersion"], "1.5.0");
    assert_eq!(plan["packageName"], "@compass-ai/nova");
    assert_eq!(plan["isSdk"], false);
    assert_eq!(plan["sourceKind"], "registry");
    assert_eq!(plan["downgrade"], false);
    assert_eq!(plan["skipped"], false);
    let fp = plan["fingerprint"].as_str().expect("fingerprint string");
    assert!(is_valid_fingerprint(fp));

    // Wrong fingerprint rejects with conflict.
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({
                "action": "agentSkipUpdate",
                "agentId": "nova",
                "fingerprint": "0000000000000000"
            }),
            &env,
        ),
        Err("conflict")
    );

    // Invalid fingerprint format rejects with invalid_request.
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({
                "action": "agentSkipUpdate",
                "agentId": "nova",
                "fingerprint": "NOT-HEX"
            }),
            &env,
        ),
        Err("invalid_request")
    );

    // Matching fingerprint persists skip and returns updated overview without rewriting settings.json.
    let (skipped_ov, skipped_state) = service_with_env(
        dir.path(),
        &raw,
        &snap,
        &json!({
            "action": "agentSkipUpdate",
            "agentId": "nova",
            "fingerprint": fp
        }),
        &env,
    )
    .expect("skip succeeds");
    assert!(skipped_state.is_none());
    let nova = skipped_ov["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "nova")
        .unwrap();
    assert_eq!(nova["updateSkipped"], true);

    // Untouched fields in state/agent-updates.json are preserved.
    let saved_updates = dir.read_json("state/agent-updates.json");
    assert_eq!(saved_updates["agents"]["nova"]["stay"], "1.4.0");
    assert_eq!(
        saved_updates["agents"]["nova"]["skipped"],
        json!({ "adapterVersion": "1.5.0", "cliVersion": "1.5.0" })
    );

    // Unskip clears skip marker and restores updateSkipped=false.
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentUnskipUpdate", "agentId": "nova", "extra": 1 }),
            &env,
        ),
        Err("unexpected_field")
    );
    let (unskipped_ov, unskipped_state) = service_with_env(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentUnskipUpdate", "agentId": "nova" }),
        &env,
    )
    .expect("unskip succeeds");
    assert!(unskipped_state.is_none());
    let nova_after = unskipped_ov["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "nova")
        .unwrap();
    assert_eq!(nova_after["updateSkipped"], false);
    let saved_after = dir.read_json("state/agent-updates.json");
    assert!(saved_after["agents"]["nova"].get("skipped").is_none());
    assert_eq!(saved_after["agents"]["nova"]["stay"], "1.4.0");

    // Repeating unskip when nothing is skipped succeeds cleanly as a no-op.
    let (_, noop_unskip) = service_with_env(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentUnskipUpdate", "agentId": "nova" }),
        &env,
    )
    .expect("idempotent unskip");
    assert!(noop_unskip.is_none());
}

#[test]
fn harness_auto_update_requires_managed_install_and_persists_settings() {
    let dir = TempProfile::new("auto-update");
    let env = synthetic_env(cfg!(windows));
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "onboarding": { "done": true, "step": "welcome" },
            "agentOverrides": {
                "pi": { "permissionModes": true }
            }
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load settings");

    // Non-harness added agent id and missing boolean fail with invalid_request.
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "harnessAutoUpdate", "agentId": "codex~work", "enabled": false }),
            &env,
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "harnessAutoUpdate", "agentId": "codex", "enabled": "no" }),
            &env,
        ),
        Err("invalid_request")
    );

    // Unmanaged harness rejects with unsupported_op.
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "harnessAutoUpdate", "agentId": "antigravity", "enabled": false }),
            &env,
        ),
        Err("unsupported_op")
    );

    // Install a managed package copy so automatic updates are supported.
    dir.install_managed_package("dimcode", "dimcode", "1.0.0");

    let (ov, updated) = service_with_env(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "harnessAutoUpdate", "agentId": "dimcode", "enabled": false }),
        &env,
    )
    .expect("harnessAutoUpdate persists");
    let (next_raw, next_snap) = updated.expect("returned updated raw and snapshot");
    assert_eq!(next_raw["agentOverrides"]["dimcode"]["autoUpdate"], false);
    assert_eq!(next_raw["agentOverrides"]["pi"]["permissionModes"], true);

    let dimcode_harness = ov["harnesses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "dimcode")
        .unwrap();
    assert_eq!(dimcode_harness["autoUpdate"], false);

    // Reloading settings.json succeeds with zero schema violations.
    let (reloaded_raw, _) = load_settings(dir.path(), false, None).expect("reload settings");
    assert_eq!(
        reloaded_raw["agentOverrides"]["dimcode"]["autoUpdate"],
        false
    );

    // Repeating the same value is a no-op returning None.
    let (_, noop_state) = service_with_env(
        dir.path(),
        &next_raw,
        &next_snap,
        &json!({ "action": "harnessAutoUpdate", "agentId": "dimcode", "enabled": false }),
        &env,
    )
    .expect("idempotent autoUpdate");
    assert!(noop_state.is_none());
}

#[test]
fn harness_auto_update_rejects_unhashed_registry_archive() {
    let dir = TempProfile::new("no-checksum");
    let env = synthetic_env(cfg!(windows));
    let exe = if cfg!(windows) { "pool.exe" } else { "pool" };
    dir.install_managed_archive("poolside", "1.0.0", exe);
    let key = if cfg!(windows) {
        "windows-x86_64"
    } else if cfg!(target_os = "macos") {
        "darwin-x86_64"
    } else {
        "linux-x86_64"
    };
    dir.write(
        "state/acp-registry.json",
        &json!({
            "version": 1,
            "readAt": 1_700_000_500_000_i64,
            "agents": [{
                "id": "poolside",
                "version": "1.1.0",
                "distribution": {
                    "binary": {
                        key: {
                            "archive": "https://example.invalid/poolside-1.1.0.zip",
                            "cmd": format!("./{exe}"),
                            "args": ["acp"]
                        }
                    }
                }
            }]
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load settings");
    assert_eq!(
        service_with_env(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "harnessAutoUpdate", "agentId": "poolside", "enabled": false }),
            &env,
        ),
        Err("unsupported_op")
    );
    let (plan, _) = service_with_env(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentUpdatePlan", "agentId": "poolside" }),
        &env,
    )
    .expect("plan loads");
    assert_eq!(plan["eligible"], false);
    assert_eq!(plan["fingerprint"], Value::Null);
}

#[test]
fn agent_install_offer_orders_safe_routes_and_hides_paths_and_scripts() {
    let dir = TempProfile::new("install-offer");
    let env = synthetic_env(false);
    dir.write(
        SETTINGS_FILE_NAME,
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "disabledAgents": ["codebuddy"],
            "onboarding": { "done": true, "step": "welcome" }
        })
        .to_string(),
    );
    dir.write(
        "state/acp-registry.json",
        &json!({
            "version": 1,
            "readAt": 1_700_000_500_000_i64,
            "agents": [{
                "id": "codebuddy-code",
                "version": "1.4.0",
                "distribution": {
                    "npx": { "package": "@tencent-ai/codebuddy-code@1.4.0" }
                }
            }]
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(dir.path(), false, None).expect("load settings");

    // Disabled agent is not eligible until re-enabled.
    let (disabled_offer, _) = service_with_env(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentInstallOffer", "agentId": "codebuddy" }),
        &env,
    )
    .expect("disabled offer loads");
    assert_eq!(disabled_offer["eligible"], false);

    // Re-enable codebuddy and check safe route ordering and fields.
    let mut enabled_raw = raw.clone();
    enabled_raw
        .as_object_mut()
        .unwrap()
        .remove("disabledAgents");
    let (offer, updated) = service_with_env(
        dir.path(),
        &enabled_raw,
        &snap,
        &json!({ "action": "agentInstallOffer", "agentId": "codebuddy" }),
        &env,
    )
    .expect("install offer succeeds");
    assert!(updated.is_none());
    assert_eq!(offer["agentId"], "codebuddy");
    assert_eq!(offer["eligible"], true);

    let routes = offer["routes"].as_array().expect("routes array");
    assert_eq!(routes.len(), 3);
    assert_eq!(routes[0]["id"], "copy");
    assert_eq!(routes[0]["managedByKettu"], true);
    assert_eq!(routes[0]["targetKind"], "npm");
    assert_eq!(routes[0]["targetName"], "@tencent-ai/codebuddy-code");
    assert_eq!(routes[0]["version"], "1.4.0");
    assert_eq!(routes[0]["installable"], true);
    assert!(routes[0].get("command").is_none());
    assert!(routes[0].get("folder").is_none());
    assert!(is_valid_fingerprint(
        routes[0]["fingerprint"].as_str().unwrap()
    ));
    assert_eq!(routes[1]["id"], "npm");
    assert_eq!(routes[2]["id"], "brew");
    assert!(!routes.iter().any(|r| r["id"] == "script"));
}

#[test]
fn version_comparison_and_fingerprints_are_deterministic() {
    assert!(compare_versions("1.5.0", "1.4.9").is_gt());
    assert!(compare_versions("1.5.0", "1.5.0-beta.1").is_gt());
    assert!(compare_versions("1.5.0-beta.2", "1.5.0-beta.10").is_lt());
    assert!(compare_versions("v2.0", "2.0.0").is_eq());

    let fp = fingerprint_of(&[
        "update", "codex", "1.4.0", "1.5.0", "1.5.0", "kettu", "false",
    ]);
    assert!(is_valid_fingerprint(&fp));
    assert_eq!(
        fp,
        fingerprint_of(&[
            "update", "codex", "1.4.0", "1.5.0", "1.5.0", "kettu", "false"
        ])
    );
}
