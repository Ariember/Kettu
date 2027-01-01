use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use serde_json::{Value, json};
use tempfile::tempdir;

use super::Ssh;
use super::config::{ConfigOpener, SshConfigEnv};
use super::known_hosts::{hmac_sha1, match_known_hosts_pattern, parse_known_hosts_text};
use super::mutate::SshRuntime;
use super::probe::{BufferedCommandResult, CommandRunner};
use super::secrets::{SecretCipher, SshSecretsStore};
use super::vault::{read_snapshot_with_env, sanitize_ssh_raw_error};
use crate::transport::codec::{CodecError, MAX_CODEC_BYTES, deflate_raw_bytes, inflate_raw_bytes};
use crate::transport::framer::{
    DEFAULT_MAX_BUFFERED_BYTES, FramerError, MAX_NOISE_MESSAGE, StreamFramer, encode_stream_frame,
};
use crate::transport::ssh::{
    BoundedOutput, TailBuffer, format_spawn_error, is_loopback_forward_target, validate_args,
    validate_command, validate_env, validate_ssh_forward_args,
};
use crate::transport::transfer::{
    ByteAssembler, MAX_ASSEMBLER_BYTES, MAX_TRANSFER_BYTES, TransferError, check_transfer_size,
    format_collision_filename, format_host_key_fingerprint, is_valid_transfer_id, sha256_hex,
    validate_transfer_filename,
};

fn service(profile: &Path, name: &str, data: &Value) -> Result<Value, &'static str> {
    super::service(profile, name, data, 1)
}

