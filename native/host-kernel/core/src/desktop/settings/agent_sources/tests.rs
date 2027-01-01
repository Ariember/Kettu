//! Offline unit tests for `desktop::settings::agent_sources`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use crate::desktop::account::vault::CredentialCipher;
use crate::worktree_fs::create_directory_junction;

use super::super::{SETTINGS_FILE_NAME, load_settings};
use super::{handles, service_with};

struct TempWorkspace {
    root: PathBuf,
    profile: PathBuf,
    home: PathBuf,
    bin: PathBuf,
}

impl TempWorkspace {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "oinas-agent-sources-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let profile = root.join("profile");
        let home = root.join("home");
        let bin = root.join("bin");
        fs::create_dir_all(&profile).expect("create temp profile");
        fs::create_dir_all(&home).expect("create temp home");
        fs::create_dir_all(&bin).expect("create temp bin");
        let root = fs::canonicalize(&root).unwrap_or(root);
        let profile = fs::canonicalize(&profile).unwrap_or(profile);
        let home = fs::canonicalize(&home).unwrap_or(home);
        let bin = fs::canonicalize(&bin).unwrap_or(bin);
        Self {
            root: super::folders::strip_windows_verbatim(&root),
            profile: super::folders::strip_windows_verbatim(&profile),
            home: super::folders::strip_windows_verbatim(&home),
            bin: super::folders::strip_windows_verbatim(&bin),
        }
    }

    fn write(&self, path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, content).expect("write test file");
    }

    fn make_stub_bin(&self, name: &str) -> String {
        let filename = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        let path = self.bin.join(filename);
        self.write(&path, "stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&path).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("chmod");
        }
        path.to_string_lossy().into_owned()
    }

    fn read_settings_json(&self) -> Value {
        let text =
            fs::read_to_string(self.profile.join(SETTINGS_FILE_NAME)).expect("read settings.json");
        serde_json::from_str(&text).expect("valid settings json")
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct FakeCipher {
    available: bool,
}

impl FakeCipher {
    fn protected() -> Self {
        Self { available: true }
    }
}

impl CredentialCipher for FakeCipher {
    fn available(&self) -> bool {
        self.available
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available {
            return Err("operation_restricted");
        }
        Ok(plaintext.iter().map(|b| b ^ 0x5A).collect())
    }

    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available {
            return Err("operation_restricted");
        }
        Ok(ciphertext.iter().map(|b| b ^ 0x5A).collect())
    }
}

#[test]
fn handles_matches_only_owned_actions() {
    for action in [
        "agentAddSources",
        "agentAdd",
        "agentPickFolder",
        "agentSetSharedConfig",
    ] {
        assert!(handles(action), "expected handles({action}) == true");
    }
    for action in ["get", "patch", "agentRemove", "agentsOverview", ""] {
        assert!(!handles(action), "expected handles({action}) == false");
    }

    let ws = TempWorkspace::new("dispatch");
    let (raw, snap) = load_settings(&ws.profile, false, None).expect("load empty");
    let err = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({ "action": "agentRemove", "agentId": "codex~work" }),
        &ws.home,
        &FakeCipher::protected(),
    )
    .unwrap_err();
    assert_eq!(err, "unsupported_op");
}

