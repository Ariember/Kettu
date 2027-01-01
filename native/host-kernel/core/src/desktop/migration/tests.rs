//! Focused unit tests for native Rust desktop migration service.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::signature::{Ed25519KeyPair, KeyPair};
use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::tempdir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::desktop::account::store::sha256_hex;

use super::MigrationState;
use super::contract::{
    parse_resume_query, propose_standalone_bot_identity, validate_migration_plan_v1,
};
use super::detect::{DetectEnv, detect_external_workbenches};
use super::runner::{MIGRATOR_SIGNED_NAME, get_cache_status_with_keys, verify_update_file};
use super::secrets::{
    is_migration_credential_path, scan_migration_file_for_secrets, scan_migration_text_for_secrets,
};
use super::sessions::{
    DiscoverParams, ImportSessionError, ImportSessionParams, discover_importable_at,
    extract_turns_from_disk, import_session_with_own_pids, preview_importable_with_own_pids,
};

fn test_env(home: &Path) -> DetectEnv {
    let mut vars = HashMap::new();
    let home_str = home.to_string_lossy().into_owned();
    if cfg!(windows) {
        vars.insert("USERPROFILE".to_owned(), home_str.clone());
        vars.insert(
            "APPDATA".to_owned(),
            home.join("AppData")
                .join("Roaming")
                .to_string_lossy()
                .into_owned(),
        );
    } else {
        vars.insert("HOME".to_owned(), home_str.clone());
        vars.insert(
            "XDG_CONFIG_HOME".to_owned(),
            home.join(".config").to_string_lossy().into_owned(),
        );
    }
    DetectEnv {
        home_dir: home_str,
        is_windows: cfg!(windows),
        is_macos: cfg!(target_os = "macos"),
        vars,
    }
}

fn default_settings() -> Value {
    json!({
        "version": 1,
        "agents": {
            "claude-code": { "enabled": true },
            "codex": { "enabled": true }
        },
        "addedAgents": [],
        "disabledAgents": [],
        "general": { "defaultAgent": "codex" }
    })
}

#[test]
fn validation_rejects_unexpected_fields_and_invalid_inputs() {
    let dir = tempdir().unwrap();
    let home = tempdir().unwrap();
    let env = test_env(home.path());
    let settings = default_settings();
    let mut state = MigrationState::default();

    assert_eq!(
        state
            .service_with_env(
                dir.path(),
                &settings,
                "en",
                &env,
                1_700_000_000_000,
                &json!({ "action": "migration.unknown" }),
                |_| {},
            )
            .err(),
        Some("unsupported_op")
    );
    assert_eq!(
        state
            .service_with_env(
                dir.path(),
                &settings,
                "en",
                &env,
                1_700_000_000_000,
                &json!({ "action": "migration.detect", "extra": 1 }),
                |_| {},
            )
            .err(),
        Some("unexpected_field")
    );
    assert_eq!(
        state
            .service_with_env(
                dir.path(),
                &settings,
                "en",
                &env,
                1_700_000_000_000,
                &json!({ "action": "migration.scan", "source": "vscode" }),
                |_| {},
            )
            .err(),
        Some("invalid_request")
    );
    assert_eq!(
        state
            .service_with_env(
                dir.path(),
                &settings,
                "en",
                &env,
                1_700_000_000_000,
                &json!({ "action": "migration.inspectOffline", "targetPath": "relative.zip" }),
                |_| {},
            )
            .err(),
        Some("invalid_request")
    );
    assert_eq!(
        state
            .service_with_env(
                dir.path(),
                &settings,
                "en",
                &env,
                1_700_000_000_000,
                &json!({
                    "action": "migration.apply",
                    "previewId": "missing-id",
                    "importProjects": true,
                    "importSessions": true,
                    "importBots": true,
                    "importRepoInitScripts": false
                }),
                |_| {},
            )
            .err(),
        Some("not_found")
    );
}

#[test]
fn detect_workbenches_and_cache_ed25519_verification_work() {
    let profile = tempdir().unwrap();
    let home = tempdir().unwrap();
    let env = test_env(home.path());
    fs::create_dir_all(home.path().join(".orca").join("bots")).unwrap();
    fs::create_dir_all(home.path().join(".t3").join("userdata")).unwrap();

    let sources = detect_external_workbenches(&env);
    assert_eq!(sources.len(), 3);
    assert!(sources[0].detected);
    assert!(sources[1].detected);
    assert!(!sources[2].detected);

    // Sign a real manifest with an ephemeral Ed25519 test keypair and verify cache status.
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let keypair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pub_b64 = STANDARD.encode(keypair.public_key().as_ref());

    let bundle_bytes = b"console.log('{}');\n";
    let bundle_sha = sha256_hex(bundle_bytes);
    let manifest_bytes = serde_json::to_vec(&json!({
        "schemaVersion": 1,
        "version": "0.2.0",
        "minNodeVersion": "20.0.0",
        "generatedAt": "2026-12-23T00:00:00.000Z",
        "sources": ["orca", "t3", "paseo"],
        "bundle": {
            "filename": "kettu-migrate.mjs",
            "sizeBytes": bundle_bytes.len(),
            "sha256": bundle_sha,
        }
    }))
    .unwrap();

    let mut signed_msg = Vec::new();
    signed_msg.extend_from_slice(MIGRATOR_SIGNED_NAME.as_bytes());
    signed_msg.push(b'\n');
    signed_msg.extend_from_slice(&manifest_bytes);
    let sig = keypair.sign(&signed_msg);
    let sig_file = format!("{}\n", STANDARD.encode(sig.as_ref()));

    assert!(verify_update_file(
        MIGRATOR_SIGNED_NAME,
        &manifest_bytes,
        sig_file.as_bytes(),
        &[pub_b64.as_str()],
    ));
    assert!(!verify_update_file(
        MIGRATOR_SIGNED_NAME,
        b"tampered",
        sig_file.as_bytes(),
        &[pub_b64.as_str()],
    ));

    let cache_dir = profile.path().join("cache").join("kettu-migrate");
    fs::create_dir_all(&cache_dir).unwrap();
    fs::write(cache_dir.join("kettu-migrate.mjs"), bundle_bytes).unwrap();
    fs::write(cache_dir.join("manifest.json"), &manifest_bytes).unwrap();
    fs::write(cache_dir.join("manifest.json.sig"), sig_file.as_bytes()).unwrap();

    let status = get_cache_status_with_keys(profile.path(), &[pub_b64.as_str()]);
    assert!(status.cached);
    assert!(status.verified);
    assert_eq!(status.version.as_deref(), Some("0.2.0"));
    assert_eq!(status.size_bytes, bundle_bytes.len() as u64);

    // Tampered bundle invalidates verification.
    fs::write(cache_dir.join("kettu-migrate.mjs"), b"tampered").unwrap();
    let tampered = get_cache_status_with_keys(profile.path(), &[pub_b64.as_str()]);
    assert!(tampered.cached);
    assert!(!tampered.verified);
}

