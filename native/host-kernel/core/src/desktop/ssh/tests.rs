use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tempfile::tempdir;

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
            Err("needs_host")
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

    // Encrypted secrets when OS encryption is unavailable must fail closed to needs_host.
    assert_eq!(
        read_snapshot_with_env(dir.path(), false, now_ms, false, 1),
        Err("needs_host")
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

    // Corrupt vault JSON returns needs_host without overwriting or quarantining the file.
    let vault_path = dir.path().join("ssh-servers.json");
    fs::write(&vault_path, "{broken json").unwrap();
    assert_eq!(
        service(dir.path(), "ssh", &json!({ "action": "get" })),
        Err("needs_host")
    );
    assert_eq!(fs::read_to_string(&vault_path).unwrap(), "{broken json");

    // Newer vault schema version returns needs_host.
    fs::write(
        &vault_path,
        r#"{"version":2,"enabled":false,"servers":[],"credentials":[]}"#,
    )
    .unwrap();
    assert_eq!(
        service(dir.path(), "ssh", &json!({ "action": "get" })),
        Err("needs_host")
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
fn ssh_mutating_and_live_actions_validate_then_return_needs_host_without_side_effects() {
    let dir = tempdir().expect("tempdir");

    // Unexpected fields and invalid types fail locally without waking Node.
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

    // Every valid mutating, key-reading, config-reading, probing, or runtime action returns needs_host.
    let host_required = [
        json!({ "action": "setEnabled", "enabled": true, "expectedRevision": 1 }),
        json!({ "action": "discoverConfig" }),
        json!({ "action": "openConfig", "serverId": "srv-1", "expectedRevision": 1 }),
        json!({ "action": "listKeyFiles" }),
        json!({ "action": "listAgentKeys", "agentProvider": "system" }),
        json!({ "action": "inspectKeyFile", "keyFilePath": "/tmp/id_ed25519" }),
        json!({ "action": "probeServers", "serverIds": ["srv-1"], "signIn": false }),
        json!({ "action": "cancelDraftProbe", "requestId": "req-1" }),
        json!({ "action": "claimSignIn", "askId": "ask-1" }),
        json!({ "action": "answerSignIn", "askId": "ask-1", "round": 1, "answers": null }),
        json!({ "action": "revokeLease", "all": true }),
        json!({ "action": "stopForward", "all": true }),
        json!({ "action": "deleteServer", "serverId": "srv-1", "expectedRevision": 1 }),
        json!({ "action": "deleteCredential", "credentialId": "cred-1", "expectedRevision": 1 }),
        json!({ "action": "upsertCredential", "name": "Key", "authType": "managed_password" }),
    ];
    for req in host_required {
        assert_eq!(
            service(dir.path(), "ssh", &req),
            Err("needs_host"),
            "expected needs_host for {req}"
        );
    }

    // Zero side effects in the profile directory.
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn remote_tunnels_and_hosts_enforce_generation_permissions_and_needs_host() {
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

    // Allowed remote service inside `send` validates and delegates to Node.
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
        Err("needs_host")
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

    // `tunnels` validates generation, confirmation, and port bounds before needs_host.
    assert_eq!(
        service(
            dir.path(),
            "tunnels",
            &json!({ "action": "tunnels", "hostId": "host-1", "generation": 1, "op": "status" })
        ),
        Err("needs_host")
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

    // `hosts` validates real `live-host-files.ts` and `live-ssh-hosts.ts` contracts before needs_host.
    assert_eq!(
        service(dir.path(), "hosts", &json!({ "action": "list" })),
        Err("needs_host")
    );
    // Real hostFiles ops delegate cleanly to Node instead of false rejections.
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
            Err("needs_host"),
            "expected needs_host for {valid_host_file_req}"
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
        Err("needs_host")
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
        Err("needs_host")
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
