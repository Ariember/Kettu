//! Focused behavioral tests for the local desktop `hosting` service.

use std::fs;
use std::path::Path;

use base64::Engine as _;
use serde_json::{Value, json};
use tempfile::tempdir;

use super::Hosting;
use super::store::device_id_from_public_key;

const NOW_MS: i64 = 1_750_000_000_000;

fn test_hosting() -> Hosting {
    let mut h = Hosting::default();
    h.now_override = Some(NOW_MS);
    h.hostname_override = Some("TestStudio".to_owned());
    h
}

fn make_device_entry(seed: u8, name: &str, account: Option<&str>) -> (String, String, Value) {
    let key_bytes = [seed; 32];
    let key_b64 = base64::engine::general_purpose::STANDARD.encode(key_bytes);
    let id = device_id_from_public_key(&key_bytes);
    let entry = json!({
        "id": id,
        "publicKey": key_b64,
        "name": name,
        "kind": "ios",
        "platform": "iOS 18",
        "model": "iPhone 16",
        "addedAt": NOW_MS - 60_000,
        "lastConnectedAt": NOW_MS - 10_000,
        "account": account,
    });
    (id, key_b64, entry)
}

fn write_account(profile: &Path, account_id: &str) {
    let remote = profile.join("remote");
    fs::create_dir_all(&remote).unwrap();
    fs::write(
        remote.join("account.json"),
        serde_json::to_string(&json!({
            "version": 1,
            "encrypted": true,
            "plainText": false,
            "token": "sealed-secret-token-value",
            "subscription": "pro",
            "profile": {
                "id": account_id,
                "email": "owner@example.invalid",
                "name": "Owner",
                "avatarUrl": null
            }
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn cloud_relay_only_activation_does_not_open_or_persist_a_direct_port() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let raw = json!({
        "version": 1, "cloud": {"enabled":true},
        "hosting":{"enabled":false, "direct":{"enabled":false}, "communityRelay":true}
    });
    let request = json!({"action":"start", "confirmed":true});
    let activation = test_hosting()
        .prepare_start(profile, &raw, &request, &[])
        .unwrap();
    assert!(!activation.plan.direct_enabled);
    assert!(activation.plan.bind.is_empty());
    assert_eq!(
        activation.plan.status(&[], &[], &[]).unwrap(),
        json!({"state":"off"})
    );
    activation.commit(profile, &raw).unwrap();
    let saved: Value =
        serde_json::from_slice(&fs::read(profile.join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["hosting"]["enabled"], true);
    assert_eq!(saved["hosting"]["direct"]["enabled"], false);
    assert!(saved["hosting"]["direct"]["port"].is_null());
}

#[test]
fn activation_requires_confirmation_and_rechecks_profile_before_commit() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let mut hosting = test_hosting();
    let raw = json!({"version":1, "remote":{"enabled":false}});
    let path = profile.join("settings.json");
    assert_eq!(
        hosting
            .prepare_start(
                profile,
                &raw,
                &json!({"action":"start", "confirmed":false}),
                &[]
            )
            .err(),
        Some("invalid_request")
    );
    let request = json!({"action":"start", "confirmed":true, "port":53123});
    let activation = hosting.prepare_start(profile, &raw, &request, &[]).unwrap();
    assert_eq!(activation.plan.port, 53123);
    assert!(!path.exists());
    fs::write(&path, json!({"version":1, "theme":"dark"}).to_string()).unwrap();
    assert_eq!(activation.commit(profile, &raw), Err("conflict"));
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
        json!({"version":1, "theme":"dark"})
    );
    let activation = hosting.prepare_start(profile, &raw, &request, &[]).unwrap();
    activation.commit(profile, &raw).unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["theme"], "dark");
    assert_eq!(saved["hosting"]["direct"]["port"], 53123);
    assert_eq!(saved["hosting"]["enabled"], true);
    let legacy = json!({"version":1, "remote":{"enabled":true}});
    fs::write(&path, legacy.to_string()).unwrap();
    let stopped = hosting
        .service(profile, &legacy, &json!({"action":"stop"}), None)
        .unwrap();
    assert_eq!(stopped["enabled"], false);
    assert!(
        super::direct::plan(profile, &legacy, &[])
            .unwrap()
            .is_none()
    );
}

#[test]
fn lazy_status_returns_defaults_without_creating_files_and_validates_wire() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    fs::create_dir(&profile).unwrap();
    let mut hosting = test_hosting();
    let raw = json!({});

    let snap = hosting
        .service(&profile, &raw, &json!({ "action": "status" }), None)
        .unwrap();

    assert_eq!(snap["revision"], 1);
    assert_eq!(snap["enabled"], false);
    assert_eq!(snap["name"], "TestStudio");
    assert_eq!(snap["named"], false);
    assert_eq!(snap["cloud"], true);
    assert_eq!(snap["directEnabled"], true);
    assert_eq!(snap["webAvailable"], false);
    assert_eq!(snap["webEnabled"], false);
    assert_eq!(snap["webError"], false);
    assert_eq!(snap["webPushReady"], false);
    assert_eq!(snap["allowUserForwards"], true);
    assert_eq!(snap["allowLanForwards"], false);
    assert_eq!(snap["inboxConfirm"], false);
    assert_eq!(snap["inboxMinFree"], 512 * 1024 * 1024);
    assert_eq!(snap["inboxCustomDir"], false);
    assert_eq!(snap["preventSleep"], "off");
    assert_eq!(snap["state"], "off");
    assert!(snap.get("port").is_none());
    assert!(snap.get("reason").is_none());
    assert!(snap.get("configuredPort").is_none());
    assert_eq!(snap["plainTextKey"], false);
    assert_eq!(snap["addresses"], json!([]));
    assert!(snap.get("ownAddresses").is_none());
    assert!(snap.get("listen").is_none());
    assert_eq!(snap["devices"], json!([]));
    assert_eq!(snap["pairing"], Value::Null);
    assert_eq!(snap["relay"]["mode"], "priority");
    assert_eq!(snap["relay"]["webhookRelayId"], Value::Null);
    assert_eq!(snap["relay"]["discoverable"], true);
    assert_eq!(snap["relay"]["listed"], false);
    assert_eq!(snap["relay"]["measuring"], false);
    assert_eq!(
        snap["relay"]["pools"],
        json!([
            { "slot": "official", "enabled": false, "state": "off", "connected": 0, "rtt": null, "nodes": [] },
            { "slot": "community", "enabled": true, "state": "off", "connected": 0, "rtt": null, "nodes": [] },
        ])
    );
    assert!(!profile.join("remote").exists());

    // Strict request validation before side effects.
    assert_eq!(
        hosting.service(&profile, &raw, &json!({ "action": "start" }), None),
        Err("invalid_request")
    );
    assert_eq!(
        hosting.service(
            &profile,
            &raw,
            &json!({ "action": "start", "confirmed": false }),
            None
        ),
        Err("invalid_request")
    );
    assert_eq!(
        hosting.service(
            &profile,
            &raw,
            &json!({ "action": "start", "confirmed": true, "port": 80 }),
            None
        ),
        Err("invalid_request")
    );
    assert_eq!(
        hosting.service(
            &profile,
            &raw,
            &json!({ "action": "start", "confirmed": true, "extra": 1 }),
            None
        ),
        Err("unexpected_field")
    );
    assert_eq!(
        hosting.service(
            &profile,
            &raw,
            &json!({ "action": "start", "confirmed": true, "port": 51234 }),
            None
        ),
        Err("host_start_failed")
    );
    assert_eq!(
        hosting.service(&profile, &raw, &json!({ "action": "invite" }), None),
        Err("session_not_started")
    );
    assert_eq!(
        hosting.service(
            &profile,
            &raw,
            &json!({ "action": "copy", "codeId": 1 }),
            None
        ),
        Err("session_not_started")
    );
    assert_eq!(
        hosting.service(
            &profile,
            &raw,
            &json!({ "action": "discovery", "requestId": 1, "accept": true }),
            None
        ),
        Err("conflict")
    );
    assert_eq!(
        hosting.service(
            &profile,
            &raw,
            &json!({ "action": "shortCode", "codeId": 1, "confirmed": true }),
            None
        ),
        Err("conflict")
    );
    assert_eq!(
        hosting.service(
            &profile,
            &json!({ "version": 1, "cloud": { "enabled": false } }),
            &json!({ "action": "shortCode", "codeId": 1, "confirmed": true }),
            None
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        hosting.service(&profile, &raw, &json!({ "action": "listenChoices" }), None),
        Err("unsupported_op")
    );
    assert_eq!(
        hosting.service(
            &profile,
            &raw,
            &json!({ "action": "listenChoices", "extra": true }),
            None
        ),
        Err("unexpected_field")
    );
    assert!(!profile.join("remote").exists());
}

#[test]
fn presence_and_disabled_stop_work_locally() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let mut hosting = test_hosting();
    let raw = json!({});

    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "presence", "present": true }),
            None
        ),
        Ok(json!({ "ok": true, "present": true }))
    );
    assert_eq!(hosting.present(), Some(true));
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "presence", "present": 0 }),
            None
        ),
        Err("invalid_request")
    );
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "presence", "present": false, "extra": 1 }),
            None
        ),
        Err("unexpected_field")
    );

    let stopped = hosting
        .service(profile, &raw, &json!({ "action": "stop" }), None)
        .unwrap();
    assert_eq!(stopped["revision"], 1);
    assert_eq!(stopped["enabled"], false);
    assert_eq!(stopped["state"], "off");
}