#[test]
fn cold_refresh_preserves_the_last_live_revision() {
    let dir = tempdir().unwrap();
    for action in ["get", "refresh"] {
        let request = json!({"action":action});
        let current = super::service(dir.path(), "ssh", &request, 5).unwrap();
        assert_eq!(current["revision"], 5);
        assert_eq!(
            super::service(dir.path(), "ssh", &request, 0),
            Err("invalid_request")
        );
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

fn make_ssh_pub_blob(algorithm: &str, key_material: &[u8]) -> (String, String) {
    let algo = algorithm.as_bytes();
    let mut blob = Vec::with_capacity(4 + algo.len() + key_material.len());
    blob.extend_from_slice(&(algo.len() as u32).to_be_bytes());
    blob.extend_from_slice(algo);
    blob.extend_from_slice(key_material);
    let b64 = STANDARD.encode(&blob);
    let fp = format_host_key_fingerprint(&blob);
    (b64, fp)
}

#[test]
fn fresh_empty_profile_returns_cold_snapshot_without_creating_files() {
    let dir = tempdir().expect("tempdir");
    let snap = service(dir.path(), "ssh", &json!({ "action": "get" })).expect("cold ssh get");
    assert_eq!(snap["revision"], 1);
    assert_eq!(snap["enabled"], false);
    assert_eq!(snap["encryptedSecrets"], cfg!(windows));
    assert_eq!(snap["plainTextSecrets"], !cfg!(windows));
    assert_eq!(snap["servers"], json!([]));
    assert_eq!(snap["credentials"], json!([]));
    assert_eq!(snap["audit"], json!([]));
    assert_eq!(snap["leases"], json!([]));
    assert_eq!(snap["forwards"], json!([]));
    assert_eq!(snap["activeLeases"], 0);
    assert_eq!(snap["activeForwards"], 0);

    let refreshed = service(
        dir.path(),
        "ssh",
        &json!({ "action": "refresh", "loginDetails": true }),
    )
    .expect("cold ssh refresh");
    assert_eq!(refreshed, snap);

    // Cold reads must never create or modify any file on disk.
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn projects_vault_credentials_audit_and_trust_without_decrypting_secrets() {
    let dir = tempdir().expect("tempdir");
    let now_ms: i64 = 1_750_000_000_000;
    let secret_canary = "SUPER-SECRET-CANARY-99421";
    let key_path = "/home/isolated-user/.ssh/id_ed25519_work";
    let (pub_b64, offered_fp) = make_ssh_pub_blob("ssh-ed25519", &[42u8; 32]);
    let (_, trusted_fp) = make_ssh_pub_blob("ssh-ed25519", &[7u8; 32]);
    let (_, cred_fp) = make_ssh_pub_blob("ssh-ed25519", &[11u8; 32]);

    let vault = json!({
        "version": 1,
        "enabled": true,
        "configSignInMigrated": true,
        "credentials": [
            {
                "id": "cred-keyfile",
                "name": "Work Key",
                "authType": "key_file",
                "keyAlgorithm": "ssh-ed25519",
                "keyFingerprint": cred_fp,
                "keyFilePath": key_path,
                "hasPassphrase": true,
                "updatedAt": now_ms - 5000
            },
            {
                "id": "cred-deleted",
                "name": "Old Key",
                "authType": "managed_password",
                "updatedAt": now_ms - 9000,
                "deletedAt": now_ms - 1000
            }
        ],
        "servers": [
            {
                "id": "srv-1",
                "alias": "prod-api",
                "name": "  Prod\u{200B}  API  ",
                "host": "10.0.0.10",
                "port": 2222,
                "username": "deploy",
                "groups": ["prod"],
                "tier": "production",
                "note": "Primary API",
                "signIn": "credential",
                "source": "manual",
                "credentialId": "cred-keyfile",
                "hostKey": {
                    "algorithm": "ssh-ed25519",
                    "fingerprint": trusted_fp,
                    "verifiedAt": now_ms - 2000,
                    "trustSource": "user_known_hosts",
                    "trustedFile": "/home/isolated-user/.ssh/known_hosts"
                },
                "lastCheck": {
                    "status": "signin_failed",
                    "checkedAt": now_ms - 1000,
                    "errorCode": "auth_failed",
                    "authReason": "publickey_rejected",
                    "error": format!(
                        "Permission denied; password={secret_canary}\n-----BEGIN OPENSSH PRIVATE KEY-----\n{secret_canary}\n-----END OPENSSH PRIVATE KEY-----"
                    ),
                    "latencyMs": 42
                },
                "updatedAt": now_ms - 500
            },
            {
                "id": "srv-cfg-ok",
                "alias": "bastion",
                "host": "bastion.example.com",
                "port": 2222,
                "username": "ops",
                "groups": [],
                "tier": "standard",
                "note": "",
                "signIn": "ssh_config",
                "source": "ssh_config",
                "configFile": "/home/isolated-user/.ssh/config",
                "lastCheck": {
                    "status": "new_host_key",
                    "checkedAt": now_ms - 400,
                    "offeredKey": {
                        "algorithm": "ssh-ed25519",
                        "fingerprint": offered_fp,
                        "publicKeyBase64": pub_b64,
                        "hostPattern": "[bastion.example.com]:2222"
                    }
                },
                "updatedAt": now_ms - 300
            },
            {
                "id": "srv-cfg-bad",
                "alias": "tampered",
                "host": "good.example.com",
                "port": 22,
                "username": "ops",
                "groups": [],
                "tier": "standard",
                "note": "",
                "signIn": "ssh_config",
                "source": "ssh_config",
                "lastCheck": {
                    "status": "new_host_key",
                    "checkedAt": now_ms - 400,
                    "offeredKey": {
                        "algorithm": "ssh-ed25519",
                        "fingerprint": offered_fp,
                        "publicKeyBase64": pub_b64,
                        "hostPattern": "evil.example.com"
                    }
                },
                "updatedAt": now_ms - 300
            },
            {
                "id": "srv-deleted",
                "alias": "old-box",
                "host": "10.0.0.99",
                "port": 22,
                "username": "root",
                "groups": [],
                "tier": "standard",
                "note": "",
                "updatedAt": now_ms - 2000,
                "deletedAt": now_ms - 100
            }
        ]
    });
    fs::write(
        dir.path().join("ssh-servers.json"),
        serde_json::to_string_pretty(&vault).unwrap(),
    )
    .unwrap();

    // Encrypted secrets envelope with dummy opaque payload that must NEVER be decrypted.
    let encrypted_secrets = json!({
        "version": 1,
        "encrypted": true,
        "plainText": false,
        "payload": format!("opaque-not-decrypted-{secret_canary}")
    });
    fs::write(
        dir.path().join("ssh-secrets.json"),
        serde_json::to_string(&encrypted_secrets).unwrap(),
    )
    .unwrap();

    // Rotated + active audit logs with expired entry, corrupt trailing line, and sensitive fields.
    let old_ts = now_ms - 31 * 24 * 60 * 60 * 1000;
    let rotated = format!(
        "{}\n{}\n",
        json!({
            "id": "aud-expired",
            "timestamp": old_ts,
            "hostName": "secret-host",
            "sessionId": "sess-old",
            "agentName": "Codex",
            "action": "exec",
            "servers": ["prod-api"],
            "command": "cat /etc/shadow",
            "summary": "expired",
            "ok": true
        }),
        json!({
            "id": "aud-1",
            "timestamp": now_ms - 10_000,
            "hostName": "secret-host",
            "sessionId": "sess-1",
            "agentName": "Codex",
            "action": "read_file",
            "servers": ["prod-api"],
            "path": "/etc/secret.env",
            "summary": secret_canary,
            "ok": true
        })
    );
    fs::write(dir.path().join("ssh-audit.jsonl.1"), rotated).unwrap();
    let active = format!(
        "{}\n{{\"truncated\":\n",
        json!({
            "id": "aud-2",
            "timestamp": now_ms - 1_000,
            "hostName": "secret-host",
            "sessionId": "sess-2",
            "agentName": "Codex",
            "action": "grant",
            "servers": ["prod-api", "bastion"],
            "command": "uname -a",
            "exitCodes": { "prod-api": 0 },
            "ok": false
        })
    );
    fs::write(dir.path().join("ssh-audit.jsonl"), active).unwrap();

    // Read without loginDetails.
    let snap = read_snapshot_with_env(dir.path(), false, now_ms, true, 1).expect("read snapshot");
    let wire_text = serde_json::to_string(&snap).unwrap();
    assert!(!wire_text.contains(secret_canary));
    assert!(!wire_text.contains("trustedFile"));
    assert!(!wire_text.contains(".ssh/known_hosts"));
    assert!(!wire_text.contains("/home/isolated-user"));
    assert!(!wire_text.contains("cat /etc/shadow"));
    assert!(!wire_text.contains("/etc/secret.env"));
    assert!(!wire_text.contains("sess-1"));

    assert_eq!(snap["enabled"], true);
    assert_eq!(snap["encryptedSecrets"], true);
    assert_eq!(snap["plainTextSecrets"], false);

    let servers = snap["servers"].as_array().unwrap();
    assert_eq!(servers.len(), 3);
    assert_eq!(servers[0]["id"], "srv-1");
    assert_eq!(servers[0]["name"], "Prod API");
    assert_eq!(servers[0]["credentialName"], "Work Key");
    assert_eq!(servers[0]["hasHostKey"], true);
    assert_eq!(servers[0]["hostKeyAlgorithm"], "ssh-ed25519");
    assert_eq!(
        servers[0]["trustedKey"],
        json!({
            "algorithm": "ssh-ed25519",
            "fingerprint": trusted_fp,
            "source": "user_known_hosts"
        })
    );
    let last_error = servers[0]["lastError"].as_str().unwrap();
    assert!(last_error.contains("password=[REDACTED]"));
    assert!(last_error.contains("[REDACTED PRIVATE KEY]"));

    // Valid ssh_config offeredKey projects keyReview; mismatched hostPattern is dropped.
    assert_eq!(
        servers[1]["keyReview"],
        json!({
            "algorithm": "ssh-ed25519",
            "fingerprint": offered_fp,
            "expected": null
        })
    );
    assert_eq!(servers[2]["keyReview"], Value::Null);

    // Credentials without loginDetails omit keyFileName and keyFingerprint.
    let creds = snap["credentials"].as_array().unwrap();
    assert_eq!(creds.len(), 1);
    assert_eq!(creds[0]["id"], "cred-keyfile");
    assert!(creds[0].get("keyFileName").is_none());
    assert!(creds[0].get("keyFingerprint").is_none());
    assert_eq!(creds[0]["hasKeyFile"], true);
    assert_eq!(creds[0]["hasPassphrase"], true);

    // Credentials WITH loginDetails project safe basename + fingerprint only.
    let detailed =
        read_snapshot_with_env(dir.path(), true, now_ms, true, 1).expect("read detailed snapshot");
    let detailed_wire = serde_json::to_string(&detailed).unwrap();
    assert!(!detailed_wire.contains("/home/isolated-user"));
    assert_eq!(detailed["credentials"][0]["keyFileName"], "id_ed25519_work");
    assert_eq!(detailed["credentials"][0]["keyFingerprint"], cred_fp);

    // Audit projection: newest first, expired & truncated skipped, strictly minimal fields.
    let audit = snap["audit"].as_array().unwrap();
    assert_eq!(audit.len(), 2);
    assert_eq!(
        audit[0],
        json!({
            "id": "aud-2",
            "timestamp": now_ms - 1_000,
            "action": "grant",
            "servers": ["prod-api", "bastion"],
            "ok": false
        })
    );
    assert_eq!(
        audit[1],
        json!({
            "id": "aud-1",
            "timestamp": now_ms - 10_000,
            "action": "read_file",
            "servers": ["prod-api"],
            "ok": true
        })
    );

    // Encrypted secrets when OS encryption is unavailable must fail closed to operation_restricted.
    assert_eq!(
        read_snapshot_with_env(dir.path(), false, now_ms, false, 1),
        Err("operation_restricted")
    );
}

#[test]
fn plaintext_secrets_file_sets_flag_and_never_leaks_secret_values() {
    let dir = tempdir().expect("tempdir");
    let canary = "plaintext-password-canary-8811";
    fs::write(
        dir.path().join("ssh-secrets.json"),
        serde_json::to_string(&json!({
            "version": 1,
            "encrypted": false,
            "plainText": true,
            "payload": {
                "cred-1": { "password": canary }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let snap = read_snapshot_with_env(dir.path(), true, 1_750_000_000_000, true, 1).unwrap();
    assert_eq!(snap["encryptedSecrets"], true);
    assert_eq!(snap["plainTextSecrets"], true);
    assert!(!serde_json::to_string(&snap).unwrap().contains(canary));
}

#[test]
fn fails_closed_on_corrupt_newer_or_non_regular_store_files() {
    let dir = tempdir().expect("tempdir");

    // Corrupt vault JSON returns request_failed without overwriting or quarantining the file.
    let vault_path = dir.path().join("ssh-servers.json");
    fs::write(&vault_path, "{broken json").unwrap();
    assert_eq!(
        service(dir.path(), "ssh", &json!({ "action": "get" })),
        Err("request_failed")
    );
    assert_eq!(fs::read_to_string(&vault_path).unwrap(), "{broken json");

    // Newer vault schema version returns unsupported_version.
    fs::write(
        &vault_path,
        r#"{"version":2,"enabled":false,"servers":[],"credentials":[]}"#,
    )
    .unwrap();
    assert_eq!(
        service(dir.path(), "ssh", &json!({ "action": "get" })),
        Err("unsupported_version")
    );

    // Non-regular entry in place of store file returns operation_restricted.
    fs::remove_file(&vault_path).unwrap();
    fs::create_dir(&vault_path).unwrap();
    assert_eq!(
        service(dir.path(), "ssh", &json!({ "action": "get" })),
        Err("operation_restricted")
    );

    // Relative profile path is rejected.
    assert_eq!(
        service(
            Path::new("relative-profile"),
            "ssh",
            &json!({ "action": "get" })
        ),
        Err("operation_restricted")
    );
}

#[test]
fn ssh_runtime_actions_validate_and_return_precise_domain_errors_without_side_effects() {
    let dir = tempdir().expect("tempdir");

    // Unexpected fields and invalid types fail locally without side effects.
    assert_eq!(
        service(
            dir.path(),
            "ssh",
            &json!({ "action": "get", "extra": true })
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        service(
            dir.path(),
            "ssh",
            &json!({ "action": "get", "loginDetails": "yes" })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(dir.path(), "ssh", &json!({ "action": "unknownAction" })),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            "ssh",
            &json!({ "action": "setEnabled", "enabled": "yes" })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            "ssh",
            &json!({ "action": "listAgentKeys", "agentProvider": "custom" })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            "ssh",
            &json!({ "action": "answerSignIn", "askId": "ask-1", "round": 1, "answers": ["bad\nline"] })
        ),
        Err("invalid_request")
    );

    // listAgentKeys executes natively and reports unavailable cleanly for a missing custom socket.
    let missing_socket = if cfg!(windows) {
        r"\\.\pipe\kettu-nonexistent-test-agent"
    } else {
        "/tmp/kettu-nonexistent-test-agent.sock"
    };
    let agent_reply = service(
        dir.path(),
        "ssh",
        &json!({
            "action": "listAgentKeys",
            "agentProvider": "custom",
            "agentSocketPath": missing_socket
        }),
    )
    .expect("listAgentKeys handles missing agent natively");
    assert_eq!(agent_reply["state"], "unavailable");

    // Stateless runtime actions validate envelopes and return exact domain errors.
    let expected_errors = [
        (
            json!({
                "action": "probeDraft",
                "requestId": "draft-1",
                "host": "198.51.100.10",
                "port": 22,
                "username": "ops",
                "login": { "kind": "saved", "credentialId": "cred-1" }
            }),
            "operation_restricted",
        ),
        (
            json!({ "action": "probeServers", "serverIds": ["srv-1"], "signIn": true }),
            "operation_restricted",
        ),
        (
            json!({ "action": "cancelDraftProbe", "requestId": "req-1" }),
            "not_found",
        ),
        (
            json!({ "action": "claimSignIn", "askId": "ask-1" }),
            "not_found",
        ),
        (
            json!({ "action": "answerSignIn", "askId": "ask-1", "round": 1, "answers": null }),
            "not_found",
        ),
        (
            json!({ "action": "answerSignIn", "askId": "ask-1", "round": 1, "answers": ["123456"] }),
            "not_found",
        ),
        (
            json!({ "action": "revokeLease", "all": true }),
            "unsupported_op",
        ),
        (
            json!({ "action": "stopForward", "all": true }),
            "unsupported_op",
        ),
    ];
    for (req, expected) in expected_errors {
        assert_eq!(
            service(dir.path(), "ssh", &req),
            Err(expected),
            "expected {expected} for {req}"
        );
    }

    // Zero side effects in the profile directory.
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn remote_tunnels_and_hosts_enforce_generation_permissions_and_domain_errors() {
    let dir = tempdir().expect("tempdir");

    // Cold `remote` close and loadUnwatch answer cleanly without starting Node.
    assert_eq!(
        service(
            dir.path(),
            "remote",
            &json!({ "action": "close", "workspaceId": "ws-1", "generation": 1 })
        ),
        Ok(json!({ "action": "close", "closed": false }))
    );
    assert_eq!(
        service(
            dir.path(),
            "remote",
            &json!({ "action": "loadUnwatch", "workspaceId": "ws-1", "generation": 1 })
        ),
        Ok(json!({ "action": "loadUnwatch", "ok": false }))
    );

    // Generation 0 is rejected.
    assert_eq!(
        service(
            dir.path(),
            "remote",
            &json!({ "action": "open", "hostId": "host-1", "generation": 0 })
        ),
        Err("invalid_request")
    );

    // Desktop-local services cannot be invoked through remote workspace `send`.
    for forbidden in [
        "ssh", "hosts", "tunnels", "remote", "rd", "settings", "account",
    ] {
        assert_eq!(
            service(
                dir.path(),
                "remote",
                &json!({
                    "action": "send",
                    "workspaceId": "ws-1",
                    "generation": 2,
                    "request": { "v": 1, "op": "service", "service": forbidden, "id": 0, "token": 1, "data": {} }
                })
            ),
            Err("operation_restricted"),
            "remote send must block desktop-local service {forbidden}"
        );
    }

    // Allowed remote service inside cold `send` validates and returns session_closed.
    assert_eq!(
        service(
            dir.path(),
            "remote",
            &json!({
                "action": "send",
                "workspaceId": "ws-1",
                "generation": 2,
                "request": { "v": 1, "op": "service", "service": "files", "id": 0, "token": 1, "data": { "action": "list" } }
            })
        ),
        Err("session_closed")
    );

    // Remote workspace `tunnels` forbids forged hostId.
    assert_eq!(
        service(
            dir.path(),
            "remote",
            &json!({
                "action": "tunnels",
                "workspaceId": "ws-1",
                "hostId": "other-host",
                "generation": 1,
                "op": "status"
            })
        ),
        Err("unexpected_field")
    );

    // `tunnels` validates generation, confirmation, and port bounds before agent_unavailable.
    assert_eq!(
        service(
            dir.path(),
            "tunnels",
            &json!({ "action": "tunnels", "hostId": "host-1", "generation": 1, "op": "status" })
        ),
        Err("agent_unavailable")
    );
    assert_eq!(
        service(
            dir.path(),
            "tunnels",
            &json!({ "action": "tunnels", "hostId": "host-1", "generation": 1, "op": "disconnectAll", "confirmed": false })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            "tunnels",
            &json!({ "action": "tunnels", "hostId": "host-1", "generation": 1, "op": "openTunnel", "remotePort": 70000 })
        ),
        Err("invalid_request")
    );

    // `hosts` validates real `live-host-files.ts` and `live-ssh-hosts.ts` contracts.
    assert_eq!(
        service(dir.path(), "hosts", &json!({ "action": "list" })),
        Err("unsupported_op")
    );
    // Stateless hostFiles ops validate then return operation_restricted (no shown host).
    for valid_host_file_req in [
        json!({ "action": "hostFiles", "hostId": "host-1", "generation": 1, "page": 1, "op": "open" }),
        json!({ "action": "hostFiles", "hostId": "host-1", "generation": 1, "page": 1, "op": "dismiss" }),
        json!({ "action": "hostFiles", "hostId": "host-1", "generation": 1, "page": 1, "op": "inspect", "revision": 1, "index": 0 }),
        json!({ "action": "hostFiles", "hostId": "host-1", "generation": 1, "page": 1, "op": "trash", "confirmed": true, "revision": 1, "index": 0 }),
        json!({ "action": "hostFiles", "hostId": "host-1", "generation": 1, "page": 1, "op": "prepare", "confirmed": true, "name": "ok.txt", "bytes": 12 }),
        json!({ "action": "hostFiles", "hostId": "host-1", "generation": 1, "page": 1, "op": "start", "confirmed": true, "ticket": "t-1" }),
        json!({ "action": "hostFiles", "hostId": "host-1", "generation": 1, "page": 1, "op": "status", "ticket": "t-1" }),
        json!({ "action": "hostFiles", "hostId": "host-1", "generation": 1, "page": 1, "op": "release", "ticket": "t-1" }),
    ] {
        assert_eq!(
            service(dir.path(), "hosts", &valid_host_file_req),
            Err("operation_restricted"),
            "expected operation_restricted for {valid_host_file_req}"
        );
    }
    assert_eq!(
        service(
            dir.path(),
            "hosts",
            &json!({
                "action": "hostFiles",
                "hostId": "host-1",
                "generation": 1,
                "page": 1,
                "op": "prepare",
                "confirmed": false,
                "name": "ok.txt",
                "bytes": 12
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            dir.path(),
            "hosts",
            &json!({
                "action": "hostFiles",
                "hostId": "host-1",
                "generation": 1,
                "page": 1,
                "op": "prepare",
                "confirmed": true,
                "name": "../escape.txt",
                "bytes": 12
            })
        ),
        Err("invalid_path")
    );
    assert_eq!(
        service(
            dir.path(),
            "hosts",
            &json!({
                "action": "hostFiles",
                "hostId": "host-1",
                "generation": 1,
                "page": 1,
                "op": "prepare",
                "confirmed": true,
                "name": "huge.bin",
                "bytes": MAX_TRANSFER_BYTES + 1
            })
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        service(
            dir.path(),
            "hosts",
            &json!({
                "action": "setSshPolicy",
                "hostId": "host-1",
                "policy": { "kind": "idle_timeout", "minutes": 15 }
            })
        ),
        Err("unsupported_op")
    );
    assert_eq!(
        service(
            dir.path(),
            "hosts",
            &json!({
                "action": "setSshPolicy",
                "hostId": "host-1",
                "policy": { "kind": "idle_timeout", "minutes": 9999 }
            })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(
            dir.path(),
            "hosts",
            &json!({
                "action": "setSshPolicy",
                "hostId": "host-1",
                "policy": { "kind": "idle_timeout", "idleTimeoutMinutes": 15 }
            })
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        service(
            dir.path(),
            "hosts",
            &json!({ "action": "unknownSensitiveAction", "confirmed": true })
        ),
        Err("invalid_request")
    );
    assert_eq!(
        service(dir.path(), "unknown_service", &json!({ "action": "get" })),
        Err("unsupported_op")
    );
}

#[test]
fn reused_codec_and_stream_framer_enforce_exact_bounds() {
    let payload = "hello kettu remote channel ".repeat(200).into_bytes();
    let deflated = deflate_raw_bytes(&payload).unwrap();
    assert_eq!(
        inflate_raw_bytes(&deflated, payload.len()).unwrap(),
        Some(payload.clone())
    );
    assert_eq!(
        inflate_raw_bytes(&deflated, payload.len() - 1).unwrap(),
        None
    );

    // 1 MiB zero bomb fails closed as None instead of allocating past limit.
    let bomb = deflate_raw_bytes(&vec![0u8; 1024 * 1024]).unwrap();
    assert_eq!(inflate_raw_bytes(&bomb, 4096).unwrap(), None);

    assert_eq!(inflate_raw_bytes(&[], 1024), Err(CodecError::Corrupt));
    assert_eq!(
        inflate_raw_bytes(&[0x03, 0x00], MAX_CODEC_BYTES + 1),
        Err(CodecError::OutputLimitInvalid)
    );

    let mut trailing = deflated;
    trailing.extend_from_slice(&[0xde, 0xad]);
    assert_eq!(
        inflate_raw_bytes(&trailing, 16 * 1024),
        Err(CodecError::Corrupt)
    );

    // Noise length-prefixed framing round-trip and buffer limit.
    let mut framer = StreamFramer::new(DEFAULT_MAX_BUFFERED_BYTES).unwrap();
    let mut wire = Vec::new();
    wire.extend_from_slice(&encode_stream_frame(&[]).unwrap());
    wire.extend_from_slice(&encode_stream_frame(b"alpha").unwrap());
    wire.extend_from_slice(&encode_stream_frame(b"beta").unwrap());
    let mut decoded = Vec::new();
    for b in &wire {
        decoded.extend(framer.push(&[*b]).unwrap());
    }
    assert_eq!(
        decoded,
        vec![Vec::<u8>::new(), b"alpha".to_vec(), b"beta".to_vec()]
    );
    assert_eq!(
        encode_stream_frame(&vec![0u8; MAX_NOISE_MESSAGE + 1]),
        Err(FramerError::MessageTooLong)
    );

    let mut tiny = StreamFramer::new(4).unwrap();
    tiny.buffer(&[0x00, 0x08, 1, 2]).unwrap();
    assert_eq!(tiny.buffer(&[3]), Err(FramerError::BufferLimitExceeded));
}

#[test]
fn reused_transfer_and_ssh_command_primitives_enforce_invariants() {
    // ByteAssembler
    let mut asm = ByteAssembler::new(10, MAX_ASSEMBLER_BYTES).unwrap();
    assert_eq!(asm.push(b"abc").unwrap(), 3);
    assert_eq!(asm.push(b"defghij").unwrap(), 10);
    assert_eq!(asm.push(b"!"), Err(TransferError::SizeOverflow));
    assert_eq!(asm.finish().unwrap(), b"abcdefghij");
    assert_eq!(asm.finish(), Err(TransferError::Closed));

    // Filename & transfer checks
    assert_eq!(format_collision_filename("report.pdf", 0), "report.pdf");
    assert_eq!(format_collision_filename("report.pdf", 2), "report (2).pdf");
    let long = format!("{}.bin", "a".repeat(250));
    let collided = format_collision_filename(&long, 9);
    assert!(collided.len() <= 255 && collided.ends_with(" (9).bin"));

    assert_eq!(
        validate_transfer_filename("notes.txt"),
        Ok("notes.txt".into())
    );
    for bad in [
        "",
        "..",
        "a/b",
        "a\\b",
        "CON.txt",
        ".kettu-drop-1.part",
        "evil\u{202E}txt",
    ] {
        assert_eq!(validate_transfer_filename(bad), Err("invalid_path"));
    }
    assert!(is_valid_transfer_id("transfer_01-abc.ok"));
    assert!(!is_valid_transfer_id("../escape"));
    assert_eq!(check_transfer_size(&json!(1024)), Ok(1024));
    assert_eq!(
        check_transfer_size(&json!(MAX_TRANSFER_BYTES + 1)),
        Err("operation_restricted")
    );
    assert_eq!(
        sha256_hex(b"hello"),
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );

    // SSH command/arg/loopback validation & error redaction
    assert!(validate_command("ssh").is_ok());
    assert!(validate_command("ssh\n-V").is_err());
    assert!(validate_args(&["-T".into(), "--".into(), "host".into()]).is_ok());
    assert!(validate_args(&["bad\0arg".into()]).is_err());
    assert!(
        validate_env(&BTreeMap::from([("BAD=K".into(), "secret".into())]))
            .unwrap_err()
            .starts_with("EINVAL:")
    );
    assert!(is_loopback_forward_target("127.0.0.1:4242", false));
    assert!(is_loopback_forward_target("[::1]:8080", false));
    assert!(is_loopback_forward_target("localhost:22", true));
    assert!(!is_loopback_forward_target("localhost:22", false));
    assert!(!is_loopback_forward_target("10.0.0.1:22", true));

    let valid_tunnel = vec![
        "-T".into(),
        "-W".into(),
        "127.0.0.1:9001".into(),
        "--".into(),
        "user@host".into(),
    ];
    assert!(validate_ssh_forward_args(&valid_tunnel, "daemon").is_ok());
    let non_loopback = vec![
        "-T".into(),
        "-W".into(),
        "10.0.0.2:9001".into(),
        "--".into(),
        "user@host".into(),
    ];
    assert!(validate_ssh_forward_args(&non_loopback, "daemon").is_err());

    let mut tail = TailBuffer::new(5);
    tail.push("你好世界".as_bytes());
    assert_eq!(tail.to_utf8_string(), "界");

    let mut out = BoundedOutput::new(4);
    out.append(b"abcd");
    assert!(!out.truncated);
    out.append(b"e");
    assert!(out.truncated);
    assert_eq!(out.bytes, b"abcd");

    let spawn_err = format_spawn_error(&io::Error::new(io::ErrorKind::NotFound, "/secret/ssh"));
    assert!(spawn_err.starts_with("ENOENT:"));
    assert!(!spawn_err.contains("secret"));

    let redacted = sanitize_ssh_raw_error(r#"failed {"passphrase":"top-secret"} secret=abc"#);
    assert!(!redacted.contains("top-secret"));
    assert!(!redacted.contains("abc"));
}

#[test]
fn host_key_changed_review_ssh_agent_creds_and_audit_cap() {
    let dir = tempdir().expect("tempdir");
    let now_ms: i64 = 1_750_000_000_000;
    let (_, old_fp) = make_ssh_pub_blob("ssh-ed25519", &[1u8; 32]);
    let (_, new_fp) = make_ssh_pub_blob("ssh-ed25519", &[2u8; 32]);
    let pipe = if cfg!(windows) {
        r"\\.\pipe\openssh-ssh-agent"
    } else {
        "/tmp/test-agent.sock"
    };

    let vault = json!({
        "version": 1,
        "enabled": true,
        "credentials": [
            {
                "id": "cred-agent",
                "name": "Agent Key",
                "authType": "ssh_agent",
                "agentProvider": "custom",
                "agentSocketPath": pipe,
                "agentPublicKey": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA test",
                "updatedAt": now_ms - 2000
            },
            {
                "id": "cred-win-file",
                "name": "Win Key",
                "authType": "key_file",
                "keyFilePath": r"C:\Users\alice\.ssh\prod_ed25519",
                "updatedAt": now_ms - 1000
            }
        ],
        "servers": [
            {
                "id": "srv-changed",
                "alias": "changed-box",
                "host": "10.0.0.20",
                "port": 22,
                "username": "ops",
                "groups": [],
                "tier": "standard",
                "note": "",
                "signIn": "credential",
                "credentialId": "cred-agent",
                "hostKey": {
                    "algorithm": "ssh-ed25519",
                    "fingerprint": old_fp,
                    "verifiedAt": now_ms - 5000
                },
                "lastCheck": {
                    "status": "host_key_changed",
                    "checkedAt": now_ms - 100,
                    "offeredKey": {
                        "algorithm": "ssh-ed25519",
                        "fingerprint": new_fp
                    },
                    "expectedKey": {
                        "algorithm": "ssh-ed25519",
                        "fingerprint": old_fp
                    }
                },
                "updatedAt": now_ms - 100
            }
        ]
    });
    fs::write(
        dir.path().join("ssh-servers.json"),
        serde_json::to_string(&vault).unwrap(),
    )
    .unwrap();

    // Write 250 audit records and verify cap at 200 newest-first.
    let mut lines = String::new();
    for i in 0..250i64 {
        lines.push_str(
            &json!({
                "id": format!("aud-{i}"),
                "timestamp": now_ms - 1_000 + i,
                "action": "exec",
                "servers": ["changed-box"],
                "ok": true
            })
            .to_string(),
        );
        lines.push('\n');
    }
    fs::write(dir.path().join("ssh-audit.jsonl"), lines).unwrap();

    let snap = read_snapshot_with_env(dir.path(), true, now_ms, true, 1).unwrap();
    assert_eq!(
        snap["servers"][0]["keyReview"],
        json!({
            "algorithm": "ssh-ed25519",
            "fingerprint": new_fp,
            "expected": old_fp
        })
    );
    assert_eq!(snap["credentials"][0]["agentProvider"], "custom");
    assert_eq!(snap["credentials"][0]["hasAgentSocket"], true);
    assert_eq!(snap["credentials"][0]["hasAgentKeyFilter"], true);
    assert_eq!(snap["credentials"][1]["keyFileName"], "prod_ed25519");
    assert!(
        !serde_json::to_string(&snap)
            .unwrap()
            .contains(r"C:\Users\alice")
    );

    let audit = snap["audit"].as_array().unwrap();
    assert_eq!(audit.len(), 200);
    assert_eq!(audit[0]["id"], "aud-249");
    assert_eq!(audit[199]["id"], "aud-50");
}

#[test]
fn rejects_hardlinked_store_files_with_operation_restricted() {
    let dir = tempdir().expect("tempdir");
    let target = dir.path().join("outside-target.json");
    fs::write(
        &target,
        r#"{"version":1,"enabled":true,"servers":[],"credentials":[]}"#,
    )
    .unwrap();
    let vault_path = dir.path().join("ssh-servers.json");
    if fs::hard_link(&target, &vault_path).is_ok() {
        assert_eq!(
            service(dir.path(), "ssh", &json!({ "action": "get" })),
            Err("operation_restricted")
        );
    }
}

struct XorCipher {
    available: bool,
    fail_encrypt: bool,
}

impl SecretCipher for XorCipher {
    fn can_encrypt(&self) -> bool {
        self.available
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available {
            return Err("operation_restricted");
        }
        if self.fail_encrypt {
            return Err("request_failed");
        }
        Ok(plaintext.iter().map(|b| b ^ 0x5a).collect())
    }

    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available {
            return Err("operation_restricted");
        }
        Ok(ciphertext.iter().map(|b| b ^ 0x5a).collect())
    }
}

struct RecordingOpener {
    edit_ok: bool,
    events: Mutex<Vec<(String, PathBuf)>>,
}

impl RecordingOpener {
    fn new(edit_ok: bool) -> Self {
        Self {
            edit_ok,
            events: Mutex::new(Vec::new()),
        }
    }
}

impl ConfigOpener for RecordingOpener {
    fn edit(&self, path: &Path) -> bool {
        self.events
            .lock()
            .unwrap()
            .push(("edit".to_owned(), path.to_path_buf()));
        self.edit_ok
    }

    fn reveal(&self, path: &Path) -> bool {
        self.events
            .lock()
            .unwrap()
            .push(("reveal".to_owned(), path.to_path_buf()));
        true
    }
}

type RunnerFn = Box<dyn Fn(&str, &[String]) -> BufferedCommandResult + Send + Sync>;

struct MockRunner {
    calls: Mutex<Vec<(String, Vec<String>)>>,
    handler: RunnerFn,
}

impl MockRunner {
    fn new(
        handler: impl Fn(&str, &[String]) -> BufferedCommandResult + Send + Sync + 'static,
    ) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        }
    }
}

impl CommandRunner for MockRunner {
    fn run_buffered(
        &self,
        command: &str,
        args: &[String],
        _timeout_ms: u64,
        _max_stdout_bytes: usize,
        _max_stderr_bytes: usize,
    ) -> BufferedCommandResult {
        self.calls
            .lock()
            .unwrap()
            .push((command.to_owned(), args.to_vec()));
        (self.handler)(command, args)
    }
}

fn split_known_hosts_opt(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in raw.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch.is_whitespace() && !in_quotes {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn ok_cmd(stdout: &str, stderr: &str, code: i32) -> BufferedCommandResult {
    BufferedCommandResult {
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.to_owned(),
        code: Some(code),
        timed_out: false,
        truncated: false,
        spawn_error_code: None,
        spawn_error_message: None,
    }
}

fn make_openssh_ed25519_private_key(encrypted: bool, seed_byte: u8) -> (String, String) {
    let mut pub_blob = Vec::new();
    let algo = b"ssh-ed25519";
    pub_blob.extend_from_slice(&(algo.len() as u32).to_be_bytes());
    pub_blob.extend_from_slice(algo);
    pub_blob.extend_from_slice(&(32u32).to_be_bytes());
    pub_blob.extend_from_slice(&[seed_byte; 32]);
    let fp = format_host_key_fingerprint(&pub_blob);

    let cipher = if encrypted {
        b"aes256-ctr".as_slice()
    } else {
        b"none".as_slice()
    };
    let kdf = if encrypted {
        b"bcrypt".as_slice()
    } else {
        b"none".as_slice()
    };
    let kdf_opts: &[u8] = if encrypted {
        &[0, 0, 0, 4, 1, 2, 3, 4, 0, 0, 0, 16]
    } else {
        &[]
    };

    let mut priv_block = Vec::new();
    priv_block.extend_from_slice(&0x1234_5678u32.to_be_bytes());
    priv_block.extend_from_slice(&0x1234_5678u32.to_be_bytes());
    priv_block.extend_from_slice(&(algo.len() as u32).to_be_bytes());
    priv_block.extend_from_slice(algo);
    priv_block.extend_from_slice(&(32u32).to_be_bytes());
    priv_block.extend_from_slice(&[seed_byte; 32]);
    priv_block.extend_from_slice(&(64u32).to_be_bytes());
    priv_block.extend_from_slice(&[seed_byte; 64]);
    priv_block.extend_from_slice(&0u32.to_be_bytes()); // empty comment
    let mut pad = 1u8;
    while priv_block.len() % 8 != 0 {
        priv_block.push(pad);
        pad += 1;
    }

    let mut body = Vec::new();
    body.extend_from_slice(b"openssh-key-v1\0");
    for slice in [cipher, kdf, kdf_opts] {
        body.extend_from_slice(&(slice.len() as u32).to_be_bytes());
        body.extend_from_slice(slice);
    }
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&(pub_blob.len() as u32).to_be_bytes());
    body.extend_from_slice(&pub_blob);
    body.extend_from_slice(&(priv_block.len() as u32).to_be_bytes());
    body.extend_from_slice(&priv_block);

    let encoded = STANDARD.encode(&body);
    let pem = format!(
        "-----BEGIN OPENSSH PRIVATE KEY-----\n{encoded}\n-----END OPENSSH PRIVATE KEY-----\n"
    );
    (pem, fp)
}

#[test]
fn native_mutations_revisions_config_import_csv_and_credentials_end_to_end() {
    const CANARY: &str = "ssh-secret-canary-4419";
    let root = tempdir().expect("root tempdir");
    let profile = root.path().join("profile");
    fs::create_dir(&profile).unwrap();
    let fake_home = root.path().join("fake-home");
    let fake_ssh = fake_home.join(".ssh");
    fs::create_dir_all(&fake_ssh).unwrap();
    let fake_config = fake_ssh.join("config");
    fs::write(
        &fake_config,
        "Host prod-api\n  HostName 10.0.0.10\n  User deploy\nHost github.com\n  User git\n",
    )
    .unwrap();

    let (unenc_pem, unenc_fp) = make_openssh_ed25519_private_key(false, 9);
    let (enc_pem, _) = make_openssh_ed25519_private_key(true, 10);
    let key_file = fake_ssh.join("id_ed25519");
    fs::write(&key_file, &unenc_pem).unwrap();

    let cipher = XorCipher {
        available: true,
        fail_encrypt: false,
    };
    let opener_edit = RecordingOpener::new(true);
    let opener_reveal = RecordingOpener::new(false);
    let runner = MockRunner::new(|_cmd, args| {
        if args.iter().any(|a| a == "-G") {
            let alias = args.last().map(String::as_str).unwrap_or("");
            if alias == "prod-api" {
                return ok_cmd(
                    "hostname 10.0.0.10\nuser deploy\nport 2222\nproxyjump bastion\n",
                    "",
                    0,
                );
            }
            if alias == "github.com" {
                return ok_cmd("hostname github.com\nuser git\nport 22\n", "", 0);
            }
        }
        ok_cmd("", "unknown", 255)
    });

    let cfg_env = SshConfigEnv {
        home: fake_home.clone(),
        config_file: fake_config.clone(),
        windows: cfg!(windows),
    };
    let now = 1_750_000_000_000i64;
    let runtime = SshRuntime {
        cipher: &cipher,
        config_env: Some(cfg_env.clone()),
        runner: &runner,
        opener: &opener_edit,
        now_ms: now,
    };

    let mut ssh = Ssh::new();
    let mut rev = 5u64;

    // 1. setEnabled enforces expectedRevision and increments revision.
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "setEnabled", "enabled": true, "expectedRevision": 999 }),
            rev,
            &runtime,
        ),
        Err("conflict")
    );
    let (enabled_snap, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "setEnabled", "enabled": true, "expectedRevision": rev }),
            rev,
            &runtime,
        )
        .unwrap();
    assert_eq!(next_rev, 6);
    assert_eq!(enabled_snap["revision"], 6);
    assert_eq!(enabled_snap["enabled"], true);
    rev = next_rev;

    // 2. discoverConfig + importConfig + openConfig (edit + reveal fallback + NUL rejection).
    let (discovered, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "discoverConfig" }),
            rev,
            &runtime,
        )
        .unwrap();
    assert_eq!(next_rev, rev);
    assert_eq!(discovered["candidates"].as_array().unwrap().len(), 2);
    assert!(ssh.has_active_import_batch_at(rev, now));
    assert!(
        !serde_json::to_string(&discovered)
            .unwrap()
            .contains(&fake_config.to_string_lossy().to_string())
    );
    let imp_token = discovered["importToken"].as_str().unwrap().to_owned();

    // Duplicate aliases and illegal group fail validation without consuming batch.
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "importConfig",
                "importToken": imp_token,
                "aliases": ["prod-api", "prod-api"],
                "tier": "production",
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        ),
        Err("invalid_request")
    );
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "importConfig",
                "importToken": imp_token,
                "aliases": ["prod-api"],
                "tier": "production",
                "group": "illegal group",
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        ),
        Err("invalid_request")
    );

    let (after_import, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "importConfig",
                "importToken": imp_token,
                "aliases": ["prod-api"],
                "tier": "production",
                "group": "Prod",
                "confirmed": true,
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    assert_eq!(next_rev, rev + 1);
    rev = next_rev;
    assert!(!ssh.has_active_import_batch_at(rev, now));
    assert_eq!(after_import["importedCount"], 1);
    assert_eq!(after_import["servers"][0]["alias"], "prod-api");
    assert_eq!(after_import["servers"][0]["groups"], json!(["Prod"]));
    let imported_id = after_import["servers"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // openConfig: edit works, reveal fallback works, NUL byte rejected.
    let (open_res, open_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "openConfig", "serverId": imported_id, "expectedRevision": rev }),
            rev,
            &runtime,
        )
        .unwrap();
    assert_eq!(open_rev, rev);
    assert_eq!(open_res, json!({ "result": "opened" }));

    let runtime_reveal = SshRuntime {
        cipher: &cipher,
        config_env: Some(cfg_env.clone()),
        runner: &runner,
        opener: &opener_reveal,
        now_ms: now,
    };
    let (reveal_res, _) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "openConfig", "serverId": imported_id, "expectedRevision": rev }),
            rev,
            &runtime_reveal,
        )
        .unwrap();
    assert_eq!(reveal_res, json!({ "result": "revealed" }));
    assert_eq!(opener_reveal.events.lock().unwrap().len(), 2);

    let orig_cfg = fs::read(&fake_config).unwrap();
    let mut with_nul = orig_cfg.clone();
    with_nul.push(0);
    fs::write(&fake_config, &with_nul).unwrap();
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "openConfig", "serverId": imported_id, "expectedRevision": rev }),
            rev,
            &runtime,
        ),
        Err("operation_restricted")
    );
    fs::write(&fake_config, &orig_cfg).unwrap();

    // Imported ssh_config server forbids host edit, allows metadata annotation.
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertServer",
                "id": imported_id,
                "alias": "prod-api",
                "host": "evil.example",
                "port": 2222,
                "username": "deploy",
                "tier": "production",
                "signIn": "ssh_config",
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        ),
        Err("operation_restricted")
    );
    let (annotated, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertServer",
                "id": imported_id,
                "alias": "prod-api",
                "name": "Production Edge",
                "host": "10.0.0.10",
                "port": 2222,
                "username": "deploy",
                "tier": "production",
                "note": "Annotated",
                "signIn": "ssh_config",
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    assert_eq!(annotated["servers"][0]["name"], "Production Edge");
    assert_eq!(annotated["servers"][0]["note"], "Annotated");
    assert_eq!(annotated["servers"][0]["groups"], json!(["Prod"]));

    // 3. Credentials: inspectKeyFile, listKeyFiles, managed_password, unencrypted managed_key,
    // corrupt encrypted managed_key -> invalid_request before any write, valid encrypted key
    // succeeds natively, and key_file + passphrase retain/clear.
    let (listed_files, _) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "listKeyFiles" }),
            rev,
            &runtime,
        )
        .unwrap();
    assert_eq!(listed_files["files"].as_array().unwrap().len(), 1);
    assert_eq!(listed_files["files"][0]["displayPath"], "~/.ssh/id_ed25519");

    let (inspected, _) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "inspectKeyFile",
                "keyFilePath": key_file.to_string_lossy(),
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    assert_eq!(
        inspected,
        json!({ "format": "openssh", "encrypted": false, "algorithm": "ssh-ed25519" })
    );

    // Undecryptable/corrupt OpenSSH managed_key fails with invalid_request BEFORE any mutation.
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertCredential",
                "name": "Encrypted Key",
                "authType": "managed_key",
                "privateKey": enc_pem,
                "passphrase": CANARY,
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        ),
        Err("invalid_request")
    );

    // Valid encrypted PKCS#8 managed_key rejects wrong passphrase and succeeds natively with the right one.
    let real_enc_key = russh::keys::PrivateKey::from(
        russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&[29u8; 32]),
    );
    let mut enc_pkcs8_bytes = Vec::new();
    russh::keys::encode_pkcs8_pem_encrypted(
        &real_enc_key,
        CANARY.as_bytes(),
        2048,
        &mut enc_pkcs8_bytes,
    )
    .expect("encode encrypted key");
    let real_enc_pem = String::from_utf8(enc_pkcs8_bytes).unwrap();
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertCredential",
                "name": "Encrypted Key",
                "authType": "managed_key",
                "privateKey": real_enc_pem,
                "passphrase": "wrong-passphrase",
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        ),
        Err("invalid_request")
    );
    let (with_enc_key, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertCredential",
                "name": "Encrypted Key",
                "authType": "managed_key",
                "privateKey": real_enc_pem,
                "passphrase": CANARY,
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    let enc_cred_id = with_enc_key["credentialId"].as_str().unwrap().to_owned();
    assert!(
        !serde_json::to_string(&with_enc_key)
            .unwrap()
            .contains(CANARY)
    );
    let (_, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "deleteCredential",
                "credentialId": enc_cred_id,
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;

    let (with_pass, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertCredential",
                "name": "Lab Pass",
                "authType": "managed_password",
                "password": CANARY,
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    let pass_cred_id = with_pass["credentialId"].as_str().unwrap().to_owned();
    assert!(!serde_json::to_string(&with_pass).unwrap().contains(CANARY));
    let raw_secrets = fs::read_to_string(profile.join("ssh-secrets.json")).unwrap();
    assert!(!raw_secrets.contains(CANARY));
    assert_eq!(
        serde_json::from_str::<Value>(&raw_secrets).unwrap()["encrypted"],
        true
    );

    let (with_key, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertCredential",
                "name": "Plain Ed25519",
                "authType": "managed_key",
                "privateKey": unenc_pem,
                "passphrase": CANARY,
                "expectedRevision": rev,
                "loginDetails": true
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    let key_cred_id = with_key["credentialId"].as_str().unwrap().to_owned();
    let key_row = with_key["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == key_cred_id)
        .unwrap();
    assert_eq!(key_row["keyAlgorithm"], "ssh-ed25519");
    assert_eq!(key_row["keyFingerprint"], unenc_fp);
    assert_eq!(key_row["hasPassphrase"], true);

    // Clear passphrase on existing managed_key without re-uploading privateKey.
    let (cleared_key, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertCredential",
                "id": key_cred_id,
                "name": "Plain Ed25519",
                "authType": "managed_key",
                "clearPassphrase": true,
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    assert_eq!(
        cleared_key["credentials"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == key_cred_id)
            .unwrap()["hasPassphrase"],
        false
    );

    // 4. Add manual server with jumpServerId + inlineLogin rollback test + bulkUpdateServers + deleteServers.
    let creds_before_conflict = cleared_key["credentials"].as_array().unwrap().len();
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertServer",
                "alias": "prod-api",
                "host": "203.0.113.99",
                "port": 22,
                "username": "ops",
                "tier": "standard",
                "signIn": "credential",
                "inlineLogin": {
                    "mode": "create",
                    "name": "Should Not Persist",
                    "authType": "managed_password",
                    "password": CANARY
                },
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        ),
        Err("conflict")
    );
    let (after_conflict_snap, _) = ssh
        .service_with_runtime(&profile, "ssh", &json!({ "action": "get" }), rev, &runtime)
        .unwrap();
    assert_eq!(
        after_conflict_snap["credentials"].as_array().unwrap().len(),
        creds_before_conflict
    );

    let (_, trust_fp) = make_ssh_pub_blob("ssh-ed25519", &[5u8; 32]);
    let (inline_created, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertServer",
                "name": "Osaka App",
                "host": "203.0.113.60",
                "port": 22,
                "username": "deploy",
                "tier": "standard",
                "group": "Lab",
                "jumpServerId": imported_id,
                "signIn": "credential",
                "trustKey": { "algorithm": "ssh-ed25519", "fingerprint": trust_fp },
                "inlineLogin": {
                    "mode": "create",
                    "name": "Osaka Pass",
                    "authType": "managed_password",
                    "password": CANARY
                },
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    let osaka_id = inline_created["serverId"].as_str().unwrap().to_owned();
    let osaka_cred_id = inline_created["credentialId"].as_str().unwrap().to_owned();
    let osaka_srv = inline_created["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == osaka_id)
        .unwrap();
    assert_eq!(osaka_srv["name"], "Osaka App");
    assert_eq!(osaka_srv["groups"], json!(["Lab"]));
    assert_eq!(osaka_srv["hasHostKey"], true);
    assert_eq!(osaka_srv["jumpServerId"], imported_id);
    assert!(
        !serde_json::to_string(&inline_created)
            .unwrap()
            .contains(CANARY)
    );

    // Deleting an in-use credential is refused without mutating the vault.
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "deleteCredential", "credentialId": osaka_cred_id, "expectedRevision": rev }),
            rev,
            &runtime,
        ),
        Err("request_failed")
    );

    // Bind a replica to the same password, then update inline -> returns both affectedServerIds.
    let (replica_snap, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertServer",
                "name": "Osaka Replica",
                "host": "203.0.113.61",
                "port": 22,
                "username": "deploy",
                "tier": "standard",
                "signIn": "credential",
                "credentialId": osaka_cred_id,
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    let replica_id = replica_snap["serverId"].as_str().unwrap().to_owned();

    let (shared_updated, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "upsertServer",
                "id": osaka_id,
                "alias": osaka_srv["alias"],
                "name": "Osaka App",
                "host": "203.0.113.60",
                "port": 22,
                "username": "deploy",
                "tier": "standard",
                "signIn": "credential",
                "credentialId": osaka_cred_id,
                "inlineLogin": {
                    "mode": "update",
                    "id": osaka_cred_id,
                    "name": "Osaka Pass",
                    "authType": "managed_password",
                    "password": format!("rotated-{CANARY}")
                },
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    let affected = shared_updated["affectedServerIds"].as_array().unwrap();
    assert!(affected.contains(&json!(osaka_id)));
    assert!(affected.contains(&json!(replica_id)));

    // bulkUpdateServers adds group + updates tier.
    let (bulked, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "bulkUpdateServers",
                "ids": [osaka_id, replica_id],
                "patch": { "tier": "production", "addGroup": "Edge" },
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    let updated_osaka = bulked["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == osaka_id)
        .unwrap();
    assert_eq!(updated_osaka["tier"], "production");
    assert_eq!(updated_osaka["groups"], json!(["Lab", "Edge"]));

    // 5. previewCsv + importCsv with inlineLogin, typed errors never leak secrets.
    let (csv_prev, _) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "previewCsv",
                "text": format!(
                    "# comment\nworker, alex@batch.example:2020, Team|Lab, prod\nprod-api, sam@dup.example\nbad, sam:{CANARY}@bad.example\n"
                )
            }),
            rev,
            &runtime,
        )
        .unwrap();
    assert_eq!(csv_prev["ready"], 1);
    assert_eq!(csv_prev["skipped"], 1);
    assert_eq!(csv_prev["errors"], json!([{ "line": 4, "code": "user" }]));
    assert!(!serde_json::to_string(&csv_prev).unwrap().contains(CANARY));
    let csv_token = csv_prev["importToken"].as_str().unwrap().to_owned();

    let (csv_imported, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "importCsv",
                "importToken": csv_token,
                "inlineLogin": {
                    "mode": "create",
                    "name": "Batch Agent",
                    "authType": "ssh_agent",
                    "agentProvider": "system"
                },
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    assert_eq!(csv_imported["importedCount"], 1);
    assert!(csv_imported["credentialId"].is_string());
    // Reusing consumed token returns conflict.
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "importCsv",
                "importToken": csv_token,
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        ),
        Err("conflict")
    );

    // Deleting both Osaka servers orphans their shared password credential and removes its secret.
    let (after_del, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "deleteServers",
                "serverIds": [osaka_id, replica_id],
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    rev = next_rev;
    assert!(
        !after_del["credentials"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == osaka_cred_id)
    );
    let loaded_secrets = SshSecretsStore::load(&profile, &cipher).unwrap();
    assert!(!loaded_secrets.has(&osaka_cred_id));
    assert!(loaded_secrets.has(&pass_cred_id));

    // Delete unused password credential cleans up its secret too.
    let (after_cred_del, next_rev) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "deleteCredential",
                "credentialId": pass_cred_id,
                "expectedRevision": rev
            }),
            rev,
            &runtime,
        )
        .unwrap();
    assert_eq!(next_rev, rev + 1);
    assert!(
        !after_cred_del["credentials"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == pass_cred_id)
    );
    assert!(
        !SshSecretsStore::load(&profile, &cipher)
            .unwrap()
            .has(&pass_cred_id)
    );
}