#[test]
fn agent_add_sources_projects_providers_routes_and_rejects_corrupt_or_extra_fields() {
    let ws = TempWorkspace::new("sources");
    let (raw, snap) = load_settings(&ws.profile, false, None).expect("load empty");
    let cipher = FakeCipher::protected();

    let (empty_reply, updated) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({ "action": "agentAddSources" }),
        &ws.home,
        &cipher,
    )
    .expect("empty providers succeeds");
    assert_eq!(empty_reply, json!([]));
    assert!(updated.is_none());

    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({ "action": "agentAddSources", "extra": true }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "unexpected_field"
    );

    ws.write(
        &ws.profile.join("state/providers.json"),
        &json!({
            "version": 1,
            "providers": [
                {
                    "id": "relay",
                    "name": "Relay\nCorp",
                    "icon": "relay_icon-1",
                    "isLocal": false,
                    "authKind": "bearer",
                    "endpoints": {
                        "responses": "https://relay.example.test/v1",
                        "anthropic": "https://relay.example.test/anthropic"
                    },
                    "models": [
                        { "id": "m1", "enabled": true },
                        { "id": "m2", "enabled": false }
                    ],
                    "status": { "state": "connected" },
                    "updatedAt": 1700000001
                },
                {
                    "id": "local-ollama",
                    "name": "sk-secret123456789012345678901234",
                    "icon": "../bad",
                    "authKind": "none",
                    "endpoints": {
                        "chat": "http://127.0.0.1:11434/v1"
                    },
                    "models": [
                        { "id": "llama", "enabled": false },
                        { "id": "qwen", "enabled": false }
                    ],
                    "status": { "state": "unreachable" },
                    "updatedAt": 1700000002
                },
                {
                    "id": "INVALID ID",
                    "name": "Skipped",
                    "endpoints": { "chat": "https://skip.example.test/v1" },
                    "models": [],
                    "status": { "state": "unknown" },
                    "updatedAt": 1
                }
            ]
        })
        .to_string(),
    );

    let (reply, updated) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({ "action": "agentAddSources" }),
        &ws.home,
        &cipher,
    )
    .expect("providers projected");
    assert!(updated.is_none());
    let rows = reply.as_array().expect("array");
    assert_eq!(rows.len(), 2);

    assert_eq!(rows[0]["id"], "relay");
    assert_eq!(rows[0]["name"], "Relay Corp");
    assert_eq!(rows[0]["icon"], "relay_icon-1");
    assert_eq!(rows[0]["local"], false);
    assert_eq!(rows[0]["models"], 1);
    assert_eq!(rows[0]["problem"], false);
    assert_eq!(rows[0]["revision"], 1700000001);
    assert_eq!(rows[0]["routes"]["codex"], "direct");
    assert_eq!(rows[0]["routes"]["claude-code"], "direct");

    assert_eq!(rows[1]["id"], "local-ollama");
    assert_eq!(rows[1]["name"], "[redacted]");
    assert!(rows[1]["icon"].is_null());
    assert_eq!(rows[1]["local"], true);
    assert_eq!(rows[1]["models"], 2);
    assert_eq!(rows[1]["problem"], true);
    assert_eq!(rows[1]["routes"]["antigravity"], "direct");
    assert_eq!(rows[1]["routes"]["codex"], "convert");
    assert!(
        !reply
            .to_string()
            .contains("sk-secret123456789012345678901234")
    );

    // Corrupt providers.json fails closed.
    ws.write(&ws.profile.join("state/providers.json"), "{ not json");
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({ "action": "agentAddSources" }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "request_failed"
    );
}