#[test]
fn offline_devices_other_account_and_plaintext_key_projection() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let remote = profile.join("remote");
    fs::create_dir_all(&remote).unwrap();

    fs::write(
        remote.join("identity.json"),
        json!({ "version": 1, "encrypted": false, "plainText": true, "privateKey": "secret" })
            .to_string(),
    )
    .unwrap();
    write_account(profile, "acct-owner");

    let (same_id, _, same_dev) = make_device_entry(1, "My Phone", Some("acct-owner"));
    let (other_id, _, other_dev) = make_device_entry(2, "Guest Tablet", Some("acct-other"));
    fs::write(
        remote.join("devices.json"),
        serde_json::to_string(&json!({
            "version": 1,
            "devices": [same_dev, other_dev],
            "removed": []
        }))
        .unwrap(),
    )
    .unwrap();

    let mut hosting = test_hosting();
    let snap = hosting
        .service(profile, &json!({}), &json!({ "action": "status" }), None)
        .unwrap();
    assert_eq!(snap["plainTextKey"], true);
    let devices = snap["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0]["id"], same_id);
    assert_eq!(devices[0]["online"], false);
    assert!(devices[0].get("otherAccount").is_none());
    assert!(devices[0].get("publicKey").is_none());
    assert!(devices[0].get("account").is_none());
    assert_eq!(devices[1]["id"], other_id);
    assert_eq!(devices[1]["otherAccount"], true);

    // With cloud off, otherAccount must not be flagged.
    let cloud_off = json!({ "version": 1, "cloud": { "enabled": false } });
    let snap_off = hosting
        .service(profile, &cloud_off, &json!({ "action": "status" }), None)
        .unwrap();
    assert!(snap_off["devices"][1].get("otherAccount").is_none());
}