#[test]
fn credential_probe_requires_vault_pin_before_using_the_selected_agent() {
    let root = tempdir().unwrap();
    let profile = root.path();
    let mut material = 32u32.to_be_bytes().to_vec();
    material.extend_from_slice(&[33u8; 32]);
    let (public, fingerprint) = make_ssh_pub_blob("ssh-ed25519", &material);
    let vault = profile.join("ssh-servers.json");
    let mut doc = json!({
        "version":1,"enabled":true,"configSignInMigrated":true,
        "credentials":[{"id":"cred","name":"Agent","authType":"ssh_agent","agentProvider":"system",
            "agentPublicKey":format!("ssh-ed25519 {public}"),"updatedAt":10}],
        "servers":[{"id":"chosen","alias":"box","host":"example.test","port":2222,"username":"ops",
            "groups":[],"tier":"standard","note":"","signIn":"credential","source":"manual",
            "updatedAt":10,"credentialId":"cred"}]
    });
    fs::write(&vault, doc.to_string()).unwrap();
    let offered = public.clone();
    let key_path = profile.join("selected_id");
    let expected_key_path = key_path.clone();
    let runner = MockRunner::new(move |cmd, args| {
        assert_eq!(cmd, "ssh");
        assert!(!args.iter().any(|a| a.contains("PRIVATE KEY")));
        assert_eq!(&args[..2], ["-F", "none"]);
        assert!(args.iter().any(|a| a == "BatchMode=yes"));
        assert!(args.iter().any(|a| a == "GlobalKnownHostsFile=none"));
        assert!(!args.iter().any(|a| a.contains(&offered)));
        let kh = args
            .iter()
            .find_map(|a| a.strip_prefix("UserKnownHostsFile="))
            .unwrap();
        let files = split_known_hosts_opt(kh);
        assert_eq!(files.len(), 1);
        if args.iter().any(|a| a == "PreferredAuthentications=none") {
            assert!(args.iter().any(|a| a == "IdentityAgent=none"));
            assert!(args.iter().any(|a| a == "PubkeyAuthentication=no"));
            assert!(!args.iter().any(|a| a == "-i"));
            fs::write(
                &files[0],
                format!("[example.test]:2222 ssh-ed25519 {offered}\n"),
            )
            .unwrap();
            return ok_cmd("", "Permission denied (publickey).", 255);
        }
        assert!(args.iter().any(|a| a == "StrictHostKeyChecking=yes"));
        assert!(args.iter().any(|a| a == "IdentitiesOnly=yes"));
        assert!(
            args.iter()
                .any(|a| a == "PreferredAuthentications=publickey")
        );
        assert!(fs::read_to_string(&files[0]).unwrap().contains(&offered));
        let i = args.iter().position(|a| a == "-i").unwrap();
        if args.iter().any(|a| a == "IdentityAgent=none") {
            assert_eq!(std::path::Path::new(&args[i + 1]), expected_key_path);
        } else {
            assert_eq!(
                fs::read_to_string(&args[i + 1]).unwrap(),
                format!("ssh-ed25519 {offered}")
            );
        }
        ok_cmd("__KETTU_OS__=Linux|Ubuntu\n", "", 0)
    });
    let runtime = SshRuntime {
        cipher: &XorCipher {
            available: true,
            fail_encrypt: false,
        },
        config_env: Some(SshConfigEnv {
            home: profile.into(),
            config_file: profile.join("unused"),
            windows: cfg!(windows),
        }),
        runner: &runner,
        opener: &RecordingOpener::new(true),
        now_ms: 2000,
    };
    let mut ssh = Ssh::new();
    let request = json!({"action":"probeServers","serverIds":["chosen"]});
    let (seen, rev) = ssh
        .service_with_runtime(profile, "ssh", &request, 1, &runtime)
        .unwrap();
    assert_eq!(seen["results"][0]["status"], "new_fingerprint");
    assert_eq!(runner.calls.lock().unwrap().len(), 1);
    let trust = json!({
        "action":"trustKey","serverId":"chosen","algorithm":"ssh-ed25519","fingerprint":fingerprint,
        "expected":null,"expectedRevision":rev
    });
    let (_, rev) = ssh
        .service_with_runtime(profile, "ssh", &trust, rev, &runtime)
        .unwrap();
    let (checked, rev) = ssh
        .service_with_runtime(profile, "ssh", &request, rev, &runtime)
        .unwrap();
    assert_eq!(checked["results"][0]["status"], "verified");
    assert_eq!(checked["results"][0]["remoteOs"], "linux");
    assert!(!checked["results"][0].to_string().contains(&public));
    assert_eq!(runner.calls.lock().unwrap().len(), 3);
    doc["servers"][0]["hostKey"] = json!({"algorithm":"ssh-ed25519","fingerprint":make_ssh_pub_blob("ssh-ed25519",&[24;32]).1,"trustSource":"vault"});
    fs::write(&vault, doc.to_string()).unwrap();
    let (changed, rev) = ssh
        .service_with_runtime(profile, "ssh", &request, rev, &runtime)
        .unwrap();
    assert_eq!(changed["results"][0]["status"], "mismatch");
    assert_eq!(runner.calls.lock().unwrap().len(), 4);
    for denied in [
        json!({"jumpServerId":"other"}),
        json!({"syncCredentialIssue":"source_conflict"}),
        json!({"signIn":false}),
    ] {
        let mut bad = doc.clone();
        bad["servers"][0]
            .as_object_mut()
            .unwrap()
            .extend(denied.as_object().unwrap().clone());
        fs::write(&vault, bad.to_string()).unwrap();
        assert_eq!(
            ssh.service_with_runtime(profile, "ssh", &request, rev, &runtime),
            Err("operation_restricted")
        );
    }
    assert_eq!(runner.calls.lock().unwrap().len(), 4);
    let (key, key_fp) = make_openssh_ed25519_private_key(false, 35);
    fs::write(&key_path, &key).unwrap();
    doc["servers"][0]["hostKey"]["fingerprint"] = json!(fingerprint);
    doc["credentials"][0] = json!({"id":"cred","name":"Local","authType":"key_file",
        "keyFilePath":key_path,"keyFingerprint":key_fp,"updatedAt":11});
    fs::write(&vault, doc.to_string()).unwrap();
    let (checked, rev) = ssh
        .service_with_runtime(profile, "ssh", &request, rev, &runtime)
        .unwrap();
    assert_eq!(checked["results"][0]["status"], "verified");
    assert!(!checked.to_string().contains("PRIVATE KEY"));
    assert_eq!(runner.calls.lock().unwrap().len(), 6);
    for (rejected, expected_err) in [
        (
            make_openssh_ed25519_private_key(true, 35).0,
            "operation_restricted",
        ),
        (make_openssh_ed25519_private_key(false, 36).0, "conflict"),
    ] {
        fs::write(&key_path, rejected).unwrap();
        assert_eq!(
            ssh.service_with_runtime(profile, "ssh", &request, rev, &runtime),
            Err(expected_err)
        );
    }
    assert_eq!(runner.calls.lock().unwrap().len(), 6);
    fs::write(&key_path, &key).unwrap();
    let vault_path = vault.clone();
    let revoked = MockRunner::new(move |_, args| {
        assert!(args.iter().any(|a| a == "PreferredAuthentications=none"));
        let mut live: Value = serde_json::from_slice(&fs::read(&vault_path).unwrap()).unwrap();
        live["credentials"] = json!([]);
        fs::write(&vault_path, live.to_string()).unwrap();
        ok_cmd("", "Permission denied (publickey).", 255)
    });
    let runtime = SshRuntime {
        runner: &revoked,
        ..runtime
    };
    assert_eq!(
        ssh.service_with_runtime(profile, "ssh", &request, rev, &runtime),
        Err("conflict")
    );
    assert_eq!(revoked.calls.lock().unwrap().len(), 1);
    let live: Value = serde_json::from_slice(&fs::read(&vault).unwrap()).unwrap();
    assert_eq!(live["credentials"], json!([]));
    assert_eq!(fs::read_dir(profile.join("ssh-rt")).unwrap().count(), 0);
}

