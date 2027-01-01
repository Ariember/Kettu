use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const SESSION_ACTIVE: &str = "sess-user-active-01";
const SESSION_OTHER_VISIBLE: &str = "sess-user-other-02";
const SESSION_HIDDEN_BOT: &str = "sess-bot-hidden-99";
const SERVER_ID_1: &str = "srv-internal-uuid-01";
const SERVER_ID_2: &str = "srv-internal-uuid-02";
const SECRET_SSH_KEY: &str =
    "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjE=\n-----END OPENSSH PRIVATE KEY-----";
const SECRET_PREVIEW_URL: &str = "http://127.0.0.1:41234/?token=preview-canary-991";

fn assert_no_secrets(value: &Value) {
    let serialized = serde_json::to_string(value).unwrap();
    for forbidden in [
        SECRET_SSH_KEY,
        SECRET_PREVIEW_URL,
        SESSION_ACTIVE,
        SESSION_OTHER_VISIBLE,
        SESSION_HIDDEN_BOT,
        SERVER_ID_1,
        SERVER_ID_2,
        "privateKey",
        "sshConfig",
        "deviceToken",
        "approvedByDevice",
        "previewUrl",
        "serverIds",
        "serverId",
        "sessionId",
        "rawLog",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "Projected payload must never contain sensitive marker: {forbidden}"
        );
    }
}

#[test]
fn forget_device_preserves_grants_beyond_the_projection_limit() {
    let ids: Vec<_> = (0..MAX_DEVICES + 2)
        .map(|n| format!("android:emulator-{}", 5554 + 2 * n))
        .collect();
    let refs: Vec<_> = ids.iter().map(String::as_str).collect();
    let (dir, resume) = setup_profile_and_resume(&refs);
    State::default()
        .handle_at(
            dir.path(),
            &resume,
            0,
            &json!({"action":"forgetDevice", "deviceId":ids[0]}),
            123,
        )
        .unwrap();
    assert_eq!(store::read_allowed_devices(dir.path()).unwrap(), ids[1..]);
}

#[test]
fn forget_device_notifies_revocation_even_if_snapshot_fails() {
    let (dir, resume) = setup_profile_and_resume(&["android:emulator-5554"]);
    let mut state = State {
        revision: MAX_SAFE,
        ..State::default()
    };
    let mut revoked = false;
    let result = state.handle_at_with_hook(
        dir.path(),
        &resume,
        0,
        &json!({"action":"forgetDevice", "deviceId":"android:emulator-5554"}),
        123,
        |session, id| revoked = session.is_none() && id == "android:emulator-5554",
    );
    assert_eq!(result, Err("conflict"));
    assert!(revoked);
    assert!(store::read_allowed_devices(dir.path()).unwrap().is_empty());
}