#[test]
fn secrets_and_credential_paths_are_detected() {
    assert!(is_migration_credential_path("/home/dev/.orca/auth.json"));
    assert!(is_migration_credential_path("C:\\Users\\dev\\.env.local"));
    assert!(is_migration_credential_path("keys/server.pem"));
    assert!(!is_migration_credential_path("space/notes.md"));

    assert!(
        scan_migration_text_for_secrets("sk-ant-api03-abcdefghijklmnopqrstuvwxyz1234").is_some()
    );
    assert!(scan_migration_text_for_secrets("AKIAIOSFODNN7EXAMPLE").is_some());
    assert!(scan_migration_text_for_secrets("normal markdown note").is_none());

    // Binary file with NUL byte is not flagged as text secret.
    assert!(scan_migration_file_for_secrets(b"\x00\x01AKIAIOSFODNN7EXAMPLE").is_none());
    // Clean UTF-8 text with secret IS flagged.
    assert!(scan_migration_file_for_secrets(b"token=ghp_1234567890abcdefghij1234567890").is_some());
}

#[test]
fn offline_zip_rejects_traversal_and_secrets_and_apply_preserves_existing_data() {
    let profile = tempdir().unwrap();
    let home = tempdir().unwrap();
    let existing_proj = tempdir().unwrap();
    let new_proj = tempdir().unwrap();
    let env = test_env(home.path());
    let settings = default_settings();

    // Seed existing project, session, and routine so we prove nothing existing is lost.
    fs::create_dir_all(profile.path().join("state")).unwrap();
    fs::write(
        profile.path().join("state").join("projects.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "projects": [{
                "path": existing_proj.path().to_string_lossy(),
                "name": "ExistingProject",
                "addedAt": 1000,
                "lastOpenedAt": 1000,
                "order": 0
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        profile.path().join("state").join("routines.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "routines": [{
                "id": "rt-existing",
                "name": "Existing Routine",
                "prompt": "Keep me",
                "agentId": "codex",
                "projectPath": null,
                "options": [],
                "trigger": { "kind": "schedule", "schedule": { "kind": "cron", "expression": "0 8 * * *" } },
                "scope": { "level": "read", "web": false },
                "timeLimitMinutes": 30,
                "keptRunSessions": 25,
                "enabled": true,
                "createdAt": 1000,
                "updatedAt": 1000,
                "checkedThrough": 1000
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // Build a Bot `.zip` archive with a traversal entry, credential file, secret memory,
    // valid memory, routine (forced paused), and safe workspace file.
    let zip_dir = tempdir().unwrap();
    let zip_path = zip_dir.path().join("release-bot.zip");
    {
        let file = File::create(&zip_path).unwrap();
        let mut writer = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        writer.start_file("bot.json", opts).unwrap();
        writer
            .write_all(
                br#"{
                  "name": "Release Bot",
                  "handle": "release-bot",
                  "description": "Ships releases",
                  "routines": [{ "name": "Daily", "schedule": "0 9 * * *", "enabled": true }]
                }"#,
            )
            .unwrap();

        writer.start_file("ROLE.md", opts).unwrap();
        writer
            .write_all(b"# Release Bot\nVerify changelogs.\n")
            .unwrap();

        writer.start_file("memory/notes.md", opts).unwrap();
        writer
            .write_all(b"# Notes\nKeep release notes concise.\n")
            .unwrap();

        writer.start_file("memory/leaked.md", opts).unwrap();
        writer
            .write_all(b"my key is AKIAIOSFODNN7EXAMPLE\n")
            .unwrap();

        writer.start_file("auth.json", opts).unwrap();
        writer.write_all(b"{\"token\":\"secret\"}").unwrap();

        writer.start_file("../escape.txt", opts).unwrap();
        writer.write_all(b"evil").unwrap();

        writer.start_file("space/checklist.md", opts).unwrap();
        writer.write_all(b"# Checklist\n- Tag release\n").unwrap();

        writer.finish().unwrap();
    }

    let mut state = MigrationState::default();
    let mut progress = Vec::new();
    let inspect = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_700_000_000_000,
            &json!({
                "action": "migration.inspectOffline",
                "scanId": "zip-1",
                "targetPath": zip_path.to_string_lossy(),
            }),
            |ev| progress.push(ev),
        )
        .expect("inspectOffline");
    assert_eq!(inspect.reply["isBotOnly"], true);
    assert_eq!(inspect.reply["bots"][0]["zipChecked"], true);
    assert_eq!(inspect.reply["bots"][0]["zipTraversalRejectedCount"], 1);
    assert_eq!(inspect.reply["bots"][0]["workspaceFileCount"], 1);
    assert_eq!(inspect.reply["bots"][0]["memoriesCount"], 1); // secret memory stripped!
    assert_eq!(progress.len(), 2);

    let preview_id = inspect.reply["previewId"].as_str().unwrap().to_owned();
    let bot_id_in_plan = inspect.reply["bots"][0]["id"].as_str().unwrap().to_owned();

    // Unregistered project grant must be rejected.
    assert_eq!(
        state
            .service_with_env(
                profile.path(),
                &settings,
                "en",
                &env,
                1_700_000_000_000,
                &json!({
                    "action": "migration.apply",
                    "previewId": preview_id,
                    "importProjects": false,
                    "importSessions": false,
                    "importBots": true,
                    "importRepoInitScripts": false,
                    "botOverrides": [{
                        "botId": bot_id_in_plan,
                        "grants": [{ "path": new_proj.path().to_string_lossy(), "access": "write" }]
                    }]
                }),
                |_| {},
            )
            .err(),
        Some("invalid_request")
    );

    // Apply with explicit read grant to existing registered project.
    let applied = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_700_000_000_000,
            &json!({
                "action": "migration.apply",
                "previewId": preview_id,
                "importProjects": false,
                "importSessions": false,
                "importBots": true,
                "importRepoInitScripts": false,
                "botOverrides": [{
                    "botId": bot_id_in_plan,
                    "grants": [{ "path": existing_proj.path().to_string_lossy(), "access": "read" }]
                }]
            }),
            |_| {},
        )
        .expect("apply");
    assert_eq!(applied.reply["receipt"]["botsCreated"], 1);
    assert_eq!(applied.reply["receipt"]["botMemoriesImported"], 1);
    assert_eq!(applied.reply["receipt"]["botRoutinesCreatedPaused"], 1);

    let created_bot_id = applied.reply["receipt"]["createdBotIds"][0]
        .as_str()
        .unwrap();
    assert!(
        profile
            .path()
            .join("bots")
            .join(created_bot_id)
            .join("space")
            .join("checklist.md")
            .is_file()
    );

    // Verify existing routine preserved AND migrated routine is strictly paused (`enabled: false`).
    let routines_raw: Value = serde_json::from_slice(
        &fs::read(profile.path().join("state").join("routines.json")).unwrap(),
    )
    .unwrap();
    let routines = routines_raw["routines"].as_array().unwrap();
    assert_eq!(routines.len(), 2);
    assert_eq!(routines[0]["id"], "rt-existing");
    assert_eq!(routines[0]["enabled"], true);
    assert_eq!(routines[1]["botId"], created_bot_id);
    assert_eq!(routines[1]["enabled"], false);
}