#[test]
fn agent_pick_folder_validates_isolation_probes_agy_and_detects_folder_swap() {
    let ws = TempWorkspace::new("pick");
    let cipher = FakeCipher::protected();
    let agy_bin = ws.make_stub_bin("agy");
    let codex_bin = ws.make_stub_bin("codex");
    ws.write(
        &ws.profile.join(SETTINGS_FILE_NAME),
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "onboarding": { "done": true, "step": "welcome" },
            "agentBinaries": {
                "antigravity": agy_bin,
                "codex": codex_bin
            }
        })
        .to_string(),
    );
    let (raw, snap) = load_settings(&ws.profile, false, None).expect("load settings");

    let existing = ws.home.join("selected");
    let default_codex = ws.home.join(".codex");
    fs::create_dir_all(&existing).expect("create selected");
    fs::create_dir_all(&default_codex).expect("create .codex");

    // Reject home dir for antigravity, default .codex for codex, relative path, and non-multi harness.
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentPickFolder",
                "harnessId": "antigravity",
                "path": ws.home.to_string_lossy()
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "conflict"
    );
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentPickFolder",
                "harnessId": "codex",
                "path": default_codex.to_string_lossy()
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "conflict"
    );
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentPickFolder",
                "harnessId": "trae",
                "path": "relative/path"
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "invalid_request"
    );
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentPickFolder",
                "harnessId": "pi",
                "path": existing.to_string_lossy()
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "invalid_request"
    );

    // Reject symlinked/junctioned .gemini directory.
    let linked = ws.home.join("linked");
    let home_gemini = ws.home.join(".gemini");
    fs::create_dir_all(&linked).expect("create linked");
    fs::create_dir_all(&home_gemini).expect("create home .gemini");
    create_directory_junction(
        home_gemini.to_str().expect("str"),
        linked.join(".gemini").to_str().expect("str"),
    )
    .expect("create junction");
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentPickFolder",
                "harnessId": "antigravity",
                "path": linked.to_string_lossy()
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // Probe a valid unified Antigravity token without leaking secret tokens.
    let canary_secret = "ya29.super-secret-refresh-token-value";
    ws.write(
        &existing.join(".gemini/antigravity-cli/antigravity-oauth-token-unified"),
        &json!({
            "token": {
                "refresh_token": canary_secret,
                "access_token": "ya29.access"
            },
            "id_token_email": "work@example.invalid"
        })
        .to_string(),
    );

    let (picked, updated) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({
            "action": "agentPickFolder",
            "harnessId": "antigravity",
            "path": existing.to_string_lossy()
        }),
        &ws.home,
        &cipher,
    )
    .expect("pick succeeds");
    assert!(updated.is_none());
    assert_eq!(picked["probe"]["usable"], true);
    assert_eq!(picked["probe"]["email"], "work@example.invalid");
    let key = picked["key"].as_str().expect("selection key").to_owned();
    assert_eq!(key.len(), 48);
    assert!(!picked.to_string().contains(canary_secret));
    assert!(
        !picked
            .to_string()
            .contains(&existing.to_string_lossy().to_string())
    );

    // Selection key cannot be used for a different harness.
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentAdd",
                "mode": "new",
                "harnessId": "codex",
                "name": "Work",
                "folderKey": key
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // Swapping the directory at the same path fails closed with conflict.
    let replaced = ws.home.join("replaced");
    fs::rename(&existing, &replaced).expect("move selected away");
    fs::create_dir_all(&existing).expect("recreate selected");
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentAdd",
                "mode": "new",
                "harnessId": "antigravity",
                "name": "Work",
                "folderKey": key
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "conflict"
    );
}

#[test]
fn sharing_preserves_local_data_even_under_metadata_names() {
    let ws = TempWorkspace::new("config-preservation");
    let agent = ws.root.join("agent");
    let local = super::folders::agent_agy_config_dir(&agent);
    let relative = Path::new(".migrated").join("keep.json");
    ws.write(&local.join(&relative), "local");
    ws.write(&local.join("Thumbs.db"), "also local");
    let backup = super::folders::ensure_shared_agy_config(&agent, &ws.home)
        .expect("share configuration")
        .expect("original directory must be preserved");
    assert_eq!(fs::read_to_string(backup.join(&relative)).unwrap(), "local");
    assert_eq!(
        fs::read_to_string(backup.join("Thumbs.db")).unwrap(),
        "also local"
    );
    assert!(super::folders::is_shared_agy_config_linked(
        &agent, &ws.home
    ));
    assert!(super::folders::detach_shared_agy_config(&agent, &ws.home, false).unwrap());
    assert_eq!(fs::read_to_string(backup.join(relative)).unwrap(), "local");
}