fn setup_profile_and_resume(devices: &[&str]) -> (tempfile::TempDir, Resume) {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(
        state_dir.join("device-access.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "allowed": devices,
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        state_dir.join("sessions.json"),
        serde_json::to_vec_pretty(&json!({
            "version": 1,
            "sessions": [
                {
                    "id": SESSION_ACTIVE,
                    "agentId": "codex",
                    "acpSessionId": "acp-1",
                    "projectPath": "/repo-a",
                    "title": "Deploy API\nservice",
                    "createdAt": 1000,
                    "updatedAt": 2000,
                    "lastViewedAt": 2000,
                    "parentId": null,
                    "origin": "user",
                    "description": null,
                    "branch": null,
                    "archivedAt": null
                },
                {
                    "id": SESSION_OTHER_VISIBLE,
                    "agentId": "claude-code",
                    "acpSessionId": "acp-2",
                    "projectPath": "/repo-b",
                    "title": "Inspect staging",
                    "createdAt": 1000,
                    "updatedAt": 2000,
                    "lastViewedAt": 2000,
                    "parentId": null,
                    "origin": "user",
                    "description": null,
                    "branch": null,
                    "archivedAt": null
                },
                {
                    "id": SESSION_HIDDEN_BOT,
                    "agentId": "codex",
                    "acpSessionId": "acp-3",
                    "projectPath": "/repo-a",
                    "title": "Bot Secret Work",
                    "createdAt": 1000,
                    "updatedAt": 2000,
                    "lastViewedAt": 2000,
                    "parentId": null,
                    "origin": "bot_work",
                    "botWorkVisibility": "bot_private",
                    "description": null,
                    "branch": null,
                    "archivedAt": null
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut resume = Resume::new(None);
    resume.sessions = vec![
        (SESSION_ACTIVE.to_owned(), "h1".to_owned()),
        (SESSION_OTHER_VISIBLE.to_owned(), "h2".to_owned()),
    ];
    resume.rows.insert(
        "0".to_owned(),
        json!({"op": "open", "session": SESSION_ACTIVE, "epoch": 1}),
    );
    resume.rows.insert(
        "1".to_owned(),
        json!({"op": "open", "session": SESSION_OTHER_VISIBLE, "epoch": 1}),
    );
    (dir, resume)
}

fn sample_lease(
    id: &str,
    session_id: &str,
    alias: &str,
    tier: &str,
    level: &str,
    expires_at: Option<i64>,
    on_revoke: Option<Arc<dyn Fn() + Send + Sync>>,
) -> StoredSshLease {
    StoredSshLease {
        id: id.to_owned(),
        session_id: session_id.to_owned(),
        agent_name: "Codex".to_owned(),
        server_ids: vec![SERVER_ID_1.to_owned()],
        server_aliases: vec![alias.to_owned()],
        group_label: Some("production".to_owned()),
        tier: tier.to_owned(),
        level: level.to_owned(),
        created_at: 1_700_000_000_000,
        expires_at,
        on_revoke,
    }
}

fn sample_forward(
    id: &str,
    session_id: &str,
    alias: &str,
    remote_host: &str,
    remote_port: u16,
    local_port: u16,
    on_stop: Option<Arc<dyn Fn() + Send + Sync>>,
) -> StoredSshForward {
    StoredSshForward {
        id: id.to_owned(),
        session_id: session_id.to_owned(),
        server_alias: alias.to_owned(),
        remote_host: remote_host.to_owned(),
        remote_port,
        local_host: "127.0.0.1".to_owned(),
        local_port,
        created_at: 1_700_000_050_000,
        on_stop,
    }
}

#[test]
fn rejects_unknown_actions_extra_fields_wildcards_and_bad_revisions() {
    let (dir, resume) = setup_profile_and_resume(&["ios-sim:00008110-AAA1"]);
    let mut state = State::default();
    let now = 1_700_000_100_000;

    for (bad, expected) in [
        (json!(null), "invalid_request"),
        (json!([]), "invalid_request"),
        (json!({}), "invalid_request"),
        (json!({"action": "enableRemote"}), "invalid_request"),
        (json!({"action": "pairDevice"}), "invalid_request"),
        (json!({"action": "revokeAll"}), "invalid_request"),
        (json!({"action": "stopAll"}), "invalid_request"),
        (
            json!({"action": "list", "sessionId": SESSION_ACTIVE}),
            "unexpected_field",
        ),
        (
            json!({"action": "refresh", "all": true}),
            "unexpected_field",
        ),
        (
            json!({"action": "revokeDevice", "deviceId": "ios-sim:00008110-AAA1", "confirmed": true}),
            "unexpected_field",
        ),
        (
            json!({"action": "forgetDevice", "deviceId": "ios-sim:00008110-AAA1", "all": true}),
            "unexpected_field",
        ),
        (
            json!({"action": "forgetDevice", "deviceId": "*"}),
            "invalid_request",
        ),
        (
            json!({"action": "forgetDevice", "deviceId": "unknown:abc"}),
            "invalid_request",
        ),
        (
            json!({"action": "forgetDevice", "deviceId": "ios-sim:00008110-AAA1", "expectedRevision": 0}),
            "invalid_request",
        ),
        (
            json!({"action": "forgetDevice", "deviceId": "ios-sim:00008110-AAA1", "expectedRevision": null}),
            "invalid_request",
        ),
        (
            json!({"action": "revokeLease", "leaseId": "lease-1", "all": true}),
            "unexpected_field",
        ),
        (
            json!({"action": "revokeLease", "leaseId": "*"}),
            "invalid_request",
        ),
        (
            json!({"action": "revokeLease", "leaseId": "all"}),
            "invalid_request",
        ),
        (
            json!({"action": "revokeLease", "leaseId": "lease 1"}),
            "invalid_request",
        ),
        (
            json!({"action": "stopForward", "forwardId": "ALL"}),
            "invalid_request",
        ),
        (
            json!({"action": "stopForward", "forwardId": "fwd-1", "sessionId": SESSION_ACTIVE}),
            "unexpected_field",
        ),
        (
            json!({"action": "stopForward", "forwardId": "fwd-1", "expectedRevision": 0}),
            "invalid_request",
        ),
    ] {
        assert_eq!(
            state.handle_at(dir.path(), &resume, 0, &bad, now),
            Err(expected),
            "payload: {bad}"
        );
    }
    assert_eq!(state.revision, 0);
}

#[test]
fn list_scopes_visible_sessions_strips_secrets_and_deserializes_to_gpui_snapshot() {
    let (dir, resume) =
        setup_profile_and_resume(&["ios-sim:00008110-AAA1", "android:emulator-5554"]);
    let mut state = State::default();
    let now = 1_700_000_100_000;
    state.leases.push(sample_lease(
        "lease-visible-1",
        SESSION_ACTIVE,
        "prod-api-1",
        "production",
        "exec",
        Some(1_700_001_800_000),
        None,
    ));
    state.leases.push(sample_lease(
        "lease-visible-2",
        SESSION_OTHER_VISIBLE,
        "staging-db",
        "standard",
        "read",
        None,
        None,
    ));
    state.leases.push(sample_lease(
        "lease-hidden-bot",
        SESSION_HIDDEN_BOT,
        "secret-bot-node",
        "production",
        "exec",
        None,
        None,
    ));
    state.leases.push(sample_lease(
        "lease-expired",
        SESSION_ACTIVE,
        "old-node",
        "standard",
        "read",
        Some(1_700_000_050_000),
        None,
    ));
    state.forwards.push(sample_forward(
        "fwd-visible-1",
        SESSION_ACTIVE,
        "prod-api-1",
        "127.0.0.1",
        8080,
        41234,
        None,
    ));
    state.forwards.push(sample_forward(
        "fwd-hidden-bot",
        SESSION_HIDDEN_BOT,
        "secret-bot-node",
        "localhost",
        5432,
        45432,
        None,
    ));

    let raw = state
        .handle_at(dir.path(), &resume, 0, &json!({"action": "list"}), now)
        .unwrap();
    assert_no_secrets(&raw);

    let snap: crate::access_live::Snapshot = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(snap.revision, 1);
    assert!(snap.active_session_bound);
    assert_eq!(
        snap.active_session_title.as_deref(),
        Some("Deploy API service")
    );
    assert!(!snap.remote_pairing_supported);
    assert_eq!(snap.devices.count(), Some(2));
    assert_eq!(snap.leases.count(), Some(2));
    assert_eq!(snap.forwards.count(), Some(1));
    assert_eq!(raw["leases"]["items"][0]["id"], "lease-visible-1");
    assert_eq!(raw["leases"]["items"][0]["isCurrentSession"], true);
    assert_eq!(raw["leases"]["items"][1]["id"], "lease-visible-2");
    assert_eq!(raw["leases"]["items"][1]["isCurrentSession"], false);
    assert_eq!(raw["forwards"]["items"][0]["id"], "fwd-visible-1");
    assert_eq!(raw["forwards"]["items"][0]["localPort"], 41234);

    // Hidden bot leases/forwards cannot be revoked or stopped.
    assert_eq!(
        state.handle_at(
            dir.path(),
            &resume,
            0,
            &json!({"action": "revokeLease", "leaseId": "lease-hidden-bot", "expectedRevision": 1}),
            now,
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        state.handle_at(
            dir.path(),
            &resume,
            0,
            &json!({"action": "stopForward", "forwardId": "fwd-hidden-bot", "expectedRevision": 1}),
            now,
        ),
        Err("operation_restricted")
    );
}

#[test]
fn real_forget_revoke_and_stop_mutations_persist_and_enforce_revisions() {
    let (dir, resume) =
        setup_profile_and_resume(&["ios-sim:00008110-AAA1", "android:emulator-5554"]);
    let mut state = State::default();
    let now = 1_700_000_100_000;
    let lease_revoked = Arc::new(AtomicUsize::new(0));
    let lease_revoked_hook = lease_revoked.clone();
    let forward_stopped = Arc::new(AtomicUsize::new(0));
    let forward_stopped_hook = forward_stopped.clone();

    state.leases.push(sample_lease(
        "lease-visible-1",
        SESSION_ACTIVE,
        "prod-api-1",
        "production",
        "exec",
        None,
        Some(Arc::new(move || {
            lease_revoked_hook.fetch_add(1, Ordering::SeqCst);
        })),
    ));
    state.forwards.push(sample_forward(
        "fwd-visible-1",
        SESSION_ACTIVE,
        "prod-api-1",
        "127.0.0.1",
        8080,
        41234,
        Some(Arc::new(move || {
            forward_stopped_hook.fetch_add(1, Ordering::SeqCst);
        })),
    ));

    let first = state
        .handle_at(dir.path(), &resume, 0, &json!({"action": "list"}), now)
        .unwrap();
    assert_eq!(first["revision"], 1);

    // Draft / unbound row 5 cannot revokeDevice, but can refresh and forgetDevice.
    let draft = state
        .handle_at(dir.path(), &resume, 5, &json!({"action": "refresh"}), now)
        .unwrap();
    assert_eq!(draft["revision"], 2);
    assert_eq!(draft["activeSessionBound"], false);
    assert_eq!(draft["activeSessionTitle"], Value::Null);
    assert_eq!(
        state.handle_at(
            dir.path(),
            &resume,
            5,
            &json!({"action": "revokeDevice", "deviceId": "ios-sim:00008110-AAA1", "expectedRevision": 2}),
            now,
        ),
        Err("session_not_started")
    );

    // Stale expectedRevision is rejected before mutation.
    assert_eq!(
        state.handle_at(
            dir.path(),
            &resume,
            0,
            &json!({"action": "revokeLease", "leaseId": "lease-visible-1", "expectedRevision": 1}),
            now,
        ),
        Err("conflict")
    );
    assert_eq!(lease_revoked.load(Ordering::SeqCst), 0);

    // Real revokeDevice on bound row 0 succeeds and preserves always-allowed disk list.
    let after_revoke_dev = state
        .handle_at(
            dir.path(),
            &resume,
            0,
            &json!({"action": "revokeDevice", "deviceId": "ios-sim:00008110-AAA1", "expectedRevision": 2}),
            now,
        )
        .unwrap();
    assert_eq!(after_revoke_dev["revision"], 3);
    assert_eq!(
        after_revoke_dev["devices"]["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(state.revoked_device_grants.contains(&(
        SESSION_ACTIVE.to_owned(),
        "ios-sim:00008110-AAA1".to_owned(),
    )));

    // Real revokeLease invokes callback and removes only that lease.
    let after_lease = state
        .handle_at(
            dir.path(),
            &resume,
            0,
            &json!({"action": "revokeLease", "leaseId": "lease-visible-1", "expectedRevision": 3}),
            now,
        )
        .unwrap();
    assert_eq!(after_lease["revision"], 4);
    assert_eq!(lease_revoked.load(Ordering::SeqCst), 1);
    assert_eq!(after_lease["leases"]["items"], json!([]));

    // Real stopForward invokes callback and removes only that forward.
    let after_fwd = state
        .handle_at(
            dir.path(),
            &resume,
            0,
            &json!({"action": "stopForward", "forwardId": "fwd-visible-1", "expectedRevision": 4}),
            now,
        )
        .unwrap();
    assert_eq!(after_fwd["revision"], 5);
    assert_eq!(forward_stopped.load(Ordering::SeqCst), 1);
    assert_eq!(after_fwd["forwards"]["items"], json!([]));

    // Real forgetDevice on draft row 5 persists removal to disk and verifies read-back.
    let after_forget = state
        .handle_at(
            dir.path(),
            &resume,
            5,
            &json!({"action": "forgetDevice", "deviceId": "ios-sim:00008110-AAA1", "expectedRevision": 5}),
            now,
        )
        .unwrap();
    assert_eq!(after_forget["revision"], 6);
    assert_eq!(
        after_forget["devices"],
        json!({
            "status": "ok",
            "items": [{"id": "android:emulator-5554", "platform": "android", "label": "emulator-5554"}]
        })
    );
    let persisted: Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("state/device-access.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        persisted,
        json!({"version": 1, "allowed": ["android:emulator-5554"]})
    );

    // Non-existent target -> not_found; concurrently vanished cached target -> conflict.
    assert_eq!(
        state.handle_at(
            dir.path(),
            &resume,
            5,
            &json!({"action": "forgetDevice", "deviceId": "ios:unknown-999", "expectedRevision": 6}),
            now,
        ),
        Err("not_found")
    );
    std::fs::write(
        dir.path().join("state/device-access.json"),
        serde_json::to_vec(&json!({"version": 1, "allowed": []})).unwrap(),
    )
    .unwrap();
    assert_eq!(
        state.handle_at(
            dir.path(),
            &resume,
            5,
            &json!({"action": "forgetDevice", "deviceId": "android:emulator-5554", "expectedRevision": 6}),
            now,
        ),
        Err("conflict")
    );
}

#[test]
fn malformed_sensitive_or_corrupt_data_fails_closed_without_faking_empty() {
    let (dir, resume) = setup_profile_and_resume(&["ios-sim:00008110-AAA1"]);
    let mut state = State::default();
    let now = 1_700_000_100_000;

    // Sensitive marker in lease alias and non-loopback forward host fail closed per section.
    state.leases.push(sample_lease(
        "lease-bad-1",
        SESSION_ACTIVE,
        SECRET_SSH_KEY,
        "standard",
        "read",
        None,
        None,
    ));
    state.forwards.push(sample_forward(
        "fwd-bad-1",
        SESSION_ACTIVE,
        "prod-api-1",
        "10.0.0.5",
        8080,
        41234,
        None,
    ));
    let snap = state
        .handle_at(dir.path(), &resume, 0, &json!({"action": "refresh"}), now)
        .unwrap();
    assert_no_secrets(&snap);
    assert_eq!(snap["devices"]["status"], "ok");
    assert_eq!(
        snap["leases"],
        json!({"status": "error", "error": "request_failed"})
    );
    assert_eq!(
        snap["forwards"],
        json!({"status": "error", "error": "request_failed"})
    );

    // Corrupt device-access.json fails closed across all sections -> rejects cleanly.
    std::fs::write(dir.path().join("state/device-access.json"), b"{corrupt").unwrap();
    assert_eq!(
        state.handle_at(dir.path(), &resume, 0, &json!({"action": "refresh"}), now),
        Err("request_failed")
    );
}

#[test]
fn push_updates_deduplicate_and_ignore_hidden_session_changes() {
    let (dir, resume) = setup_profile_and_resume(&[]);
    let mut state = State::default();
    let now = 1_700_000_100_000;
    let (tx, rx) = bounded(8);

    let initial = state
        .handle_at(dir.path(), &resume, 0, &json!({"action": "list"}), now)
        .unwrap();
    assert_eq!(initial["revision"], 1);

    // Adding a hidden bot lease produces no visible change and emits no push frame.
    state.leases.push(sample_lease(
        "lease-hidden",
        SESSION_HIDDEN_BOT,
        "hidden-node",
        "standard",
        "read",
        None,
        None,
    ));
    assert!(
        !state
            .push_ssh_update(dir.path(), &resume, &tx, now)
            .unwrap()
    );
    assert!(rx.try_recv().is_err());

    // Adding a visible forward emits one sanitized push frame on token=0.
    state.forwards.push(sample_forward(
        "fwd-push-1",
        SESSION_ACTIVE,
        "dev-box",
        "localhost",
        3000,
        43000,
        None,
    ));
    assert!(
        state
            .push_ssh_update(dir.path(), &resume, &tx, now)
            .unwrap()
    );
    let Update::Service(frame) = rx.try_recv().unwrap().unwrap().update else {
        panic!("expected access service push frame");
    };
    let (token, payload) = frame.service_reply();
    assert_eq!(token, 0);
    let data = payload.unwrap();
    assert_no_secrets(&data);
    assert_eq!(data["revision"], 2);
    assert_eq!(data["forwards"]["items"][0]["id"], "fwd-push-1");
    assert_eq!(data["forwards"]["items"][0]["isCurrentSession"], true);

    // Identical state emits no duplicate noise.
    assert!(
        !state
            .push_ssh_update(dir.path(), &resume, &tx, now)
            .unwrap()
    );
    assert!(rx.try_recv().is_err());

    // Closed service blocks requests and push emissions.
    state.closed = true;
    assert!(
        !state
            .push_ssh_update(dir.path(), &resume, &tx, now)
            .unwrap()
    );
    assert_eq!(
        state.handle_at(dir.path(), &resume, 0, &json!({"action": "list"}), now),
        Err("operation_restricted")
    );
}

#[test]
fn readonly_bot_work_session_cannot_revoke_device_even_if_present_in_resume() {
    let (dir, mut resume) = setup_profile_and_resume(&["ios-sim:00008110-AAA1"]);
    resume
        .sessions
        .push((SESSION_HIDDEN_BOT.to_owned(), "h3".to_owned()));
    resume.rows.insert(
        "2".to_owned(),
        json!({"op": "open", "session": SESSION_HIDDEN_BOT, "epoch": 1}),
    );
    let mut state = State::default();
    assert_eq!(
        state.handle_at(
            dir.path(),
            &resume,
            2,
            &json!({"action": "revokeDevice", "deviceId": "ios-sim:00008110-AAA1"}),
            1_700_000_100_000,
        ),
        Err("operation_restricted")
    );
}

#[test]
fn empty_profile_returns_ok_empty_sections_and_expired_lease_reports_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let mut resume = Resume::new(None);
    resume.sessions = vec![(SESSION_ACTIVE.to_owned(), "h1".to_owned())];
    let mut state = State::default();
    let t0 = 1_700_000_100_000;
    let t_exp = 1_700_000_200_000;

    let empty = state
        .handle_at(dir.path(), &resume, 0, &json!({"action": "list"}), t0)
        .unwrap();
    assert_eq!(empty["devices"], json!({"status": "ok", "items": []}));
    assert_eq!(empty["leases"], json!({"status": "ok", "items": []}));
    assert_eq!(empty["forwards"], json!({"status": "ok", "items": []}));

    state.leases.push(sample_lease(
        "lease-expiring",
        SESSION_ACTIVE,
        "prod-api-1",
        "standard",
        "read",
        Some(t_exp),
        None,
    ));
    let active = state
        .handle_at(dir.path(), &resume, 0, &json!({"action": "refresh"}), t0)
        .unwrap();
    assert_eq!(active["leases"]["items"].as_array().unwrap().len(), 1);

    // Once the lease expires after snapshot, revoking it returns conflict rather than not_found.
    assert_eq!(
        state.handle_at(
            dir.path(),
            &resume,
            0,
            &json!({"action": "revokeLease", "leaseId": "lease-expiring", "expectedRevision": active["revision"]}),
            t_exp,
        ),
        Err("conflict")
    );
}

#[test]
fn sensitive_markers_and_device_id_validation_cover_edge_cases() {
    assert!(has_sensitive_marker(SECRET_SSH_KEY));
    assert!(has_sensitive_marker("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5"));
    assert!(has_sensitive_marker("ecdsa-sha2-nistp256 AAAAE2"));
    assert!(has_sensitive_marker(SECRET_PREVIEW_URL));
    assert!(has_sensitive_marker("ssh://root@internal"));
    assert!(!has_sensitive_marker("prod-api-1"));
    assert!(!has_sensitive_marker("staging_db.eu-west"));

    assert_eq!(
        parse_device_platform("ios-sim:00008110-AAA1"),
        Some(("ios-sim", "00008110-AAA1"))
    );
    assert_eq!(parse_device_platform("ios:abc"), Some(("ios", "abc")));
    assert_eq!(
        parse_device_platform("android:emulator-5554"),
        Some(("android", "emulator-5554"))
    );
    assert_eq!(
        parse_device_platform("avd:Pixel_7@34"),
        Some(("avd", "Pixel_7@34"))
    );
    assert_eq!(parse_device_platform("ios:"), None);
    assert_eq!(parse_device_platform("other:abc"), None);
    assert_eq!(parse_device_platform("android:bad/path"), None);
    let oversized = format!("android:{}", "a".repeat(250));
    assert_eq!(parse_device_platform(&oversized), None);
}

#[test]
fn revoke_and_forget_device_stop_active_android_leases_across_tools_and_ui() {
    use std::sync::atomic::AtomicBool;

    let (dir, resume) =
        setup_profile_and_resume(&["android:emulator-5554", "android:emulator-5556"]);
    let downloads = tempfile::tempdir().unwrap();
    let devices_state = devices::State::with_test_android_devices(
        downloads.path().to_owned(),
        &["emulator-5554", "emulator-5556"],
    );
    let tool_state = tools::State::default();
    let mut access_state = State::default();
    let (tx, rx) = bounded(64);
    let now = 1_700_000_100_000;

    devices_state.sync_test_sessions(
        dir.path(),
        &[
            (SESSION_ACTIVE, "Deploy API service", "running"),
            (SESSION_OTHER_VISIBLE, "Inspect staging", "running"),
        ],
        &[(0, SESSION_ACTIVE), (1, SESSION_OTHER_VISIBLE)],
        &tx,
    );
    let _ = devices_state
        .watch_list_for_test(0, SESSION_ACTIVE, &tx)
        .unwrap();
    let _ = devices_state
        .watch_list_for_test(1, SESSION_OTHER_VISIBLE, &tx)
        .unwrap();

    // Claim emulator-5554 on SESSION_ACTIVE and emulator-5556 on SESSION_OTHER_VISIBLE
    // across both UI DeviceManager and MCP tools::State.
    let mgr_cancel_1 = Arc::new(AtomicBool::new(false));
    let mgr_cancel_2 = Arc::new(AtomicBool::new(false));
    let ctrl_1 = devices_state
        .owner_with_flag_for_test(
            SESSION_ACTIVE,
            "Codex",
            "android:emulator-5554",
            mgr_cancel_1.clone(),
            &tx,
        )
        .unwrap();
    ctrl_1.begin_action(true).unwrap();
    ctrl_1.claim_lease().unwrap();
    let ctrl_2 = devices_state
        .owner_with_flag_for_test(
            SESSION_OTHER_VISIBLE,
            "Codex",
            "android:emulator-5556",
            mgr_cancel_2.clone(),
            &tx,
        )
        .unwrap();
    ctrl_2.begin_action(true).unwrap();
    ctrl_2.claim_lease().unwrap();

    tool_state.claim_device_for_test(0, SESSION_ACTIVE, "emulator-5554", Some("com.example.one"));
    tool_state.claim_device_for_test(
        1,
        SESSION_OTHER_VISIBLE,
        "emulator-5556",
        Some("com.example.two"),
    );
    let tool_cancel_1 = Arc::new(AtomicBool::new(false));
    let tool_cancel_2 = Arc::new(AtomicBool::new(false));
    let _guard_1 = tool_state.track_device_cancel_for_test(
        "emulator-5554",
        0,
        Some(SESSION_ACTIVE),
        tool_cancel_1.clone(),
    );
    let _guard_2 = tool_state.track_device_cancel_for_test(
        "emulator-5556",
        1,
        Some(SESSION_OTHER_VISIBLE),
        tool_cancel_2.clone(),
    );

    let listed = access_state
        .handle_at(dir.path(), &resume, 0, &json!({"action": "list"}), now)
        .unwrap();
    let rev1 = listed["revision"].as_u64().unwrap();
    while rx.try_recv().is_ok() {}

    let stop_leases = |session: Option<&str>, device_id: &str| {
        let revoked_ids =
            devices_state.revoke_device_leases_for_test(dir.path(), session, device_id, &tx);
        for raw_id in revoked_ids {
            if let Some(serial) = raw_id.strip_prefix("android:") {
                tool_state.revoke_device_lease(session, serial);
            }
        }
    };

    // Stale revision fails before invoking the revocation hook.
    assert_eq!(
        access_state.handle_at_with_hook(
            dir.path(),
            &resume,
            0,
            &json!({"action": "revokeDevice", "deviceId": "android:emulator-5554", "expectedRevision": 99}),
            now,
            stop_leases,
        ),
        Err("conflict")
    );
    assert!(!mgr_cancel_1.load(Ordering::Acquire));
    assert!(!tool_cancel_1.load(Ordering::Acquire));
    assert!(tool_state.has_device_lease("emulator-5554", Some(SESSION_ACTIVE)));

    // Session-scoped revokeDevice stops emulator-5554 across UI & tools without touching emulator-5556.
    let after_revoke = access_state
        .handle_at_with_hook(
            dir.path(),
            &resume,
            0,
            &json!({"action": "revokeDevice", "deviceId": "android:emulator-5554", "expectedRevision": rev1}),
            now,
            stop_leases,
        )
        .unwrap();
    let rev2 = after_revoke["revision"].as_u64().unwrap();
    assert!(mgr_cancel_1.load(Ordering::Acquire));
    assert!(tool_cancel_1.load(Ordering::Acquire));
    assert_eq!(
        devices_state.lease_holder_for_test("android:emulator-5554"),
        None
    );
    assert!(devices_state.is_idle_for_test("android:emulator-5554"));
    assert!(!tool_state.has_device_lease("emulator-5554", None));
    assert!(!mgr_cancel_2.load(Ordering::Acquire));
    assert!(!tool_cancel_2.load(Ordering::Acquire));
    assert_eq!(
        devices_state
            .lease_holder_for_test("android:emulator-5556")
            .as_deref(),
        Some(SESSION_OTHER_VISIBLE)
    );
    assert!(tool_state.has_device_lease("emulator-5556", Some(SESSION_OTHER_VISIBLE)));
    let mut saw_changed = false;
    while let Ok(Ok(Response {
        update: Update::Service(frame),
        ..
    })) = rx.try_recv()
    {
        let (token, payload) = frame.service_reply();
        if token == 0
            && payload.is_ok_and(|v| v["event"] == "changed" && v["session"] == SESSION_ACTIVE)
        {
            saw_changed = true;
        }
    }
    assert!(saw_changed);

    // Global forgetDevice from an unbound draft row stops emulator-5556 across all sessions.
    let _after_forget = access_state
        .handle_at_with_hook(
            dir.path(),
            &resume,
            5,
            &json!({"action": "forgetDevice", "deviceId": "android:emulator-5556", "expectedRevision": rev2}),
            now,
            stop_leases,
        )
        .unwrap();
    assert!(mgr_cancel_2.load(Ordering::Acquire));
    assert!(tool_cancel_2.load(Ordering::Acquire));
    assert_eq!(
        devices_state.lease_holder_for_test("android:emulator-5556"),
        None
    );
    assert!(!tool_state.has_device_lease("emulator-5556", None));
    let persisted_access: Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("state/device-access.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        persisted_access,
        json!({"version": 1, "allowed": ["android:emulator-5554"]})
    );
    let persisted_leases: Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("state/device-leases.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(persisted_leases["leases"], json!({}));

    drop(ctrl_1);
    drop(ctrl_2);
    devices_state.shutdown_for_test();
}