#[test]
fn probe_servers_runs_real_ssh_config_flow_and_delegates_credential_servers() {
    let root = tempdir().expect("root tempdir");
    let profile = root.path().join("profile");
    fs::create_dir(&profile).unwrap();
    let fake_home = root.path().join("home");
    let fake_ssh = fake_home.join(".ssh");
    fs::create_dir_all(&fake_ssh).unwrap();
    let fake_config = fake_ssh.join("config");
    fs::write(
        &fake_config,
        "Host edge\n  HostName 10.20.30.40\n  User ops\n",
    )
    .unwrap();

    let (pub_b64, offered_fp) = make_ssh_pub_blob("ssh-ed25519", &[33u8; 32]);
    let vault = json!({
        "version": 1,
        "enabled": true,
        "configSignInMigrated": true,
        "credentials": [],
        "servers": [
            {
                "id": "srv-cfg",
                "alias": "edge",
                "host": "10.20.30.40",
                "port": 2222,
                "username": "ops",
                "groups": [],
                "tier": "standard",
                "note": "",
                "signIn": "ssh_config",
                "source": "ssh_config",
                "updatedAt": 1000
            },
            {
                "id": "srv-cred",
                "alias": "manual-box",
                "host": "10.20.30.41",
                "port": 22,
                "username": "ops",
                "groups": [],
                "tier": "standard",
                "note": "",
                "signIn": "credential",
                "source": "manual",
                "updatedAt": 1000
            }
        ]
    });
    fs::write(
        profile.join("ssh-servers.json"),
        serde_json::to_string_pretty(&vault).unwrap(),
    )
    .unwrap();

    let cipher = XorCipher {
        available: true,
        fail_encrypt: false,
    };
    let opener = RecordingOpener::new(true);
    let pub_b64_clone = pub_b64.clone();
    let runner = MockRunner::new(move |_cmd, args| {
        if args.iter().any(|a| a == "-G") {
            return ok_cmd("hostname 10.20.30.40\nuser ops\nport 2222\n", "", 0);
        }
        // Capture pass: write host key to the ephemeral cap-* file.
        if args.iter().any(|a| a == "StrictHostKeyChecking=accept-new") {
            if let Some(opt) = args.iter().find(|a| a.starts_with("UserKnownHostsFile=")) {
                let paths = split_known_hosts_opt(opt.trim_start_matches("UserKnownHostsFile="));
                if let Some(first_path) = paths.first() {
                    fs::write(
                        first_path,
                        format!("[10.20.30.40]:2222 ssh-ed25519 {pub_b64_clone}\n"),
                    )
                    .unwrap();
                }
            }
            return ok_cmd("", "Permission denied (publickey).", 255);
        }
        // Strict probe pass: check whether kettu ssh-known-hosts already trusts the key.
        let kh_opt = args
            .iter()
            .find(|a| a.starts_with("UserKnownHostsFile="))
            .cloned()
            .unwrap_or_default();
        let has_trusted = split_known_hosts_opt(kh_opt.trim_start_matches("UserKnownHostsFile="))
            .into_iter()
            .any(|p| {
                fs::read_to_string(p)
                    .map(|t| t.contains(&pub_b64_clone))
                    .unwrap_or(false)
            });
        if has_trusted {
            ok_cmd("__KETTU_OS__=Linux|Ubuntu 24.04.1 LTS\n", "", 0)
        } else {
            ok_cmd("", "Host key verification failed.\n", 255)
        }
    });

    let runtime = SshRuntime {
        cipher: &cipher,
        config_env: Some(SshConfigEnv {
            home: fake_home,
            config_file: fake_config,
            windows: cfg!(windows),
        }),
        runner: &runner,
        opener: &opener,
        now_ms: 1_750_000_000_000,
    };

    let mut ssh = Ssh::new();

    // Credential-mode server without a credentialId fails preflight BEFORE running any command.
    assert_eq!(
        ssh.service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "probeServers", "serverIds": ["srv-cfg", "srv-cred"] }),
            1,
            &runtime,
        ),
        Err("operation_restricted")
    );
    assert_eq!(runner.calls.lock().unwrap().len(), 0);

    // First probe of ssh_config server discovers untrusted host key and cleans up ephemeral capture file.
    let (probed1, rev2) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "probeServers", "serverIds": ["srv-cfg"] }),
            1,
            &runtime,
        )
        .unwrap();
    assert_eq!(rev2, 2);
    assert_eq!(probed1["results"][0]["status"], "new_fingerprint");
    assert_eq!(probed1["results"][0]["fingerprint"], offered_fp);
    assert_eq!(
        probed1["servers"][0]["keyReview"],
        json!({
            "algorithm": "ssh-ed25519",
            "fingerprint": offered_fp,
            "expected": null
        })
    );
    // Ephemeral capture files inside ssh-rt must be removed on drop.
    let rt_entries: Vec<_> = fs::read_dir(profile.join("ssh-rt"))
        .unwrap()
        .flatten()
        .collect();
    assert!(rt_entries.is_empty());

    // Trust key writes `<profile>/ssh-known-hosts`, never leaking key payload in reply.
    let (trusted, rev3) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({
                "action": "trustKey",
                "serverId": "srv-cfg",
                "algorithm": "ssh-ed25519",
                "fingerprint": offered_fp,
                "expected": null,
                "expectedRevision": rev2
            }),
            rev2,
            &runtime,
        )
        .unwrap();
    assert_eq!(rev3, 3);
    assert_eq!(trusted["servers"][0]["keyReview"], Value::Null);
    assert_eq!(
        trusted["servers"][0]["trustedKey"],
        json!({
            "algorithm": "ssh-ed25519",
            "fingerprint": offered_fp,
            "source": "kettu_known_hosts"
        })
    );
    assert!(!serde_json::to_string(&trusted).unwrap().contains(&pub_b64));
    let kh_text = fs::read_to_string(profile.join("ssh-known-hosts")).unwrap();
    assert_eq!(
        kh_text.trim(),
        format!("[10.20.30.40]:2222 ssh-ed25519 {pub_b64}")
    );

    // Second probe now verifies against ssh-known-hosts and detects Linux OS label.
    let (probed2, rev4) = ssh
        .service_with_runtime(
            &profile,
            "ssh",
            &json!({ "action": "probeServers", "serverIds": ["srv-cfg"] }),
            rev3,
            &runtime,
        )
        .unwrap();
    assert_eq!(rev4, 4);
    assert_eq!(probed2["results"][0]["status"], "verified");
    assert_eq!(probed2["results"][0]["remoteOs"], "linux");
    assert_eq!(probed2["results"][0]["remoteOsLabel"], "Ubuntu 24.04");
    assert_eq!(probed2["servers"][0]["checkStatus"], "ready");
    assert_eq!(probed2["servers"][0]["remoteOsLabel"], "Ubuntu 24.04");
}