#[test]
fn agent_add_new_isolated_configs_proxy_zcode_codebuddy_deepseek_and_shared_config() {
    let ws = TempWorkspace::new("add-new");
    let cipher = FakeCipher::protected();
    let agy_bin = ws.make_stub_bin("agy");
    let zcode_bin = ws.make_stub_bin("zcode");
    let codebuddy_bin = ws.make_stub_bin("codebuddy");
    let dsh_bin = ws.make_stub_bin("dsh");

    ws.write(
        &ws.profile.join(SETTINGS_FILE_NAME),
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "onboarding": { "done": true, "step": "welcome" },
            "agentBinaries": {
                "antigravity": agy_bin,
                "zcode": zcode_bin,
                "codebuddy": codebuddy_bin,
                "deepseek": dsh_bin
            }
        })
        .to_string(),
    );
    let (mut raw, mut snap) = load_settings(&ws.profile, false, None).expect("load settings");

    // Pick existing antigravity folder with local config and usable token.
    let existing = ws.home.join("agy-existing");
    let local_cfg = existing.join(".gemini/config");
    let default_cfg = ws.home.join(".gemini/config");
    ws.write(&local_cfg.join("keep.txt"), "local");
    ws.write(&default_cfg.join("keep.txt"), "shared");
    ws.write(
        &existing.join(".gemini/antigravity-cli/antigravity-oauth-token"),
        &json!({
            "token": { "refresh_token": "tok-1" },
            "email": "user@example.invalid"
        })
        .to_string(),
    );

    let (picked, _) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({
            "action": "agentPickFolder",
            "harnessId": "antigravity",
            "path": existing.to_string_lossy()
        }),
        &ws.home,
        &cipher,
    )
    .expect("pick existing");
    let key = picked["key"].as_str().expect("key").to_owned();

    // Bad proxy rejects before persisting anything.
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentAdd",
                "mode": "new",
                "harnessId": "antigravity",
                "name": "Work",
                "folderKey": key,
                "proxy": { "mode": "custom", "url": "bad", "noProxy": "" }
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "invalid_request"
    );

    // Valid add with authenticated proxy seals the URL and registers addedAgents.
    let proxy_pass = "proxy-secret-pass";
    let (added, updated) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({
            "action": "agentAdd",
            "mode": "new",
            "harnessId": "antigravity",
            "name": "Work",
            "folderKey": key,
            "color": "teal",
            "proxy": {
                "mode": "custom",
                "url": format!("http://alice:{proxy_pass}@127.0.0.1:8080"),
                "noProxy": ".internal"
            }
        }),
        &ws.home,
        &cipher,
    )
    .expect("add antigravity existing");
    assert_eq!(added["agentId"], "antigravity~work");
    assert_eq!(added["login"], false);
    assert!(added["issue"].is_null());
    assert!(!added.to_string().contains(proxy_pass));
    let (next_raw, next_snap) = updated.expect("persisted");
    raw = next_raw;
    snap = next_snap;

    let on_disk = ws.read_settings_json();
    assert!(!on_disk.to_string().contains(proxy_pass));
    assert!(on_disk["agentNetworks"]["antigravity~work"]["sealedUrl"].is_string());
    assert_eq!(on_disk["addedAgents"][0]["created"], false);
    assert_eq!(on_disk["addedAgents"][0]["color"], "teal");
    assert!(load_settings(&ws.profile, false, None).is_ok());

    // Selection key is consumed and cannot be replayed.
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentAdd",
                "mode": "new",
                "harnessId": "antigravity",
                "name": "Copy",
                "folderKey": key
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "operation_restricted"
    );

    // Toggle sharedConfig on -> backs up local config and links ~/.gemini/config.
    let (ov_shared, updated) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({
            "action": "agentSetSharedConfig",
            "agentId": "antigravity~work",
            "shared": true
        }),
        &ws.home,
        &cipher,
    )
    .expect("enable shared config");
    let (next_raw, next_snap) = updated.expect("persisted");
    raw = next_raw;
    snap = next_snap;
    assert_eq!(
        fs::read_to_string(local_cfg.join("keep.txt")).expect("read via shared link"),
        "shared"
    );
    assert_eq!(raw["addedAgents"][0]["sharedConfig"], true);
    let agy_row = ov_shared["agents"]
        .as_array()
        .expect("agents")
        .iter()
        .find(|a| a["id"] == "antigravity~work")
        .expect("antigravity~work row");
    assert_eq!(agy_row["isolationSharedConfig"], true);

    // Toggle sharedConfig off -> detaches link without touching ~/.gemini/config.
    let (_, updated) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({
            "action": "agentSetSharedConfig",
            "agentId": "antigravity~work",
            "shared": false
        }),
        &ws.home,
        &cipher,
    )
    .expect("disable shared config");
    let (next_raw, next_snap) = updated.expect("persisted");
    raw = next_raw;
    snap = next_snap;
    assert!(raw["addedAgents"][0].get("sharedConfig").is_none());
    assert_eq!(
        fs::read_to_string(default_cfg.join("keep.txt")).expect("shared intact"),
        "shared"
    );
    assert!(!super::folders::is_shared_agy_config_linked(
        &existing, &ws.home
    ));

    // ZCode new managed agent initializes credential-secret.
    let (zcode_res, updated) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({
            "action": "agentAdd",
            "mode": "new",
            "harnessId": "zcode",
            "name": "Code"
        }),
        &ws.home,
        &cipher,
    )
    .expect("add zcode");
    let (next_raw, next_snap) = updated.expect("persisted");
    raw = next_raw;
    snap = next_snap;
    assert_eq!(zcode_res["agentId"], "zcode~code");
    let secret_path = ws
        .home
        .join(".kettu/agents/zcode~code/.zcode/v2/credential-secret");
    assert!(fs::metadata(&secret_path).expect("secret exists").len() > 16);

    // Non-antigravity agent rejected for agentSetSharedConfig.
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentSetSharedConfig",
                "agentId": "zcode~code",
                "shared": true
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "invalid_request"
    );

    // Codebuddy new agent requires setup with site and key.
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentAdd",
                "mode": "new",
                "harnessId": "codebuddy",
                "name": "CN"
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "invalid_request"
    );
    let cb_key = "cb-secret-key-token";
    let (cb_res, updated) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({
            "action": "agentAdd",
            "mode": "new",
            "harnessId": "codebuddy",
            "name": "CN",
            "setup": {
                "confirmed": true,
                "site": "china",
                "key": cb_key
            }
        }),
        &ws.home,
        &cipher,
    )
    .expect("add codebuddy");
    let (next_raw, next_snap) = updated.expect("persisted");
    raw = next_raw;
    snap = next_snap;
    assert_eq!(cb_res["agentId"], "codebuddy~cn");
    assert!(cb_res["issue"].is_null());
    assert!(!cb_res.to_string().contains(cb_key));
    let cb_cfg: Value = serde_json::from_str(
        &fs::read_to_string(ws.home.join(".kettu/agents/codebuddy~cn/settings.json"))
            .expect("read codebuddy settings"),
    )
    .expect("valid json");
    assert_eq!(cb_cfg["env"]["CODEBUDDY_INTERNET_ENVIRONMENT"], "internal");
    assert_eq!(cb_cfg["env"]["CODEBUDDY_API_KEY"], cb_key);

    // DeepSeek new agent writes refs.DEEPSEEK_API_KEY to .credentials.yaml.
    let dsh_key = "dsh-secret-key-token";
    let (dsh_res, _) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({
            "action": "agentAdd",
            "mode": "new",
            "harnessId": "deepseek",
            "name": "Lab",
            "setup": {
                "confirmed": true,
                "key": dsh_key
            }
        }),
        &ws.home,
        &cipher,
    )
    .expect("add deepseek");
    assert_eq!(dsh_res["agentId"], "deepseek~lab");
    assert!(dsh_res["issue"].is_null());
    assert!(!dsh_res.to_string().contains(dsh_key));
    let dsh_yaml = fs::read_to_string(ws.home.join(".kettu/agents/deepseek~lab/.credentials.yaml"))
        .expect("read dsh credentials");
    assert!(dsh_yaml.contains("version: 1"));
    assert!(dsh_yaml.contains(&format!("DEEPSEEK_API_KEY: \"{dsh_key}\"")));
}