#[test]
fn session_discovery_preview_import_batch_and_register_config_dir_work() {
    let profile = tempdir().unwrap();
    let home = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let env = test_env(home.path());
    let settings = default_settings();

    // Seed existing settings.json with custom user preference that MUST be preserved.
    fs::write(
        profile.path().join("settings.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "general": { "language": "en", "customKeep": "stay" },
            "agents": { "claude-code": { "enabled": true }, "codex": { "enabled": true } },
            "addedAgents": []
        }))
        .unwrap(),
    )
    .unwrap();

    // Seed default claude-code session + isolated `.claude-work` session.
    let claude_proj = home.path().join(".claude").join("projects").join("demo");
    fs::create_dir_all(&claude_proj).unwrap();
    let proj_str = project_dir.path().to_string_lossy().into_owned();
    let jsonl = format!(
        "{}\n{}\n",
        json!({
            "type": "user",
            "sessionId": "sess-main-1",
            "cwd": proj_str,
            "timestamp": "2026-12-23T10:00:00.000Z",
            "message": { "role": "user", "content": "Implement rust migration" }
        }),
        json!({
            "type": "assistant",
            "sessionId": "sess-main-1",
            "cwd": proj_str,
            "timestamp": "2026-12-23T10:01:00.000Z",
            "message": { "role": "assistant", "model": "claude-sonnet-4-5", "content": "Done!" }
        })
    );
    fs::write(claude_proj.join("sess-main-1.jsonl"), jsonl).unwrap();

    let work_claude = home.path().join(".claude-work");
    let work_proj = work_claude.join("projects").join("work");
    fs::create_dir_all(&work_proj).unwrap();
    let work_jsonl = format!(
        "{}\n",
        json!({
            "type": "user",
            "sessionId": "sess-work-1",
            "cwd": proj_str,
            "timestamp": "2026-12-23T11:00:00.000Z",
            "message": { "role": "user", "content": "Review work PR" }
        })
    );
    fs::write(work_proj.join("sess-work-1.jsonl"), work_jsonl).unwrap();

    let mut state = MigrationState::default();

    // 1. Discover sessions
    let disc = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_700_000_000_000,
            &json!({ "action": "migration.discoverSessions", "harnessIds": ["claude-code"] }),
            |_| {},
        )
        .expect("discover");
    assert_eq!(disc.reply["total"], 2);
    assert_eq!(
        disc.reply["unregisteredConfigDirs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let main_session = disc.reply["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["acpSessionId"] == "sess-main-1")
        .unwrap()
        .clone();
    let main_key = main_session["dedupeKey"].as_str().unwrap().to_owned();

    // 2. Ephemeral preview
    let prev = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_700_000_000_000,
            &json!({
                "action": "migration.previewSession",
                "dedupeKey": main_key,
                "harnessId": "claude-code",
                "nativeSessionId": "sess-main-1"
            }),
            |_| {},
        )
        .expect("preview");
    assert_eq!(
        prev.reply["preview"]["recentTurns"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // 3. Import session as Tier C replica continuing with codex
    let imp = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_700_000_000_000,
            &json!({
                "action": "migration.importSession",
                "dedupeKey": main_key,
                "harnessId": "claude-code",
                "acpSessionId": "sess-main-1",
                "continueWithAgentId": "codex"
            }),
            |_| {},
        )
        .expect("importSession");
    assert_eq!(imp.reply["ok"], true);
    assert_eq!(imp.reply["session"]["agentId"], "codex");
    assert!(profile.path().join("state").join("threads.db").is_file());

    // 4. Register isolated config dir `.claude-work` preserving existing settings.json keys
    let reg = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_700_000_000_000,
            &json!({
                "action": "migration.registerConfigDir",
                "harnessId": "claude-code",
                "configDir": work_claude.to_string_lossy(),
            }),
            |_| {},
        )
        .expect("registerConfigDir");
    assert_eq!(reg.reply["alreadyRegistered"], false);
    assert!(reg.reload_settings);
    let saved_settings: Value =
        serde_json::from_slice(&fs::read(profile.path().join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved_settings["general"]["customKeep"], "stay");
    assert_eq!(saved_settings["addedAgents"].as_array().unwrap().len(), 1);

    // Calling registerConfigDir again is idempotent.
    let reg_again = state
        .service_with_env(
            profile.path(),
            &saved_settings,
            "en",
            &env,
            1_700_000_000_000,
            &json!({
                "action": "migration.registerConfigDir",
                "harnessId": "claude-code",
                "configDir": work_claude.to_string_lossy(),
            }),
            |_| {},
        )
        .expect("registerConfigDir idempotent");
    assert_eq!(reg_again.reply["alreadyRegistered"], true);

    // 5. Missing cwd returns structured cwd_missing error instead of failing hard.
    let missing_cwd = home.path().join("does-not-exist-folder");
    let missing_res = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_700_000_000_000,
            &json!({
                "action": "migration.importSession",
                "harnessId": "codex",
                "acpSessionId": "s-missing",
                "projectPath": missing_cwd.to_string_lossy(),
            }),
            |_| {},
        )
        .expect("cwd_missing structured response");
    assert_eq!(missing_res.reply["ok"], false);
    assert_eq!(missing_res.reply["errorCode"], "cwd_missing");
    assert_eq!(missing_res.reply["needsOverrideCwd"], true);

    // 6. Batch import with mixed ok + cwd_missing
    let batch = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_700_000_000_000,
            &json!({
                "action": "migration.importBatch",
                "items": [
                    {
                        "clientKey": "ok-1",
                        "harnessId": "claude-code",
                        "acpSessionId": "sess-main-1",
                        "projectPath": proj_str
                    },
                    {
                        "clientKey": "miss-2",
                        "harnessId": "codex",
                        "acpSessionId": "s-missing-batch",
                        "projectPath": missing_cwd.to_string_lossy()
                    }
                ],
                "concurrency": 4
            }),
            |_| {},
        )
        .expect("importBatch");
    assert_eq!(batch.reply["importedCount"], 1);
    assert_eq!(batch.reply["failedCount"], 1);
    assert_eq!(batch.reply["results"][1]["error"]["needsOverrideCwd"], true);
}