#[test]
fn refuses_plaintext_secrets_when_os_encryption_unavailable() {
    let dir = tempdir().expect("tempdir");
    let cipher = XorCipher {
        available: false,
        fail_encrypt: false,
    };
    let opener = RecordingOpener::new(true);
    let runner = MockRunner::new(|_, _| ok_cmd("", "", 255));
    let runtime = SshRuntime {
        cipher: &cipher,
        config_env: None,
        runner: &runner,
        opener: &opener,
        now_ms: 1_750_000_000_000,
    };

    let mut ssh = Ssh::new();
    assert_eq!(
        ssh.service_with_runtime(
            dir.path(),
            "ssh",
            &json!({
                "action": "upsertCredential",
                "name": "Blocked Pass",
                "authType": "managed_password",
                "password": "canary-no-plaintext",
                "expectedRevision": 1
            }),
            1,
            &runtime,
        ),
        Err("operation_restricted")
    );
    assert!(!dir.path().join("ssh-secrets.json").exists());

    // ssh_agent credential does not require OS secret encryption.
    let (snap, rev) = ssh
        .service_with_runtime(
            dir.path(),
            "ssh",
            &json!({
                "action": "upsertCredential",
                "name": "System Agent",
                "authType": "ssh_agent",
                "expectedRevision": 1
            }),
            1,
            &runtime,
        )
        .unwrap();
    assert_eq!(rev, 2);
    assert_eq!(snap["encryptedSecrets"], false);
    assert_eq!(snap["credentials"].as_array().unwrap().len(), 1);
}