#[test]
fn offline_revoke_rename_activity_and_tampered_id_refusal() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let remote = profile.join("remote");
    fs::create_dir_all(&remote).unwrap();

    let (valid_id, key_b64, valid_dev) = make_device_entry(7, "SavedPhone", None);
    let bogus_id = "11111111111111111111111111111111";
    let mut tampered = valid_dev.clone();
    tampered["id"] = Value::String(bogus_id.to_owned());
    tampered["name"] = Value::String("Tampered".to_owned());
    let mut with_push = valid_dev.clone();
    with_push["push"] = json!({ "endpoint": "https://push.example.invalid/abc" });

    fs::write(
        remote.join("devices.json"),
        serde_json::to_string(&json!({
            "version": 1,
            "devices": [with_push, tampered],
            "removed": []
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        remote.join("activity.json"),
        serde_json::to_string(&json!({
            "version": 1,
            "devices": {
                valid_id.clone(): [
                    { "at": NOW_MS - 31 * 86_400_000, "kind": "connected" },
                    { "at": NOW_MS - 5_000, "kind": "session-created", "sessionId": "s1", "title": "Fix Bearer supersecret12345 token" },
                    { "at": NOW_MS - 2_000, "kind": "terminal-opened", "projectPath": "/workspace/my-repo" }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let mut hosting = test_hosting();
    let raw = json!({});

    // Before status, revoke/rename conflict and deviceActivity is not_found.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "revoke", "deviceId": valid_id, "confirmed": true, "revision": 1 }),
            None
        ),
        Err("conflict")
    );
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "deviceActivity", "deviceId": valid_id }),
            None
        ),
        Err("not_found")
    );

    let snap = hosting
        .service(profile, &raw, &json!({ "action": "status" }), None)
        .unwrap();
    assert_eq!(snap["revision"], 1);
    assert_eq!(snap["devices"].as_array().unwrap().len(), 2);

    // Activity prunes >30d events, reverses newest-first, redacts secrets, and strips project path.
    let act = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "deviceActivity", "deviceId": valid_id }),
            None,
        )
        .unwrap();
    let events = act["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["kind"], "terminal-opened");
    assert_eq!(events[0]["project"], "my-repo");
    assert_eq!(events[1]["kind"], "session-created");
    assert!(
        !events[1]["title"]
            .as_str()
            .unwrap()
            .contains("supersecret12345")
    );

    // Tampered device whose id does not match SHA-256(publicKey) must fail with conflict.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "revoke", "deviceId": bogus_id, "confirmed": true, "revision": 1 }),
            None
        ),
        Err("conflict")
    );

    // Rename valid device offline preserves push metadata and records activity.
    let renamed = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "renameDevice", "deviceId": valid_id, "name": "WorkPhone", "revision": 1 }),
            None
        )
        .unwrap();
    assert_eq!(renamed["revision"], 2);
    assert_eq!(renamed["devices"].as_array().unwrap().len(), 1);
    assert_eq!(renamed["devices"][0]["name"], "WorkPhone");
    let disk_after_rename: Value =
        serde_json::from_str(&fs::read_to_string(remote.join("devices.json")).unwrap()).unwrap();
    assert_eq!(
        disk_after_rename["devices"][0]["push"]["endpoint"],
        "https://push.example.invalid/abc"
    );

    // Stale revision fails with conflict.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "revoke", "deviceId": valid_id, "confirmed": true, "revision": 1 }),
            None
        ),
        Err("conflict")
    );

    // Revoke valid device offline persists removal + removed list + activity entry.
    let revoked = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "revoke", "deviceId": valid_id, "confirmed": true, "revision": 2 }),
            None,
        )
        .unwrap();
    assert_eq!(revoked["revision"], 3);
    assert_eq!(revoked["devices"], json!([]));

    let disk_after_revoke: Value =
        serde_json::from_str(&fs::read_to_string(remote.join("devices.json")).unwrap()).unwrap();
    assert_eq!(disk_after_revoke["devices"], json!([]));
    assert_eq!(disk_after_revoke["removed"][0]["id"], valid_id);
    assert_eq!(disk_after_revoke["removed"][0]["publicKey"], key_b64);

    // Second revoke of removed device returns not_found (no fake success).
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "revoke", "deviceId": valid_id, "confirmed": true, "revision": 3 }),
            None
        ),
        Err("not_found")
    );
}

