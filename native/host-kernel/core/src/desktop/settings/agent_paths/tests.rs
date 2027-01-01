//! Offline unit tests for `desktop::settings::agent_paths`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use crate::desktop::account::vault::CredentialCipher;

use super::super::{SETTINGS_FILE_NAME, load_settings};
use super::{handles, has_npm_in_env, service_with};

struct TempProfile(PathBuf);

impl TempProfile {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "oinas-agent-paths-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp profile dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let target = self.0.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&target, content).expect("write temp file");
        target
    }

    fn make_exec(&self, rel: &str) -> PathBuf {
        let path = self.write(rel, "stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).expect("stat stub").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod stub");
        }
        path
    }

    fn read_settings_json(&self) -> Value {
        let text = fs::read_to_string(self.0.join(SETTINGS_FILE_NAME)).expect("read settings.json");
        serde_json::from_str(&text).expect("valid settings json")
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct ProtectedTestCipher;

impl CredentialCipher for ProtectedTestCipher {
    fn available(&self) -> bool {
        true
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        let mut out = b"sealed:".to_vec();
        out.extend(plaintext.iter().map(|b| b ^ 0x5a));
        Ok(out)
    }

    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
        let body = ciphertext
            .strip_prefix(b"sealed:")
            .ok_or("request_failed")?;
        Ok(body.iter().map(|b| b ^ 0x5a).collect())
    }
}

struct UnavailableCipher;

impl CredentialCipher for UnavailableCipher {
    fn available(&self) -> bool {
        false
    }

    fn encrypt(&self, _plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        Err("operation_restricted")
    }

    fn decrypt(&self, _ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
        Err("operation_restricted")
    }
}

fn find_agent<'a>(overview: &'a Value, id: &str) -> &'a Value {
    overview["agents"]
        .as_array()
        .expect("agents array")
        .iter()
        .find(|row| row["id"] == id)
        .expect("agent row present")
}

#[test]
fn handles_only_owned_agent_actions() {
    for action in [
        "agentSetProxy",
        "agentReloadEnvironment",
        "agentCheck",
        "agentRetry",
        "agentRefreshAccount",
        "agentRefreshLimits",
    ] {
        assert!(handles(action), "expected handles({action})");
    }
    for action in [
        "get",
        "patch",
        "agentsOverview",
        "agentCheckUpdates",
        "agentRename",
        "setNetworkProxy",
        "unknown",
    ] {
        assert!(!handles(action), "unexpected handles({action})");
    }
}