#[test]
fn known_hosts_matches_hmac_sha1_hashed_wildcards_and_negations() {
    // RFC 2202 test case 1: key = 0x0b * 20, data = "Hi There"
    let digest = hmac_sha1(&[0x0bu8; 20], b"Hi There");
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "b617318655057264e28bc0b6fb378c8ef146be00");

    // OpenSSH |1|<salt>|<hash> line matching `[prod.example]:2222`.
    let salt = b"0123456789abcdef0123";
    let mac = hmac_sha1(salt, b"[prod.example]:2222");
    let hashed = format!("|1|{}|{}", STANDARD.encode(salt), STANDARD.encode(mac));
    assert!(match_known_hosts_pattern(&hashed, "[prod.example]:2222"));
    assert!(!match_known_hosts_pattern(&hashed, "[other.example]:2222"));
    assert!(match_known_hosts_pattern(
        "*.example,!bad.example",
        "good.example"
    ));
    assert!(!match_known_hosts_pattern(
        "*.example,!bad.example",
        "bad.example"
    ));

    let (b64, fp) = make_ssh_pub_blob("ssh-ed25519", &[99u8; 32]);
    let parsed = parse_known_hosts_text(&format!("{hashed} ssh-ed25519 {b64}\n"), "kh");
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].fingerprint, fp);
}