#[test]
fn agent_add_default_registers_harness_binds_sources_and_reports_missing_bridge() {
    let ws = TempWorkspace::new("add-default");
    let cipher = FakeCipher::protected();
    let codex_bin = ws.make_stub_bin("codex");

    // Start with codex hidden so default mode is allowed, and seed providers.json.
    ws.write(
        &ws.profile.join(SETTINGS_FILE_NAME),
        &json!({
            "version": 1,
            "promptSuggestionsDefaultOn": true,
            "onboarding": { "done": true, "step": "welcome" },
            "agentOverrides": {
                "codex": { "enabled": true, "hidden": true }
            },
            "agentBinaries": {
                "codex": codex_bin
            }
        })
        .to_string(),
    );
    ws.write(
        &ws.profile.join("state/providers.json"),
        &json!({
            "version": 1,
            "providers": [
                {
                    "id": "chat-only",
                    "name": "Chat Only",
                    "authKind": "bearer",
                    "endpoints": {
                        "chat": "https://chat.example.test/v1"
                    },
                    "models": [
                        { "id": "m-chat", "enabled": true, "recommended": true }
                    ],
                    "status": { "state": "connected" },
                    "updatedAt": 42
                }
            ]
        })
        .to_string(),
    );

    let (raw, snap) = load_settings(&ws.profile, false, None).expect("load settings");

    // Stale provider revision is rejected with conflict before modifying settings.
    assert_eq!(
        service_with(
            &ws.profile,
            &raw,
            &snap,
            &json!({
                "action": "agentAdd",
                "mode": "default",
                "harnessId": "codex",
                "setup": {
                    "confirmed": true,
                    "sources": [{ "id": "chat-only", "revision": 999 }]
                }
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "conflict"
    );

    // Valid default registration with convert-only provider binds it and reports missing bridge.
    let (res, updated) = service_with(
        &ws.profile,
        &raw,
        &snap,
        &json!({
            "action": "agentAdd",
            "mode": "default",
            "harnessId": "codex",
            "proxy": { "mode": "direct" },
            "setup": {
                "confirmed": true,
                "disableOfficial": true,
                "sources": [{ "id": "chat-only", "revision": 42 }]
            }
        }),
        &ws.home,
        &cipher,
    )
    .expect("add default codex");
    assert_eq!(res["agentId"], "codex");
    assert_eq!(res["login"], false);
    assert_eq!(res["issue"], "bridge");

    let (next_raw, next_snap) = updated.expect("persisted");
    assert_eq!(next_raw["agentOverrides"]["codex"]["enabled"], true);
    assert_eq!(next_raw["agentOverrides"]["codex"]["hidden"], false);
    assert_eq!(next_raw["agentNetworks"]["codex"]["mode"], "direct");

    let bindings: Value = serde_json::from_str(
        &fs::read_to_string(ws.profile.join("state/agent-providers.json"))
            .expect("read agent-providers.json"),
    )
    .expect("valid bindings json");
    assert_eq!(bindings["agents"]["codex"]["officialDisabled"], true);
    assert_eq!(
        bindings["agents"]["codex"]["bindings"][0]["providerId"],
        "chat-only"
    );
    assert_eq!(
        bindings["agents"]["codex"]["bindings"][0]["mainModel"],
        "m-chat"
    );
    assert_eq!(
        bindings["agents"]["codex"]["defaultSelection"]["providerId"],
        "chat-only"
    );

    // Re-adding already visible default codex fails with agent_unavailable.
    assert_eq!(
        service_with(
            &ws.profile,
            &next_raw,
            &next_snap,
            &json!({
                "action": "agentAdd",
                "mode": "default",
                "harnessId": "codex"
            }),
            &ws.home,
            &cipher,
        )
        .unwrap_err(),
        "agent_unavailable"
    );
}