#[test]
fn helpers_propose_collision_safe_identities_and_parse_resume_queries() {
    let proposed = propose_standalone_bot_identity(
        "Release Bot",
        "release-bot",
        &[("Release Bot".to_owned(), "release-bot".to_owned())],
    );
    assert!(proposed.collided);
    assert_eq!(proposed.name, "Release Bot 2");
    assert_eq!(proposed.handle, "release-bot-2");

    let parsed = parse_resume_query("claude --resume abc-123").unwrap();
    assert_eq!(parsed.harness_hint.as_deref(), Some("claude-code"));
    assert_eq!(parsed.session_id, "abc-123");

    let plan = validate_migration_plan_v1(&json!({
        "schemaVersion": 1,
        "migratorVersion": "0.1.0",
        "generatedAt": "2026-12-23T00:00:00.000Z",
        "sources": [],
        "projects": [],
        "sessions": [],
        "bots": [{
            "id": "b1",
            "source": "orca",
            "name": "Bot",
            "handle": "bot",
            "roleMarkdown": "Hi",
            "memories": [],
            "skillRefs": [],
            "routines": [{ "name": "Daily", "schedule": "0 9 * * *", "enabled": true }],
            "sourcePath": "/tmp/bot"
        }],
        "repoInitScripts": [{
            "source": "orca",
            "projectPath": "/tmp/p",
            "filename": "init.sh",
            "filePath": "/tmp/p/init.sh",
            "preview": "echo hi",
            "defaultSelected": true
        }],
        "skipped": [],
        "warnings": []
    }))
    .unwrap();
    // Safety invariants enforced during validation:
    assert!(!plan.bots[0].routines[0].enabled);
    assert!(!plan.repo_init_scripts[0].default_selected);
}