#[test]
fn ssh_handle_tracks_resume_revision_and_system_dpapi_round_trip() {
    let dir = tempdir().expect("tempdir");
    let mut ssh = Ssh::new();
    let mut resume_rev: Option<u64> = None;

    let initial = ssh
        .handle(
            dir.path(),
            "ssh",
            &json!({ "action": "get" }),
            &mut resume_rev,
        )
        .unwrap();
    assert_eq!(initial["revision"], 1);
    assert_eq!(resume_rev, None);

    let toggled = ssh
        .handle(
            dir.path(),
            "ssh",
            &json!({ "action": "setEnabled", "enabled": true, "expectedRevision": 1 }),
            &mut resume_rev,
        )
        .unwrap();
    assert_eq!(toggled["revision"], 2);
    assert_eq!(resume_rev, Some(2));

    let agent_fp = format!("SHA256:{}", STANDARD_NO_PAD.encode([7u8; 32]));
    let cred = ssh
        .handle(
            dir.path(),
            "ssh",
            &json!({
                "action": "upsertCredential",
                "name": "Agent Filter",
                "authType": "ssh_agent",
                "agentProvider": "system",
                "agentPublicKey": agent_fp,
                "expectedRevision": 2
            }),
            &mut resume_rev,
        )
        .unwrap();
    assert_eq!(cred["revision"], 3);
    assert_eq!(resume_rev, Some(3));

    #[cfg(windows)]
    {
        const DPAPI_CANARY: &str = "windows-dpapi-secret-canary-7731";
        let pw_res = ssh
            .handle(
                dir.path(),
                "ssh",
                &json!({
                    "action": "upsertCredential",
                    "name": "Win DPAPI Pass",
                    "authType": "managed_password",
                    "password": DPAPI_CANARY,
                    "expectedRevision": 3
                }),
                &mut resume_rev,
            )
            .unwrap();
        assert_eq!(pw_res["revision"], 4);
        assert_eq!(resume_rev, Some(4));
        assert!(
            !serde_json::to_string(&pw_res)
                .unwrap()
                .contains(DPAPI_CANARY)
        );
        let disk = fs::read_to_string(dir.path().join("ssh-secrets.json")).unwrap();
        assert!(!disk.contains(DPAPI_CANARY));
        let parsed: Value = serde_json::from_str(&disk).unwrap();
        assert_eq!(parsed["encrypted"], true);
        assert_eq!(parsed["plainText"], false);

        let cid = pw_res["credentialId"].as_str().unwrap();
        let store = SshSecretsStore::load(dir.path(), &super::secrets::SystemCipher).unwrap();
        assert_eq!(
            store.get(cid).and_then(|s| s.password.as_deref()),
            Some(DPAPI_CANARY)
        );
    }
}