#[test]
fn agent_set_proxy_seals_credentials_keeps_url_and_round_trips_settings() {
    let dir = TempProfile::new("proxy-seal");
    let canary = "proxy-secret-canary-98765";
    let initial = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "detected": ["claude-code", "codex"],
        "onboarding": { "done": true, "step": "welcome" }
    });
    dir.write(SETTINGS_FILE_NAME, &initial.to_string());
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load initial");

    // Plaintext/unavailable cipher rejects authenticated proxy without writing disk.
    let auth_url = format!("http://user:{canary}@agent.invalid:8123");
    let auth_req = json!({
        "action": "agentSetProxy",
        "agentId": "claude-code",
        "proxy": {
            "mode": "custom",
            "url": auth_url,
            "noProxy": "localhost"
        }
    });
    assert_eq!(
        service_with(dir.path(), &raw, &snap, &auth_req, &UnavailableCipher),
        Err("operation_restricted")
    );
    assert_eq!(dir.read_settings_json().get("agentNetworks"), None);

    // Protected cipher seals credentials on disk and omits them from replies and snapshot.
    let (reply, updated) = service_with(dir.path(), &raw, &snap, &auth_req, &ProtectedTestCipher)
        .expect("seal auth proxy");
    let (raw1, snap1) = updated.expect("persisted update");
    assert_eq!(snap1["revision"], 1);
    assert!(snap1.get("agentNetworks").is_none());
    assert!(snap1.get("agentProxies").is_none());
    assert!(!reply.to_string().contains(canary));
    assert!(!dir.read_settings_json().to_string().contains(canary));
    assert_eq!(
        find_agent(&reply, "claude-code")["proxy"],
        json!({
            "mode": "custom",
            "url": "http://agent.invalid:8123",
            "noProxy": "localhost",
            "authenticated": true
        })
    );
    assert_eq!(
        find_agent(&reply, "codex")["proxy"],
        json!({ "mode": "follow" })
    );

    // Bypass-only keepUrl edit preserves sealed credentials for the same endpoint & agent.
    let keep_req = json!({
        "action": "agentSetProxy",
        "agentId": "claude-code",
        "proxy": {
            "mode": "custom",
            "url": "http://agent.invalid:8123",
            "noProxy": " .internal ",
            "keepUrl": true
        }
    });
    let (reply2, updated2) =
        service_with(dir.path(), &raw1, &snap1, &keep_req, &ProtectedTestCipher)
            .expect("keepUrl bypass edit");
    let (raw2, snap2) = updated2.expect("persisted bypass edit");
    assert_eq!(snap2["revision"], 2);
    assert_eq!(
        find_agent(&reply2, "claude-code")["proxy"],
        json!({
            "mode": "custom",
            "url": "http://agent.invalid:8123",
            "noProxy": ".internal",
            "authenticated": true
        })
    );
    assert_eq!(
        raw2["agentNetworks"]["claude-code"]["sealedUrl"],
        raw1["agentNetworks"]["claude-code"]["sealedUrl"]
    );

    // Re-applying identical keepUrl values is a no-op and returns None for next_state.
    let (reply_noop, updated_noop) =
        service_with(dir.path(), &raw2, &snap2, &keep_req, &ProtectedTestCipher)
            .expect("noop proxy write");
    assert!(updated_noop.is_none());
    assert_eq!(
        find_agent(&reply_noop, "claude-code")["proxy"]["noProxy"],
        ".internal"
    );

    // Never transplant sealed credentials to another host or another agent.
    let wrong_host = json!({
        "action": "agentSetProxy",
        "agentId": "claude-code",
        "proxy": {
            "mode": "custom",
            "url": "http://elsewhere.invalid:8123",
            "noProxy": ".internal",
            "keepUrl": true
        }
    });
    assert_eq!(
        service_with(dir.path(), &raw2, &snap2, &wrong_host, &ProtectedTestCipher),
        Err("invalid_request")
    );
    let wrong_agent = json!({
        "action": "agentSetProxy",
        "agentId": "codex",
        "proxy": {
            "mode": "custom",
            "url": "http://agent.invalid:8123",
            "noProxy": ".internal",
            "keepUrl": true
        }
    });
    assert_eq!(
        service_with(
            dir.path(),
            &raw2,
            &snap2,
            &wrong_agent,
            &ProtectedTestCipher
        ),
        Err("invalid_request")
    );

    // Persisted settings.json loads cleanly through load_settings without exposing credentials.
    let (reloaded_raw, reloaded_snap) =
        load_settings(dir.path(), false, None).expect("reload settings");
    assert!(reloaded_snap.get("agentNetworks").is_none());
    assert!(reloaded_raw["agentNetworks"]["claude-code"]["sealedUrl"].is_string());

    // Direct mode and follow mode transitions clean up agentNetworks when empty.
    let direct_req = json!({
        "action": "agentSetProxy",
        "agentId": "claude-code",
        "proxy": { "mode": "direct" }
    });
    let (reply3, updated3) =
        service_with(dir.path(), &raw2, &snap2, &direct_req, &ProtectedTestCipher)
            .expect("direct mode");
    let (raw3, snap3) = updated3.expect("persisted direct");
    assert_eq!(
        find_agent(&reply3, "claude-code")["proxy"],
        json!({ "mode": "direct" })
    );
    assert_eq!(
        dir.read_settings_json()["agentNetworks"]["claude-code"],
        json!({ "mode": "direct" })
    );

    let follow_req = json!({
        "action": "agentSetProxy",
        "agentId": "claude-code",
        "proxy": { "mode": "follow" }
    });
    let (reply4, updated4) =
        service_with(dir.path(), &raw3, &snap3, &follow_req, &ProtectedTestCipher)
            .expect("follow mode");
    let (raw4, _snap4) = updated4.expect("persisted follow");
    assert_eq!(
        find_agent(&reply4, "claude-code")["proxy"],
        json!({ "mode": "follow" })
    );
    assert!(raw4.get("agentNetworks").is_none());
    assert!(dir.read_settings_json().get("agentNetworks").is_none());
}