fn path_to_file_uri(path: &Path) -> String {
    let normalized = path
        .to_string_lossy()
        .replace('\\', "/")
        .replace(' ', "%20");
    if normalized.starts_with('/') {
        format!("file://{normalized}")
    } else {
        format!("file:///{normalized}")
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn dir_entry_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn cursor_sqlite_and_jsonl_discovery_preview_bounded_turns_and_zero_sidecars() {
    let profile = tempdir().unwrap();
    let home = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let env = test_env(home.path());
    let settings = json!({
        "version": 1,
        "agents": { "cursor": { "enabled": true } },
        "addedAgents": [],
        "disabledAgents": [],
        "general": { "defaultAgent": "cursor" }
    });
    let proj_str = project_dir.path().to_string_lossy().into_owned();

    // 1. Seed Cursor store.db with hex-encoded meta + blobs
    let cursor_dir = home.path().join(".cursor");
    let chat_dir = cursor_dir.join("chats").join("ws-hash-1").join("cur-db-1");
    fs::create_dir_all(&chat_dir).unwrap();
    let store_db = chat_dir.join("store.db");
    {
        let conn = Connection::open(&store_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (key TEXT, value TEXT); CREATE TABLE blobs (data TEXT);",
        )
        .unwrap();
        let meta_json = json!({
            "agentId": "cur-db-1",
            "name": "Cursor DB session",
            "cwd": proj_str,
            "lastUsedModel": "claude-4.5-sonnet",
            "createdAt": 1_750_000_000_000i64,
            "updatedAt": 1_750_000_050_000i64,
        })
        .to_string();
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)",
            ("0", encode_hex(meta_json.as_bytes())),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blobs (data) VALUES (?1)",
            [json!({ "role": "user", "content": "Audit Cursor store.db reader" }).to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blobs (data) VALUES (?1)",
            [json!({ "role": "assistant", "content": "Store.db audit passed." }).to_string()],
        )
        .unwrap();
    }

    // 2. Seed Cursor agent-transcripts JSONL
    let transcripts_dir = cursor_dir
        .join("projects")
        .join("app-slug")
        .join("agent-transcripts");
    fs::create_dir_all(&transcripts_dir).unwrap();
    fs::write(
        transcripts_dir.join("cur-jsonl-2.jsonl"),
        format!(
            "{}\n{}\n",
            json!({ "role": "user", "cwd": proj_str, "content": "Check JSONL transcript" }),
            json!({ "role": "assistant", "content": "JSONL transcript looks clean." })
        ),
    )
    .unwrap();

    // 3. Seed a long Cursor store.db (>500 turns) to verify bounded newest-turns & firstPrompt recovery
    let long_dir = cursor_dir.join("chats").join("ws-hash-2").join("cur-long");
    fs::create_dir_all(&long_dir).unwrap();
    let long_db = long_dir.join("store.db");
    {
        let mut conn = Connection::open(&long_db).unwrap();
        conn.execute_batch("CREATE TABLE blobs (id TEXT PRIMARY KEY, data BLOB);")
            .unwrap();
        let tx = conn.transaction().unwrap();
        {
            let mut stmt = tx
                .prepare("INSERT INTO blobs (id, data) VALUES (?1, ?2)")
                .unwrap();
            for i in 0..520usize {
                let role = if i % 2 == 0 { "user" } else { "assistant" };
                let body = json!({ "role": role, "content": format!("message {i}") }).to_string();
                stmt.execute((format!("b-{:04}", 9_999 - i), body.as_bytes()))
                    .unwrap();
            }
        }
        tx.commit().unwrap();
    }

    let mut state = MigrationState::default();
    let disc = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_750_000_100_000,
            &json!({ "action": "migration.discoverSessions", "harnessIds": ["cursor"] }),
            |_| {},
        )
        .expect("discover cursor");
    assert_eq!(disc.reply["total"], 3);
    assert_eq!(dir_entry_names(&chat_dir), vec!["store.db"]);
    assert_eq!(dir_entry_names(&long_dir), vec!["store.db"]);

    let db_sess = disc.reply["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["acpSessionId"] == "cur-db-1")
        .unwrap()
        .clone();
    assert_eq!(db_sess["title"], "Cursor DB session");
    assert_eq!(db_sess["firstPrompt"], "Audit Cursor store.db reader");
    assert_eq!(db_sess["model"], "claude-4.5-sonnet");
    assert_eq!(db_sess["messageCount"], 2);
    assert_eq!(db_sess["tier"], "native");

    // Preview cur-db-1 stays strictly read-only
    let prev = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_750_000_100_000,
            &json!({
                "action": "migration.previewSession",
                "dedupeKey": db_sess["dedupeKey"],
                "harnessId": "cursor",
                "nativeSessionId": "cur-db-1",
            }),
            |_| {},
        )
        .expect("preview cur-db-1");
    assert_eq!(
        prev.reply["preview"]["firstPrompt"],
        "Audit Cursor store.db reader"
    );
    assert_eq!(
        prev.reply["preview"]["latestReply"],
        "Store.db audit passed."
    );
    assert_eq!(dir_entry_names(&chat_dir), vec!["store.db"]);

    // Bounded turns & preview on cur-long (>500 turns)
    let turns = extract_turns_from_disk("cursor", None, "cur-long", Some(&long_db), &env);
    assert_eq!(turns.len(), 500);
    assert_eq!(turns[0].text, "message 20");
    assert!(turns[0].older_omitted);
    assert!(!turns[1].older_omitted);
    assert_eq!(turns[499].text, "message 519");

    let long_prev = preview_importable_with_own_pids(
        profile.path(),
        &settings,
        &env,
        "cursor",
        "cur-long",
        Some("cursor"),
        None,
        None,
        None,
        None,
    )
    .expect("preview cur-long");
    assert_eq!(long_prev["firstPrompt"], "message 0");
    assert_eq!(long_prev["latestReply"], "message 519");
    assert!(long_prev["turnCount"].is_null());
    assert_eq!(long_prev["messageCount"], 520);
    assert_eq!(dir_entry_names(&long_dir), vec!["store.db"]);

    // Native import of cur-db-1 succeeds truthfully
    let imp = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_750_000_100_000,
            &json!({
                "action": "migration.importSession",
                "harnessId": "cursor",
                "acpSessionId": "cur-db-1",
            }),
            |_| {},
        )
        .expect("import cur-db-1");
    assert_eq!(imp.reply["ok"], true);
    assert_eq!(imp.reply["session"]["agentId"], "cursor");
}