#[test]
fn newer_devices_schema_is_preserved_and_refuses_mutations() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let remote = profile.join("remote");
    fs::create_dir_all(&remote).unwrap();
    let newer_raw = r#"{"version":2,"devices":[],"removed":[]}"#;
    fs::write(remote.join("devices.json"), newer_raw).unwrap();

    let mut hosting = test_hosting();
    let snap = hosting
        .service(profile, &json!({}), &json!({ "action": "status" }), None)
        .unwrap();
    assert_eq!(snap["state"], "off");
    assert_eq!(snap["devices"], json!([]));
    assert_eq!(
        hosting.service(
            profile,
            &json!({}),
            &json!({ "action": "start", "confirmed": true, "port": 52003 }),
            None
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        fs::read_to_string(remote.join("devices.json")).unwrap(),
        newer_raw
    );
}

#[test]
fn offline_configure_persists_settings_and_preserves_untouched_keys() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let inbox_dir_raw = dir.path().join("drop-box");
    fs::create_dir(&inbox_dir_raw).unwrap();
    let inbox_canon = fs::canonicalize(&inbox_dir_raw).unwrap();
    let inbox_str = {
        let s = inbox_canon.to_string_lossy();
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
    };
    fs::write(
        profile.join("settings.json"),
        serde_json::to_string(&json!({
            "version": 1,
            "general": { "language": "en" },
            "cloud": { "enabled": true }
        }))
        .unwrap(),
    )
    .unwrap();

    let mut hosting = test_hosting();
    let raw = json!({});

    // Validation errors.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "configure", "field": "direct", "value": false }),
            None
        ),
        Err("invalid_request")
    );
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "name", "value": "\nBad" }),
            None
        ),
        Err("invalid_request")
    );
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "addAddress", "value": "https://example.org:6600" }),
            None
        ),
        Err("invalid_request")
    );
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "listen", "value": [{ "address": "0.0.0.0" }] }),
            None
        ),
        Err("invalid_request")
    );

    // Valid edits persist to settings.json and stay visible across sequential calls.
    let s1 = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "addAddress", "value": "Direct.Example.org:5033" }),
            None
        )
        .unwrap();
    assert_eq!(s1["ownAddresses"], json!(["Direct.Example.org:5033"]));

    // Case-insensitive duplicate rejected with conflict.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "addAddress", "value": "direct.example.org:5033" }),
            None
        ),
        Err("conflict")
    );

    let s2 = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "addAddress", "value": "[2001:db8::2]:5833" }),
            None
        )
        .unwrap();
    assert_eq!(
        s2["ownAddresses"],
        json!(["Direct.Example.org:5033", "[2001:db8::2]:5833"])
    );

    let s3 = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "removeAddress", "value": "direct.example.org:5033" }),
            None
        )
        .unwrap();
    assert_eq!(s3["ownAddresses"], json!(["[2001:db8::2]:5833"]));

    let s4 = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "listen", "value": [{ "interface": "en0" }, { "address": "100.64.0.9" }] }),
            None
        )
        .unwrap();
    assert_eq!(
        s4["listen"],
        json!([{ "interface": "en0" }, { "address": "100.64.0.9" }])
    );

    let s5 = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "name", "value": "Studio" }),
            None
        )
        .unwrap();
    assert_eq!(s5["name"], "Studio");
    assert_eq!(s5["named"], true);

    let s6 = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "port", "value": 52488 }),
            None,
        )
        .unwrap();
    assert_eq!(s6["configuredPort"], 52488);

    let s7 = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "inboxDir", "value": inbox_str }),
            None
        )
        .unwrap();
    assert_eq!(s7["inboxCustomDir"], true);

    let s8 = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "relayMode", "value": "auto" }),
            None
        )
        .unwrap();
    assert_eq!(s8["relay"]["mode"], "auto");

    let s9 = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "move", "slot": "community", "value": -1 }),
            None
        )
        .unwrap();
    assert_eq!(s9["relay"]["pools"][0]["slot"], "community");
    assert_eq!(s9["relay"]["pools"][1]["slot"], "official");

    // Stale revision rejected without mutating disk.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "pool", "slot": "official", "value": true, "revision": s8["revision"] }),
            None
        ),
        Err("conflict")
    );

    // Untouched top-level keys remain intact in settings.json.
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["version"], 1);
    assert_eq!(saved["general"]["language"], "en");
    assert_eq!(saved["hosting"]["name"], "Studio");
    assert_eq!(saved["hosting"]["direct"]["port"], 52488);
    assert_eq!(saved["hosting"]["relayMode"], "auto");
    assert_eq!(saved["hosting"]["officialRelay"], false);
}