#[test]
fn agent_set_proxy_validates_fields_urls_and_registration() {
    let dir = TempProfile::new("proxy-validate");
    let initial = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "detected": ["claude-code"],
        "agentOverrides": {
            "antigravity": { "hidden": true }
        },
        "onboarding": { "done": true, "step": "welcome" }
    });
    dir.write(SETTINGS_FILE_NAME, &initial.to_string());
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load initial");

    let cases: &[(Value, &str)] = &[
        (
            json!({ "action": "agentSetProxy", "agentId": "fake-agent", "proxy": { "mode": "direct" } }),
            "invalid_request",
        ),
        (
            json!({ "action": "agentSetProxy", "agentId": "claude-code" }),
            "invalid_request",
        ),
        (
            json!({ "action": "agentSetProxy", "agentId": "claude-code", "proxy": { "mode": "direct" }, "extra": 1 }),
            "invalid_request",
        ),
        (
            json!({ "action": "agentSetProxy", "agentId": "antigravity", "proxy": { "mode": "direct" } }),
            "agent_unavailable",
        ),
        (
            json!({ "action": "agentSetProxy", "agentId": "gemini", "proxy": { "mode": "direct" } }),
            "agent_unavailable",
        ),
        (
            json!({ "action": "agentSetProxy", "agentId": "claude-code", "proxy": { "mode": "environment" } }),
            "invalid_request",
        ),
        (
            json!({ "action": "agentSetProxy", "agentId": "claude-code", "proxy": { "mode": "direct", "extra": true } }),
            "unexpected_field",
        ),
        (
            json!({ "action": "agentSetProxy", "agentId": "claude-code", "proxy": { "action": "agentSetProxy", "mode": "direct" } }),
            "invalid_request",
        ),
        (
            json!({
                "action": "agentSetProxy",
                "agentId": "claude-code",
                "proxy": { "mode": "custom", "url": "http://proxy.invalid:8080", "noProxy": "", "applyToBrowser": true }
            }),
            "unexpected_field",
        ),
        (
            json!({
                "action": "agentSetProxy",
                "agentId": "claude-code",
                "proxy": { "mode": "custom", "url": "socks5://user:pass@proxy.invalid:1080", "noProxy": "" }
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "agentSetProxy",
                "agentId": "claude-code",
                "proxy": { "mode": "custom", "url": "http://proxy.invalid:8080/path", "noProxy": "" }
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "agentSetProxy",
                "agentId": "claude-code",
                "proxy": { "mode": "custom", "url": "http://proxy.invalid:0", "noProxy": "" }
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "agentSetProxy",
                "agentId": "claude-code",
                "proxy": { "mode": "custom", "url": "http://proxy.invalid:8080", "noProxy": "", "keepUrl": false }
            }),
            "invalid_request",
        ),
    ];

    for (req, expected) in cases {
        assert_eq!(
            service_with(dir.path(), &raw, &snap, req, &ProtectedTestCipher),
            Err(*expected),
            "req={req}"
        );
    }

    // Corrupt stored agentNetworks (plaintext credentials in `url`) fails closed.
    let corrupt_raw = json!({
        "version": 1,
        "detected": ["claude-code"],
        "agentNetworks": {
            "codex": { "url": "http://user:leak@proxy.invalid:8080", "noProxy": "" }
        }
    });
    let plain_req = json!({
        "action": "agentSetProxy",
        "agentId": "claude-code",
        "proxy": { "mode": "direct" }
    });
    assert_eq!(
        service_with(
            dir.path(),
            &corrupt_raw,
            &snap,
            &plain_req,
            &ProtectedTestCipher
        ),
        Err("request_failed")
    );
}