#[test]
fn antigravity_workspace_map_inheritance_and_prompt_cleanup() {
    let profile = tempdir().unwrap();
    let home = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let env = test_env(home.path());
    let settings = json!({
        "version": 1,
        "agents": { "antigravity": { "enabled": true } },
        "addedAgents": [],
        "disabledAgents": [],
        "general": { "defaultAgent": "antigravity" }
    });

    let parent_id = "11111111-1111-4111-8111-111111111111";
    let child_id = "22222222-2222-4222-8222-222222222222";
    let app_root = home.path().join(".gemini").join("antigravity-cli");
    fs::create_dir_all(&app_root).unwrap();

    // Seed conversation_summaries.db with parent workspace URI + child inheriting via parent_conversation_id
    let summaries_db = app_root.join("conversation_summaries.db");
    {
        let conn = Connection::open(&summaries_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                workspace_uris TEXT,
                parent_conversation_id TEXT
            );",
        )
        .unwrap();
        let uris_json = json!([path_to_file_uri(project_dir.path())]).to_string();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2, NULL)",
            (parent_id, uris_json),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO conversation_summaries VALUES (?1, '', ?2)",
            (child_id, parent_id),
        )
        .unwrap();
    }

    let parent_logs = app_root
        .join("brain")
        .join(parent_id)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&parent_logs).unwrap();
    fs::write(
        parent_logs.join("transcript.jsonl"),
        [
            json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "created_at": "2026-12-01T10:00:00.000Z",
                "content": "<USER_REQUEST>\n<kettu-context>hidden</kettu-context>Fix the login page\n\nIt is blank.\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nNoon.\n</ADDITIONAL_METADATA>"
            })
            .to_string(),
            json!({
                "step_index": 1,
                "source": "MODEL",
                "type": "GENERIC",
                "created_at": "2026-12-01T10:00:02.000Z",
                "content": "total 0"
            })
            .to_string(),
            json!({
                "step_index": 2,
                "source": "MODEL",
                "type": "PLANNER_RESPONSE",
                "created_at": "2026-12-01T10:00:04.000Z",
                "content": "Fixed."
            })
            .to_string(),
        ]
        .join("\n"),
    )
    .unwrap();

    let child_logs = app_root
        .join("brain")
        .join(child_id)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&child_logs).unwrap();
    fs::write(
        child_logs.join("transcript.jsonl"),
        json!({
            "role": "user",
            "content": "Inspect subagent output",
            "timestamp": "2026-12-01T10:01:00.000Z"
        })
        .to_string(),
    )
    .unwrap();

    let mut state = MigrationState::default();
    let disc = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_750_000_100_000,
            &json!({ "action": "migration.discoverSessions", "harnessIds": ["antigravity"] }),
            |_| {},
        )
        .expect("discover antigravity");
    assert_eq!(disc.reply["total"], 2);
    // Ensure conversation_summaries.db was read without creating -wal/-shm sidecars.
    let root_entries = dir_entry_names(&app_root);
    assert!(
        !root_entries
            .iter()
            .any(|n| n.ends_with("-wal") || n.ends_with("-shm"))
    );

    let sessions = disc.reply["sessions"].as_array().unwrap();
    let parent_s = sessions
        .iter()
        .find(|s| s["acpSessionId"] == parent_id)
        .unwrap();
    let child_s = sessions
        .iter()
        .find(|s| s["acpSessionId"] == child_id)
        .unwrap();

    assert_eq!(parent_s["title"], "Fix the login page It is blank.");
    assert_eq!(parent_s["firstPrompt"], "Fix the login page It is blank.");
    assert_eq!(parent_s["messageCount"], 2);
    assert_eq!(parent_s["cwdExists"], true);
    assert_eq!(child_s["cwdExists"], true);
    assert_eq!(child_s["cwd"], parent_s["cwd"]);

    // Preview child without cached dedupeKey still backfills cwd from conversation_summaries.db
    let child_prev = preview_importable_with_own_pids(
        profile.path(),
        &settings,
        &env,
        "antigravity",
        child_id,
        Some("antigravity"),
        None,
        None,
        None,
        None,
    )
    .expect("preview child");
    assert_eq!(child_prev["cwdExists"], true);
    assert_eq!(child_prev["cwd"], parent_s["cwd"]);

    // Direct native import without prior dedupeKey resolves transcript + workspace-map freshly
    let mut fresh_state = MigrationState::default();
    let imp = fresh_state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_750_000_100_000,
            &json!({
                "action": "migration.importSession",
                "harnessId": "antigravity",
                "acpSessionId": parent_id,
            }),
            |_| {},
        )
        .expect("direct native import antigravity");
    assert_eq!(imp.reply["ok"], true);
    assert_eq!(imp.reply["session"]["agentId"], "antigravity");
    assert_eq!(imp.reply["session"]["scratch"], false);
}