#[test]
fn own_relay_add_and_keyed_update_fail_before_effects_without_verified_relay() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let mut hosting = test_hosting();
    let raw = json!({
        "version": 1,
        "hosting": {
            "ownRelays": [
                { "id": "home", "name": "Home", "url": "https://relay.example.com", "pin": null, "enabled": true }
            ],
            "relayOrder": ["official", "community", "own:home"]
        }
    });

    // Kettu domain and cleartext non-loopback http fail validation before delegation.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({
                "action": "configure",
                "confirmed": true,
                "field": "addRelay",
                "value": { "address": "https://relay.kettu.sh", "key": "krk_1234567890abcdef" }
            }),
            None
        ),
        Err("relay_kettu")
    );
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({
                "action": "configure",
                "confirmed": true,
                "field": "addRelay",
                "value": { "address": "http://relay.example.org", "key": "krk_1234567890abcdef" }
            }),
            None
        ),
        Err("relay_http")
    );
    // Duplicate URL rejected before delegation.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({
                "action": "configure",
                "confirmed": true,
                "field": "addRelay",
                "value": { "address": "https://relay.example.com", "key": "krk_1234567890abcdef" }
            }),
            None
        ),
        Err("relay_duplicate")
    );
    // Unverified relays cannot be saved.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({
                "action": "configure",
                "confirmed": true,
                "field": "addRelay",
                "value": { "address": "https://other.example.com", "key": "krk_1234567890abcdef" }
            }),
            None
        ),
        Err("relay_unavailable")
    );
    assert!(!profile.join("settings.json").exists());

    // Destination change without key requires auth.
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({
                "action": "configure",
                "confirmed": true,
                "field": "updateRelay",
                "value": { "id": "home", "address": "https://moved.example.com", "name": "Moved" }
            }),
            None
        ),
        Err("auth_required")
    );
    // Metadata-only alias rename works locally.
    let renamed = hosting
        .service(
            profile,
            &raw,
            &json!({
                "action": "configure",
                "confirmed": true,
                "field": "updateRelay",
                "value": { "id": "home", "address": "https://relay.example.com", "name": "Office Relay" }
            }),
            None
        )
        .unwrap();
    let own_pool = renamed["relay"]["pools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["slot"] == "own:home")
        .unwrap();
    assert_eq!(own_pool["name"], "Office Relay");
    assert_eq!(own_pool["alias"], "Office Relay");

    // A keyed relay cannot be removed without also removing its stored credential.
    fs::create_dir_all(profile.join("remote")).unwrap();
    fs::write(profile.join("remote").join("relay-access-key.json"), "{}").unwrap();
    assert_eq!(
        hosting.service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "removeRelay", "value": "home" }),
            None
        ),
        Err("operation_restricted")
    );
    let still_present: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("settings.json")).unwrap()).unwrap();
    assert_eq!(
        still_present["hosting"]["ownRelays"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Without relay-access-key.json, removeRelay cleans ownRelays and relayOrder locally.
    fs::remove_file(profile.join("remote").join("relay-access-key.json")).unwrap();
    let removed = hosting
        .service(
            profile,
            &raw,
            &json!({ "action": "configure", "confirmed": true, "field": "removeRelay", "value": "home" }),
            None
        )
        .unwrap();
    assert_eq!(removed["relay"]["pools"].as_array().unwrap().len(), 2);
}

#[test]
fn direct_web_availability_legacy_migration_and_error_handling() {
    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    let web_root = dir.path().join("web-resources");
    fs::create_dir_all(profile.join("remote")).unwrap();

    let mut hosting = test_hosting();
    hosting.set_web_root(Some(web_root.clone()));

    // Missing web bundle -> webAvailable false, webError false.
    let s0 = hosting
        .service(&profile, &json!({}), &json!({ "action": "status" }), None)
        .unwrap();
    assert_eq!(s0["webAvailable"], false);
    assert_eq!(s0["webEnabled"], false);
    assert_eq!(s0["webError"], false);

    // Install bundle.
    fs::create_dir_all(web_root.join("assets")).unwrap();
    fs::write(web_root.join("index.html"), "test app").unwrap();
    let s1 = hosting
        .service(&profile, &json!({}), &json!({ "action": "status" }), None)
        .unwrap();
    assert_eq!(s1["webAvailable"], true);
    assert_eq!(s1["webEnabled"], false);

    // Newer/malformed gpui-web.json reports webError without overwriting the file.
    let cfg = profile.join("remote").join("gpui-web.json");
    fs::write(&cfg, r#"{"version":2,"enabled":true}"#).unwrap();
    let s2 = hosting
        .service(&profile, &json!({}), &json!({ "action": "status" }), None)
        .unwrap();
    assert_eq!(s2["webError"], true);
    assert_eq!(s2["webEnabled"], false);
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        r#"{"version":2,"enabled":true}"#
    );

    // Legacy v1 opt-in migrates into settings.json (`hosting.direct.web: true`).
    fs::write(&cfg, r#"{"version":1,"enabled":true}"#).unwrap();
    let s3 = hosting
        .service(&profile, &json!({}), &json!({ "action": "status" }), None)
        .unwrap();
    assert_eq!(s3["webEnabled"], true);
    assert_eq!(s3["webError"], false);
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(profile.join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["hosting"]["direct"]["web"], true);

    // Disabling via standalone directWeb updates both gpui-web.json and settings.json.
    let rev = s3["revision"].as_u64().unwrap();
    let s4 = hosting
        .service(
            &profile,
            &json!({}),
            &json!({ "action": "directWeb", "enabled": false, "confirmed": true, "revision": rev }),
            None,
        )
        .unwrap();
    assert_eq!(s4["webEnabled"], false);
    let cfg_val: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
    assert_eq!(cfg_val["enabled"], false);

    // Without web_root, enabling directWeb is operation_restricted, while disabling succeeds.
    let mut no_web = test_hosting();
    assert_eq!(
        no_web.service(
            &profile,
            &json!({}),
            &json!({ "action": "configure", "confirmed": true, "field": "directWeb", "value": true }),
            None
        ),
        Err("operation_restricted")
    );
    let off = no_web
        .service(
            &profile,
            &json!({}),
            &json!({ "action": "configure", "confirmed": true, "field": "directWeb", "value": false }),
            None
        )
        .unwrap();
    assert_eq!(off["webEnabled"], false);
}

#[test]
fn active_direct_projects_devices_and_does_not_advertise_unobserved_relay_sessions() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let mut hosting = test_hosting();

    let direct_listening = json!({
        "state": "listening",
        "port": 55123,
        "addresses": [{ "host": "192.168.1.42", "port": 55123 }],
        "on": ["192.168.1.42"],
        "unavailable": [{ "target": "tailscale0", "reason": "address_missing" }]
    });

    // Cloud off and no own relays + 0 devices: pure direct status works natively!
    let pure_direct_raw = json!({
        "version": 1,
        "cloud": { "enabled": false },
        "hosting": {
            "enabled": true,
            "name": "LabMac",
            "direct": { "enabled": true, "web": false, "port": 55123, "addresses": [], "listen": null }
        }
    });
    let snap = hosting
        .service(
            profile,
            &pure_direct_raw,
            &json!({ "action": "status" }),
            Some(&direct_listening),
        )
        .unwrap();
    assert_eq!(snap["enabled"], true);
    assert_eq!(snap["state"], "listening");
    assert_eq!(snap["port"], 55123);
    assert_eq!(snap["configuredPort"], 55123);
    assert_eq!(snap["addresses"], json!(["192.168.1.42:55123"]));
    assert_eq!(snap["listenOn"], json!(["192.168.1.42"]));
    assert_eq!(
        snap["unavailable"],
        json!([{ "target": "tailscale0", "reason": "address_missing" }])
    );
    assert_eq!(snap["devices"], json!([]));
    assert_eq!(snap["pairing"], Value::Null);

    // A saved enabled preference does not prove the listener started.
    assert_eq!(
        hosting.service(
            profile,
            &pure_direct_raw,
            &json!({ "action": "status" }),
            None
        ),
        Err("host_start_failed")
    );

    let relay = hosting
        .service(
            profile,
            &json!({
                "version": 1,
                "cloud": { "enabled": true },
                "hosting": { "enabled": true, "communityRelay": true }
            }),
            &json!({ "action": "status" }),
            Some(&direct_listening),
        )
        .unwrap();
    assert_eq!(relay["state"], "listening");
    assert_eq!(relay["cloud"], true);
    assert!(
        relay["relay"]["pools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|pool| pool["state"] == "off" && pool["connected"] == 0)
    );

    let (_, _, dev) = make_device_entry(9, "Phone", None);
    fs::create_dir_all(profile.join("remote")).unwrap();
    fs::write(
        profile.join("remote").join("devices.json"),
        serde_json::to_string(&json!({ "version": 1, "devices": [dev], "removed": [] })).unwrap(),
    )
    .unwrap();
    let active = hosting
        .service(
            profile,
            &pure_direct_raw,
            &json!({ "action": "status" }),
            Some(&direct_listening),
        )
        .unwrap();
    assert_eq!(active["devices"].as_array().unwrap().len(), 1);
    assert_eq!(active["devices"][0]["name"], "Phone");
    assert_eq!(active["devices"][0]["online"], false);
    assert!(active["devices"][0].get("publicKey").is_none());

    let renamed = hosting
        .service(
            profile,
            &pure_direct_raw,
            &json!({ "action": "configure", "confirmed": true, "field": "name", "value": "Other" }),
            Some(&direct_listening),
        )
        .unwrap();
    assert_eq!(renamed["name"], "Other");
    assert!(profile.join("settings.json").is_file());
    assert_eq!(
        hosting.service(
            profile,
            &pure_direct_raw,
            &json!({ "action": "stop" }),
            Some(&direct_listening),
        ),
        Err("conflict")
    );
    // A listening socket must report a real bound port.
    assert_eq!(
        hosting.service(
            profile,
            &pure_direct_raw,
            &json!({ "action": "status" }),
            Some(&json!({ "state": "listening", "port": 0, "addresses": [] })),
        ),
        Err("invalid_request")
    );

    // Failed and off DirectStatus states project accurately when no devices or relays are active.
    fs::remove_file(profile.join("remote").join("devices.json")).unwrap();
    let failed = hosting
        .service(
            profile,
            &pure_direct_raw,
            &json!({ "action": "status" }),
            Some(&json!({ "state": "failed", "port": 55123, "reason": "port_in_use" })),
        )
        .unwrap();
    assert_eq!(failed["enabled"], true);
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["port"], 55123);
    assert_eq!(failed["reason"], "port_in_use");
    assert_eq!(failed["addresses"], json!([]));

    let direct_off = hosting
        .service(
            profile,
            &pure_direct_raw,
            &json!({ "action": "status" }),
            Some(&json!({ "state": "off" })),
        )
        .unwrap();
    assert_eq!(direct_off["enabled"], true);
    assert_eq!(direct_off["state"], "off");
    assert!(direct_off.get("port").is_none());
    assert!(direct_off.get("reason").is_none());
}

#[test]
fn rejects_unsupported_settings_version_and_sensitive_device_rename() {
    let dir = tempdir().unwrap();
    let profile = dir.path();
    let mut hosting = test_hosting();
    assert_eq!(
        hosting.service(
            profile,
            &json!({ "version": 2 }),
            &json!({ "action": "status" }),
            None
        ),
        Err("version_conflict")
    );
    assert_eq!(
        hosting.service(
            profile,
            &json!({}),
            &json!({
                "action": "renameDevice",
                "deviceId": "0123456789abcdef0123456789abcdef",
                "name": "https://kettu.sh/pair#secret",
                "revision": 1
            }),
            None
        ),
        Err("invalid_request")
    );
}

#[test]
fn rejects_relative_profile_and_hardlinked_devices_file() {
    let mut hosting = test_hosting();
    assert_eq!(
        hosting.service(
            Path::new("relative-profile"),
            &json!({}),
            &json!({ "action": "status" }),
            None
        ),
        Err("operation_restricted")
    );

    let dir = tempdir().unwrap();
    let profile = dir.path().join("profile");
    fs::create_dir_all(profile.join("remote")).unwrap();
    let target = profile.join("remote").join("devices.json");
    let alias = dir.path().join("hardlink-devices.json");
    fs::write(&target, r#"{"version":1,"devices":[],"removed":[]}"#).unwrap();
    fs::hard_link(&target, &alias).unwrap();

    assert_eq!(
        hosting.service(&profile, &json!({}), &json!({ "action": "status" }), None),
        Err("operation_restricted")
    );
}