#[test]
fn agent_check_and_reload_environment_refresh_local_inventory_without_writes() {
    let dir = TempProfile::new("inventory-refresh");
    let exe_name = if cfg!(windows) { "codex.exe" } else { "codex" };
    let codex_bin = dir.make_exec(&format!("bin/{exe_name}"));
    let initial = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "detected": ["codex"],
        "agentBinaries": {
            "codex": codex_bin.to_string_lossy()
        },
        "addedAgents": [
            {
                "id": "codex~work",
                "name": "Work Codex",
                "configDir": dir.path().join("work").to_string_lossy(),
                "created": true,
                "color": "teal"
            }
        ],
        "agentNetworks": {
            "codex": { "url": "http://local-proxy.invalid:8888", "noProxy": "localhost" }
        },
        "onboarding": { "done": true, "step": "welcome" }
    });
    dir.write(SETTINGS_FILE_NAME, &initial.to_string());
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load initial");

    // Full inventory check returns fresh overview with projected proxy and no disk mutation.
    let (all_overview, updated) = service_with(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentCheck" }),
        &ProtectedTestCipher,
    )
    .expect("agentCheck all");
    assert!(updated.is_none());
    let codex = find_agent(&all_overview, "codex");
    assert_eq!(codex["state"], "unchecked");
    assert_eq!(codex["cliFound"], true);
    assert_eq!(
        codex["proxy"],
        json!({
            "mode": "custom",
            "url": "http://local-proxy.invalid:8888",
            "noProxy": "localhost",
            "authenticated": false
        })
    );
    assert_eq!(
        find_agent(&all_overview, "codex~work")["state"],
        "unchecked"
    );

    // Single-agent check accepts valid built-in and registered added agents, rejects invalid ones.
    let (one_overview, updated_one) = service_with(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentCheck", "agentId": "codex~work" }),
        &ProtectedTestCipher,
    )
    .expect("agentCheck added");
    assert!(updated_one.is_none());
    assert_eq!(
        find_agent(&one_overview, "codex~work")["name"],
        "Work Codex"
    );

    assert_eq!(
        service_with(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentCheck", "agentId": "fake-agent" }),
            &ProtectedTestCipher,
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service_with(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentCheck", "agentId": "codex~missing" }),
            &ProtectedTestCipher,
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service_with(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentCheck", "agentId": "codex", "extra": true }),
            &ProtectedTestCipher,
        ),
        Err("unexpected_field")
    );

    // Reload environment populates inherited WireEnvironmentInfo and keeps proxy projection.
    let (env_overview, env_updated) = service_with(
        dir.path(),
        &raw,
        &snap,
        &json!({ "action": "agentReloadEnvironment" }),
        &ProtectedTestCipher,
    )
    .expect("agentReloadEnvironment");
    assert!(env_updated.is_none());
    assert_eq!(env_overview["environment"]["source"], "inherited");
    assert!(
        env_overview["environment"]["resolvedAt"]
            .as_i64()
            .is_some_and(|ts| ts > 0)
    );
    assert_eq!(env_overview["environment"]["nodeVersion"], Value::Null);
    assert!(env_overview["environment"]["npmAvailable"].is_boolean());
    assert_eq!(env_overview["environment"]["warning"], Value::Null);
    assert_eq!(
        find_agent(&env_overview, "codex")["proxy"]["url"],
        "http://local-proxy.invalid:8888"
    );
    assert_eq!(
        service_with(
            dir.path(),
            &raw,
            &snap,
            &json!({ "action": "agentReloadEnvironment", "extra": 1 }),
            &ProtectedTestCipher,
        ),
        Err("unexpected_field")
    );
}

#[test]
fn has_npm_in_env_detects_local_executable_without_spawning() {
    let dir = TempProfile::new("npm-detect");
    let empty_bin = dir.path().join("empty");
    fs::create_dir_all(&empty_bin).expect("create empty dir");
    assert!(!has_npm_in_env(
        &empty_bin.to_string_lossy(),
        Some(".CMD;.EXE"),
        true
    ));

    let win_bin = dir.path().join("win-bin");
    dir.write("win-bin/npm.cmd", "@echo off");
    assert!(has_npm_in_env(
        &win_bin.to_string_lossy(),
        Some(".EXE;.CMD"),
        true
    ));

    #[cfg(unix)]
    {
        let unix_bin = dir.path().join("unix-bin");
        dir.make_exec("unix-bin/npm");
        assert!(has_npm_in_env(&unix_bin.to_string_lossy(), None, false));
    }
}

#[test]
fn external_runtime_actions_validate_availability_and_reject_precisely() {
    let dir = TempProfile::new("external-actions");
    let exe_name = if cfg!(windows) { "codex.exe" } else { "codex" };
    let codex_bin = dir.make_exec(&format!("bin/{exe_name}"));
    let missing_pi = dir.path().join("bin").join(if cfg!(windows) {
        "missing-pi.exe"
    } else {
        "missing-pi"
    });
    let initial = json!({
        "version": 1,
        "promptSuggestionsDefaultOn": true,
        "detected": ["codex", "pi", "opencode"],
        "disabledAgents": ["opencode"],
        "agentOverrides": {
            "antigravity": { "hidden": true }
        },
        "agentBinaries": {
            "codex": codex_bin.to_string_lossy(),
            "pi": missing_pi.to_string_lossy()
        },
        "onboarding": { "done": true, "step": "welcome" }
    });
    dir.write(SETTINGS_FILE_NAME, &initial.to_string());
    let (raw, snap) = load_settings(dir.path(), false, None).expect("load initial");

    for action in ["agentRetry", "agentRefreshAccount", "agentRefreshLimits"] {
        // Invalid or fake agent ids fail with invalid_request.
        assert_eq!(
            service_with(
                dir.path(),
                &raw,
                &snap,
                &json!({ "action": action, "agentId": "fake-agent" }),
                &ProtectedTestCipher,
            ),
            Err("invalid_request"),
            "{action} fake-agent"
        );
        // Extra fields fail with unexpected_field.
        assert_eq!(
            service_with(
                dir.path(),
                &raw,
                &snap,
                &json!({ "action": action, "agentId": "codex", "force": true }),
                &ProtectedTestCipher,
            ),
            Err("unexpected_field"),
            "{action} extra field"
        );
        // Unregistered, hidden, disabled, or missing-binary agents fail with agent_unavailable.
        for unavailable_id in ["gemini", "antigravity", "opencode", "pi"] {
            assert_eq!(
                service_with(
                    dir.path(),
                    &raw,
                    &snap,
                    &json!({ "action": action, "agentId": unavailable_id }),
                    &ProtectedTestCipher,
                ),
                Err("agent_unavailable"),
                "{action} {unavailable_id}"
            );
        }
        // Installed, registered, enabled agent cannot execute external runtime/network
        // probe synchronously on the broker path -> unsupported_op (never fake success).
        assert_eq!(
            service_with(
                dir.path(),
                &raw,
                &snap,
                &json!({ "action": action, "agentId": "codex" }),
                &ProtectedTestCipher,
            ),
            Err("unsupported_op"),
            "{action} installed codex"
        );
    }
}