#[test]
fn claude_external_holder_and_prompt_cache_discovery_preview_and_safe_native_import() {
    let profile = tempdir().unwrap();
    let home = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let env = test_env(home.path());
    let settings = default_settings();
    let proj_str = project_dir.path().to_string_lossy().into_owned();

    let claude_dir = home.path().join(".claude");
    let proj_logs = claude_dir.join("projects").join("demo-proj");
    let sessions_dir = claude_dir.join("sessions");
    fs::create_dir_all(&proj_logs).unwrap();
    fs::create_dir_all(&sessions_dir).unwrap();

    let now_ms: u64 = 1_760_000_060_000;
    let transcript_path = proj_logs.join("claude-live-1.jsonl");
    fs::write(
        &transcript_path,
        [
            json!({
                "type": "user",
                "sessionId": "claude-live-1",
                "cwd": proj_str,
                "timestamp": "2025-10-09T08:50:00.000Z",
                "message": { "role": "user", "content": "Preserve my prompt cache" }
            })
            .to_string(),
            json!({
                "type": "permission-mode",
                "sessionId": "claude-live-1",
                "permissionMode": "acceptEdits"
            })
            .to_string(),
            json!({
                "type": "attachment",
                "sessionId": "claude-live-1",
                "attachment": {
                    "type": "model",
                    "identity": { "modelId": "claude-opus-4-6[1m]" }
                }
            })
            .to_string(),
            json!({
                "type": "api-request",
                "sessionId": "claude-live-1",
                "querySource": "repl_main_thread",
                "params": {
                    "model": "claude-opus-4-6-20260101",
                    "output_config": { "effort": "high" }
                }
            })
            .to_string(),
            json!({
                "type": "assistant",
                "sessionId": "claude-live-1",
                "cwd": proj_str,
                "timestamp": "2025-10-09T08:54:00.000Z",
                "message": {
                    "role": "assistant",
                    "model": "claude-opus-4-6-20260101",
                    "content": [{ "type": "text", "text": "Cache preserved." }],
                    "usage": {
                        "input_tokens": 100,
                        "cache_read_input_tokens": 500,
                        "cache_creation_input_tokens": 2100,
                        "speed": "fast",
                        "cache_creation": {
                            "ephemeral_5m_input_tokens": 100,
                            "ephemeral_1h_input_tokens": 2000
                        }
                    }
                }
            })
            .to_string(),
        ]
        .join("\n"),
    )
    .unwrap();

    // Seed an active external holder lock file using the current alive test PID (`entrypoint: "cli"`).
    let my_pid = std::process::id();
    let lock_file = sessions_dir.join(format!("{my_pid}.json"));
    fs::write(
        &lock_file,
        json!({
            "pid": my_pid,
            "sessionId": "claude-live-1",
            "entrypoint": "cli",
            "status": "idle"
        })
        .to_string(),
    )
    .unwrap();

    // 1. Discovery surfaces held=true, 1h cache TTL, and context-suffixed model within the hot window
    let disc = discover_importable_at(
        profile.path(),
        &settings,
        &env,
        &DiscoverParams {
            project_path: None,
            harness_ids: Some(vec!["claude-code".to_owned()]),
            query: None,
            hide_empty: false,
            hide_imported: false,
            include_unregistered: true,
            limit: 50,
            cursor: None,
        },
        now_ms,
        None,
    )
    .expect("discover claude");
    assert_eq!(disc.sessions.len(), 1);
    let item = &disc.sessions[0];
    assert!(item.held);
    assert_eq!(item.model.as_deref(), Some("claude-opus-4-6[1m]"));
    assert_eq!(
        item.cache.as_ref().and_then(|c| c["ttl"].as_i64()),
        Some(3_600_000)
    );

    // 2. When PID is owned by Kettu itself, held must be false
    let own_pids: HashSet<u32> = HashSet::from([my_pid]);
    let own_disc = discover_importable_at(
        profile.path(),
        &settings,
        &env,
        &DiscoverParams {
            project_path: None,
            harness_ids: Some(vec!["claude-code".to_owned()]),
            query: None,
            hide_empty: false,
            hide_imported: false,
            include_unregistered: true,
            limit: 50,
            cursor: None,
        },
        now_ms,
        Some(&own_pids),
    )
    .expect("discover claude own pid");
    assert!(!own_disc.sessions[0].held);

    // 3. Preview refreshes live held/cache state
    let prev_held = preview_importable_with_own_pids(
        profile.path(),
        &settings,
        &env,
        "claude-code",
        "claude-live-1",
        Some("claude-code"),
        None,
        None,
        None,
        None,
    )
    .expect("preview held");
    assert_eq!(prev_held["held"], true);
    assert_eq!(prev_held["cache"]["ttl"], 3_600_000);

    // 4. Native import REFUSES externally held session with session_busy and writes nothing
    let base_params = || ImportSessionParams {
        agent_id: "claude-code".to_owned(),
        source_harness_id: "claude-code".to_owned(),
        acp_session_id: "claude-live-1".to_owned(),
        project_path: Some(Some(proj_str.clone())),
        override_cwd: None,
        config_dir: None,
        fork: false,
        tier: Some("native".to_owned()),
        continue_with_agent_id: None,
        auto_add_project: true,
        remote_session_id: None,
        no_project: false,
        title: None,
        model: None,
        created_at: None,
        updated_at: None,
        external_worktree: false,
        replica_turns: None,
        source_file_hint: None,
    };
    let held_err = import_session_with_own_pids(
        profile.path(),
        &settings,
        &env,
        base_params(),
        None,
        now_ms,
        None,
    )
    .expect_err("must refuse held external session");
    assert!(matches!(
        held_err,
        ImportSessionError::Code("session_busy", _)
    ));
    assert!(!profile.path().join("state").join("sessions.json").exists());

    // 5. Once lock belongs to Kettu's entrypoint ("kettu"), native import succeeds and persists cache + outside
    fs::write(
        &lock_file,
        json!({
            "pid": my_pid,
            "sessionId": "claude-live-1",
            "entrypoint": "kettu"
        })
        .to_string(),
    )
    .unwrap();
    let imported = import_session_with_own_pids(
        profile.path(),
        &settings,
        &env,
        base_params(),
        None,
        now_ms,
        None,
    )
    .expect("native import succeeds when not externally held");
    assert_eq!(imported.agent_id, "claude-code");
    assert_eq!(imported.tier, "native");

    let saved: Value = serde_json::from_slice(
        &fs::read(profile.path().join("state").join("sessions.json")).unwrap(),
    )
    .unwrap();
    let rec = &saved["sessions"][0];
    assert_eq!(rec["instructionsAhead"], true);
    assert_eq!(rec["cache"]["ttl"], 3_600_000);
    assert_eq!(rec["outside"]["model"], "claude-opus-4-6[1m]");
    assert_eq!(rec["outside"]["effort"], "high");
    assert_eq!(rec["outside"]["fast"], true);
    assert_eq!(rec["outside"]["mode"], "acceptEdits");
}

#[test]
fn safe_native_imports_refuse_simulated_success_and_stale_or_unregistered_sources() {
    let profile = tempdir().unwrap();
    let home = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let env = test_env(home.path());
    let settings = json!({
        "version": 1,
        "agents": {
            "claude-code": { "enabled": true },
            "codex": { "enabled": true },
            "cursor": { "enabled": true },
            "goose": { "enabled": true }
        },
        "addedAgents": [],
        "disabledAgents": [],
        "general": { "defaultAgent": "codex" }
    });
    let proj_str = project_dir.path().to_string_lossy().into_owned();
    let mut state = MigrationState::default();

    // 1. Missing session on disk-backed harness MUST return not_found (never simulate success)
    assert_eq!(
        state
            .service_with_env(
                profile.path(),
                &settings,
                "en",
                &env,
                1_750_000_000_000,
                &json!({
                    "action": "migration.importSession",
                    "harnessId": "codex",
                    "acpSessionId": "does-not-exist-on-disk",
                    "projectPath": proj_str,
                }),
                |_| {},
            )
            .err(),
        Some("not_found")
    );
    assert!(!profile.path().join("state").join("sessions.json").exists());

    // 2. Protocol-only non-disk harness MUST return needs_host (never simulate success)
    assert_eq!(
        state
            .service_with_env(
                profile.path(),
                &settings,
                "en",
                &env,
                1_750_000_000_000,
                &json!({
                    "action": "migration.importSession",
                    "harnessId": "goose",
                    "acpSessionId": "goose-live-only-1",
                    "projectPath": proj_str,
                }),
                |_| {},
            )
            .err(),
        Some("needs_host")
    );

    // 3. Direct native import from an unregistered isolated configDir MUST be rejected without prior discover
    let work_claude = home.path().join(".claude-work");
    let work_proj = work_claude.join("projects").join("work");
    fs::create_dir_all(&work_proj).unwrap();
    fs::write(
        work_proj.join("work-sess-1.jsonl"),
        json!({
            "type": "user",
            "sessionId": "work-sess-1",
            "cwd": proj_str,
            "timestamp": "2026-12-23T11:00:00.000Z",
            "message": { "role": "user", "content": "Secret work prompt" }
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        state
            .service_with_env(
                profile.path(),
                &settings,
                "en",
                &env,
                1_750_000_000_000,
                &json!({
                    "action": "migration.importSession",
                    "harnessId": "claude-code",
                    "acpSessionId": "work-sess-1",
                    "configDir": work_claude.to_string_lossy(),
                    "tier": "native",
                    "projectPath": proj_str,
                }),
                |_| {},
            )
            .err(),
        Some("operation_restricted")
    );

    // 4. Stale discovered cache entry whose source file disappeared on disk MUST fail with not_found
    let main_proj = home.path().join(".claude").join("projects").join("demo");
    fs::create_dir_all(&main_proj).unwrap();
    let ephemeral_file = main_proj.join("gone-sess-1.jsonl");
    fs::write(
        &ephemeral_file,
        json!({
            "type": "user",
            "sessionId": "gone-sess-1",
            "cwd": proj_str,
            "timestamp": "2026-12-23T11:00:00.000Z",
            "message": { "role": "user", "content": "Soon deleted" }
        })
        .to_string(),
    )
    .unwrap();
    let disc = state
        .service_with_env(
            profile.path(),
            &settings,
            "en",
            &env,
            1_750_000_000_000,
            &json!({ "action": "migration.discoverSessions", "harnessIds": ["claude-code"] }),
            |_| {},
        )
        .expect("discover");
    let gone_key = disc.reply["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["acpSessionId"] == "gone-sess-1")
        .unwrap()["dedupeKey"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::remove_file(&ephemeral_file).unwrap();
    assert_eq!(
        state
            .service_with_env(
                profile.path(),
                &settings,
                "en",
                &env,
                1_750_000_000_000,
                &json!({
                    "action": "migration.importSession",
                    "dedupeKey": gone_key,
                    "harnessId": "claude-code",
                    "acpSessionId": "gone-sess-1",
                    "tier": "native",
                }),
                |_| {},
            )
            .err(),
        Some("not_found")
    );

    // 5. Existing movedChat session refuses re-import, and takenEarlier refuses duplicate native attach
    fs::create_dir_all(profile.path().join("state")).unwrap();
    fs::write(
        profile.path().join("state").join("sessions.json"),
        serde_json::to_vec(&json!({
            "version": 1,
            "sessions": [
                {
                    "id": "existing-moved",
                    "agentId": "codex",
                    "acpSessionId": "moved-acp-1",
                    "projectPath": proj_str,
                    "origin": "bot_main",
                    "parentId": null,
                    "movedChat": { "at": 1000 }
                },
                {
                    "id": "existing-earlier",
                    "agentId": "claude-code",
                    "acpSessionId": "other-acp",
                    "projectPath": proj_str,
                    "origin": "user",
                    "parentId": null,
                    "earlier": [{ "agentId": "codex", "acpSessionId": "taken-earlier-1" }]
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        state
            .service_with_env(
                profile.path(),
                &settings,
                "en",
                &env,
                1_750_000_000_000,
                &json!({
                    "action": "migration.importSession",
                    "harnessId": "codex",
                    "acpSessionId": "moved-acp-1",
                    "projectPath": proj_str,
                }),
                |_| {},
            )
            .err(),
        Some("operation_restricted")
    );
    assert_eq!(
        state
            .service_with_env(
                profile.path(),
                &settings,
                "en",
                &env,
                1_750_000_000_000,
                &json!({
                    "action": "migration.importSession",
                    "harnessId": "codex",
                    "acpSessionId": "taken-earlier-1",
                    "continueWithAgentId": "codex",
                    "tier": "native",
                    "projectPath": proj_str,
                }),
                |_| {},
            )
            .err(),
        Some("session_busy")
    );
}
