use std::fs;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::json;

use super::store::{StoredAccount, StoredProfile, account_file, device_id_file};
use super::vault::{
    CredentialCipher, SystemCredentialCipher, open_account_token, read_local_grant,
    save_local_grant, seal_account_token, sync_account_dir_hash, sync_key_hash,
};
use super::{read_device_id, service, service_with_cipher};

/// Deterministic synthetic cipher for isolated unit tests (never touches OS keychains).
struct TestXorCipher {
    available: bool,
    tag: u8,
}

impl TestXorCipher {
    fn enabled() -> Self {
        Self {
            available: true,
            tag: 0x5a,
        }
    }

    fn disabled() -> Self {
        Self {
            available: false,
            tag: 0x5a,
        }
    }
}

impl CredentialCipher for TestXorCipher {
    fn available(&self) -> bool {
        self.available
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available {
            return Err("operation_restricted");
        }
        let mut out = Vec::with_capacity(plaintext.len() + 2);
        out.push(b'T');
        out.push(self.tag);
        for &b in plaintext {
            out.push(b ^ self.tag);
        }
        Ok(out)
    }

    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
        if !self.available {
            return Err("operation_restricted");
        }
        if ciphertext.len() < 2 || ciphertext[0] != b'T' || ciphertext[1] != self.tag {
            return Err("request_failed");
        }
        Ok(ciphertext[2..].iter().map(|&b| b ^ self.tag).collect())
    }
}

fn write_signed_in_account(profile: &Path, id: &str, email: &str, name: Option<&str>) {
    let file = account_file(profile);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let doc = json!({
        "version": 1,
        "profile": {
            "id": id,
            "email": email,
            "name": name,
            "avatarUrl": "https://cdn.example.invalid/avatar.png?v=1",
        },
        "subscription": "active",
        "token": "synthetic-refresh-token-canary",
        "encrypted": false,
        "plainText": true,
    });
    fs::write(&file, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
}

fn write_sealed_sync_key(profile: &Path, account_id: &str, cipher: &dyn CredentialCipher) {
    let sync_dir = profile.join("sync");
    fs::create_dir_all(&sync_dir).unwrap();
    let raw_key = [0x22u8; 32];
    let key_b64 = STANDARD.encode(raw_key);
    let sealed = cipher.encrypt(key_b64.as_bytes()).unwrap();
    let doc = json!({
        "version": 1,
        "masterKey": STANDARD.encode(sealed),
        "encrypted": true,
        "plainText": false,
    });
    let key_path = sync_dir.join(format!("sync-key-{}.json", sync_key_hash(account_id)));
    fs::write(key_path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
}

#[test]
fn rejects_invalid_requests_without_touching_disk() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let raw = json!({ "version": 1, "cloud": { "enabled": false } });

    for bad in [
        json!(null),
        json!([]),
        json!({}),
        json!({ "action": "signIn" }),
        json!({ "action": "agents.logout" }),
        json!({ "action": "sharingAccess" }),
        json!({ "action": "reportAccess" }),
        json!({ "action": "botAccountToken" }),
        json!({ "action": "submitReport", "bundle": "x" }),
        json!({ "action": "withToken" }),
        json!({ "action": "profile", "profile": "x" }),
        json!({ "action": "status", "profile": "x" }),
        json!({ "action": "sign-in", "url": "x" }),
        json!({ "action": "sign-out", "token": "x" }),
        json!({ "action": "manage", "url": "x" }),
        json!({ "action": "points", "url": "x" }),
        json!({ "action": "devices", "accountId": "x" }),
        json!({ "action": "refresh", "params": null }),
        json!({ "action": "cancel", "extra": true }),
    ] {
        assert_eq!(
            service(&profile, &raw, &bad),
            Err("invalid_request"),
            "unexpected result for {bad}"
        );
    }

    assert!(fs::read_dir(&profile).unwrap().next().is_none());
}

#[test]
fn signed_out_profile_status_cancel_and_authorization_guards() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let cloud_off = json!({ "version": 1, "cloud": { "enabled": false } });

    let prof = service(&profile, &cloud_off, &json!({ "action": "profile" })).unwrap();
    assert_eq!(prof["revision"], json!(1));
    assert_eq!(prof["cloud"], json!(false));
    assert_eq!(prof["hideAccount"], json!(false));
    assert_eq!(prof["account"]["state"], json!("signed-out"));
    assert_eq!(prof["account"]["reason"], json!(null));
    assert_eq!(prof["account"]["failure"], json!(null));
    assert_eq!(prof["agents"], json!(null));
    assert!(!profile.join("remote").exists());

    let status = service(&profile, &cloud_off, &json!({ "action": "status" })).unwrap();
    assert!(status["revision"].as_u64().unwrap() > prof["revision"].as_u64().unwrap());
    assert_eq!(status["account"]["state"], json!("signed-out"));
    assert!(status["agents"].is_array());

    let cancel = service(&profile, &cloud_off, &json!({ "action": "cancel" })).unwrap();
    assert!(cancel["revision"].as_u64().unwrap() > status["revision"].as_u64().unwrap());
    assert_eq!(cancel["account"]["state"], json!("signed-out"));

    for action in [
        "sign-in", "sign-out", "refresh", "manage", "devices", "points",
    ] {
        assert_eq!(
            service(&profile, &cloud_off, &json!({ "action": action })),
            Err("operation_restricted"),
            "cloud-off signed-out {action} should be restricted"
        );
    }

    let cloud_on = json!({ "version": 1, "cloud": { "enabled": true } });
    assert_eq!(
        service(&profile, &cloud_on, &json!({ "action": "sign-in" })),
        Err("unsupported_op")
    );
    for action in ["sign-out", "refresh", "manage", "devices", "points"] {
        assert_eq!(
            service(&profile, &cloud_on, &json!({ "action": action })),
            Err("operation_restricted"),
            "cloud-on signed-out {action} should be restricted"
        );
    }
    assert!(!profile.join("remote").exists());
}

#[test]
fn cached_signed_in_profile_projects_public_fields_and_redacts_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    write_signed_in_account(
        &profile,
        "acct-secret-id-canary",
        "dev@example.test",
        Some("Dev"),
    );

    let raw = json!({
        "version": 1,
        "cloud": { "enabled": true },
        "privacy": { "hideAccount": true },
    });
    let prof = service(&profile, &raw, &json!({ "action": "profile" })).unwrap();
    assert_eq!(prof["cloud"], json!(true));
    assert_eq!(prof["hideAccount"], json!(true));
    assert_eq!(prof["account"]["state"], json!("signed-in"));
    assert_eq!(prof["account"]["name"], json!("Dev"));
    assert_eq!(prof["account"]["email"], json!("dev@example.test"));
    assert_eq!(prof["account"]["subscription"], json!("active"));
    assert_eq!(prof["account"]["plainText"], json!(true));
    assert_eq!(prof["account"]["points"], json!(null));
    assert!(prof["account"].get("avatar").is_none());

    let serialized = serde_json::to_string(&prof).unwrap();
    for forbidden in [
        "acct-secret-id-canary",
        "synthetic-refresh-token-canary",
        "https://",
        "avatarUrl",
        "refresh_token",
        "access_token",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "wire snapshot leaked forbidden substring {forbidden}: {serialized}"
        );
    }

    assert_eq!(
        service(&profile, &raw, &json!({ "action": "sign-in" })),
        Err("operation_restricted")
    );
    assert_eq!(
        service(&profile, &raw, &json!({ "action": "devices" })),
        Err("operation_restricted")
    );
    assert_eq!(
        service(&profile, &raw, &json!({ "action": "points" })),
        Err("operation_restricted")
    );
    for worker_action in ["refresh", "manage", "sign-out"] {
        assert_eq!(
            service(&profile, &raw, &json!({ "action": worker_action })),
            Err("unsupported_op"),
            "cloud-on signed-in {worker_action} requires async cloud worker"
        );
    }
    assert!(account_file(&profile).is_file());
}

#[test]
fn cloud_off_sign_out_removes_account_locally_and_guards_tmp() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    write_signed_in_account(&profile, "acct-local-1", "dev@example.test", None);

    let cloud_off = json!({ "version": 1, "cloud": { "enabled": false } });

    // Poisoned `.tmp` sibling (directory) must fail closed without removing `account.json`.
    let tmp_sibling = profile.join("remote").join("account.json.tmp");
    fs::create_dir(&tmp_sibling).unwrap();
    assert_eq!(
        service(&profile, &cloud_off, &json!({ "action": "sign-out" })),
        Err("request_failed")
    );
    assert!(account_file(&profile).is_file());
    fs::remove_dir(&tmp_sibling).unwrap();

    // Clean local sign-out when cloud is off removes `account.json` and reports `revoke`.
    let out = service(&profile, &cloud_off, &json!({ "action": "sign-out" })).unwrap();
    assert_eq!(out["account"]["state"], json!("signed-out"));
    assert_eq!(out["problem"], json!("revoke"));
    assert_eq!(out["cloud"], json!(false));
    assert!(!account_file(&profile).exists());

    // Subsequent sign-out is restricted because account is now signed out.
    assert_eq!(
        service(&profile, &cloud_off, &json!({ "action": "sign-out" })),
        Err("operation_restricted")
    );
}

#[test]
fn malformed_and_newer_version_account_are_unavailable_without_quarantine() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    let file = account_file(&profile);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let raw = json!({ "version": 1, "cloud": { "enabled": true } });

    // Malformed JSON.
    fs::write(&file, "{").unwrap();
    let prof = service(&profile, &raw, &json!({ "action": "profile" })).unwrap();
    assert_eq!(prof["account"]["state"], json!("unavailable"));
    let status = service(&profile, &raw, &json!({ "action": "status" })).unwrap();
    assert_eq!(status["account"]["state"], json!("unavailable"));
    assert_eq!(fs::read_to_string(&file).unwrap(), "{");
    for action in ["cancel", "sign-in", "sign-out", "refresh", "manage"] {
        assert_eq!(
            service(&profile, &raw, &json!({ "action": action })),
            Err("operation_restricted")
        );
    }

    // Newer schema version.
    let future = json!({
        "version": 2,
        "profile": { "id": "acct-future", "email": "dev@example.test", "name": null, "avatarUrl": null },
        "subscription": "active",
        "token": "future-token",
        "encrypted": false,
        "plainText": true,
    });
    let future_bytes = serde_json::to_vec(&future).unwrap();
    fs::write(&file, &future_bytes).unwrap();
    let prof2 = service(&profile, &raw, &json!({ "action": "profile" })).unwrap();
    assert_eq!(prof2["account"]["state"], json!("unavailable"));
    assert_eq!(fs::read(&file).unwrap(), future_bytes);

    fs::remove_file(&file).unwrap();
    let recovered = service(&profile, &raw, &json!({ "action": "profile" })).unwrap();
    assert_eq!(recovered["account"]["state"], json!("signed-out"));
}

#[test]
fn credential_vault_primitives_seal_open_and_bind_grants() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();

    let cipher = TestXorCipher::enabled();
    let plain_cipher = TestXorCipher::disabled();

    // Account token sealing & opening.
    let sealed = seal_account_token("synthetic-token-123", &cipher).unwrap();
    assert!(sealed.encrypted);
    assert!(!sealed.plain_text);
    assert_ne!(sealed.token, "synthetic-token-123");
    assert!(!format!("{sealed:?}").contains("synthetic-token-123"));

    let stored = StoredAccount {
        profile: StoredProfile {
            id: "acct-1".to_owned(),
            email: "dev@example.test".to_owned(),
            name: None,
            avatar_url: None,
        },
        subscription: "active".to_owned(),
        token: sealed.token,
        encrypted: sealed.encrypted,
        plain_text: sealed.plain_text,
    };
    assert!(!format!("{stored:?}").contains("synthetic-token-123"));

    let opened = open_account_token(&stored, &cipher).unwrap();
    assert_eq!(opened.as_str().unwrap(), "synthetic-token-123");
    assert!(!format!("{opened:?}").contains("synthetic-token-123"));
    assert_eq!(
        open_account_token(&stored, &plain_cipher).unwrap_err(),
        "operation_restricted"
    );

    // Local grants reject plaintext cipher and enforce accountId binding.
    let grant_file = profile.join("sync").join("grant.json");
    fs::create_dir_all(grant_file.parent().unwrap()).unwrap();
    let prefs = json!({ "enabled": false, "settings": true });
    assert_eq!(
        save_local_grant(&grant_file, &plain_cipher, "acct-1", &prefs),
        Err("operation_restricted")
    );
    assert!(!grant_file.exists());

    save_local_grant(&grant_file, &cipher, "acct-1", &prefs).unwrap();
    assert_eq!(
        read_local_grant(&grant_file, &cipher, "acct-1").unwrap(),
        Some(prefs)
    );
    assert_eq!(
        read_local_grant(&grant_file, &cipher, "acct-other"),
        Err("request_failed")
    );
    assert_eq!(
        read_local_grant(&grant_file, &plain_cipher, "acct-1"),
        Err("request_failed")
    );

    // Device ID reader validates v1 schema and rejects invalid/newer versions.
    assert_eq!(read_device_id(&profile).unwrap(), None);
    let dev_file = device_id_file(&profile);
    fs::create_dir_all(dev_file.parent().unwrap()).unwrap();
    fs::write(
        &dev_file,
        r#"{"version":1,"deviceId":"12345678-1234-4234-8234-1234567890ab"}"#,
    )
    .unwrap();
    assert_eq!(
        read_device_id(&profile).unwrap().as_deref(),
        Some("12345678-1234-4234-8234-1234567890ab")
    );
    fs::write(
        &dev_file,
        r#"{"version":2,"deviceId":"12345678-1234-4234-8234-1234567890ab"}"#,
    )
    .unwrap();
    assert_eq!(read_device_id(&profile).unwrap(), None);
}

#[cfg(windows)]
#[test]
fn windows_dpapi_system_cipher_round_trip() {
    let cipher = SystemCredentialCipher;
    assert!(cipher.available());
    assert!(!cipher.plain_text());
    let sample = b"kettu-synthetic-dpapi-test-value";
    let sealed = cipher.encrypt(sample).unwrap();
    assert_ne!(sealed.as_slice(), sample);
    let opened = cipher.decrypt(&sealed).unwrap();
    assert_eq!(opened.as_slice(), sample);
}

#[cfg(not(windows))]
#[test]
fn non_windows_system_cipher_never_falls_back_to_plaintext() {
    let cipher = SystemCredentialCipher;
    assert!(!cipher.available());
    assert!(cipher.plain_text());
    assert_eq!(cipher.encrypt(b"sample"), Err("operation_restricted"));
    assert_eq!(cipher.decrypt(b"sample"), Err("operation_restricted"));
}

#[cfg(unix)]
#[test]
fn symlinked_remote_directory_is_unavailable_and_restricts_mutations() {
    let dir = tempfile::tempdir().unwrap();
    let real_remote = dir.path().join("real-remote");
    fs::create_dir(&real_remote).unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    std::os::unix::fs::symlink(&real_remote, profile.join("remote")).unwrap();

    let raw = json!({ "version": 1, "cloud": { "enabled": true } });
    let prof = service(&profile, &raw, &json!({ "action": "profile" })).unwrap();
    assert_eq!(prof["account"]["state"], json!("unavailable"));
    assert_eq!(
        service(&profile, &raw, &json!({ "action": "sign-in" })),
        Err("operation_restricted")
    );
}

#[test]
fn sync_status_and_offline_configure_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let cipher = TestXorCipher::enabled();
    let plain_cipher = TestXorCipher::disabled();
    let cloud_off = json!({ "version": 1, "cloud": { "enabled": false } });
    let cloud_on = json!({ "version": 1, "cloud": { "enabled": true } });

    // Cloud off.
    let s1 = service_with_cipher(
        &profile,
        &cloud_off,
        &json!({ "action": "syncStatus" }),
        &cipher,
    )
    .unwrap();
    assert_eq!(s1["action"], json!("sync"));
    assert_eq!(s1["state"], json!("cloud-off"));
    assert_eq!(s1["hasKey"], json!(false));

    // Cloud on, signed out.
    let s2 = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({ "action": "syncStatus" }),
        &cipher,
    )
    .unwrap();
    assert!(s2["revision"].as_u64().unwrap() > s1["revision"].as_u64().unwrap());
    assert_eq!(s2["state"], json!("signed-out"));
    assert_eq!(s2["hasKey"], json!(false));

    // Signed in, cipher unavailable.
    write_signed_in_account(&profile, "acct-sync-1", "sync@example.test", Some("Sync"));
    let s3 = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({ "action": "syncStatus" }),
        &plain_cipher,
    )
    .unwrap();
    assert_eq!(s3["state"], json!("unavailable"));
    assert_eq!(s3["hasKey"], json!(false));

    // Signed in, cipher available, no key yet.
    let s4 = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({ "action": "syncStatus" }),
        &cipher,
    )
    .unwrap();
    assert_eq!(s4["state"], json!("no-key"));
    assert_eq!(s4["hasKey"], json!(false));
    assert_eq!(s4["backupCount"], json!(0));

    // Add sealed key + state.json + backups/index.json -> ready.
    write_sealed_sync_key(&profile, "acct-sync-1", &cipher);
    let data_dir = profile
        .join("sync")
        .join("accounts")
        .join(sync_account_dir_hash("acct-sync-1"));
    fs::create_dir_all(data_dir.join("backups")).unwrap();
    fs::write(
        data_dir.join("state.json"),
        r#"{"version":1,"lastSyncAt":1700000000000,"usedBytes":2048,"quotaBytes":1048576}"#,
    )
    .unwrap();
    fs::write(
        data_dir.join("backups").join("index.json"),
        r#"{"version":1,"snapshots":[{"id":"snap_1700000000000_abcdef01","createdAt":1700000000000,"sizeBytes":512,"domains":["settings"]}]}"#,
    )
    .unwrap();

    let ready = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({ "action": "syncStatus" }),
        &cipher,
    )
    .unwrap();
    assert_eq!(ready["state"], json!("ready"));
    assert_eq!(ready["hasKey"], json!(true));
    assert_eq!(ready["lastSyncAt"], json!(1_700_000_000_000u64));
    assert_eq!(ready["usedBytes"], json!(2048));
    assert_eq!(ready["quotaBytes"], json!(1_048_576));
    assert_eq!(ready["backupCount"], json!(1));
    assert_eq!(ready["relayAvailable"], json!(true));
    assert_eq!(ready["preferences"]["enabled"], json!(false));
    let rev = ready["revision"].as_u64().unwrap();

    // Stale revision -> conflict.
    let prefs_offline = json!({
        "enabled": false,
        "relayPush": false,
        "settings": true,
        "clientPrefs": true,
        "layout": true,
        "usage": true,
        "terminal": false,
        "autoTrustHandoff": true,
        "executableGate": false,
        "collections": { "skills": true },
    });
    assert_eq!(
        service_with_cipher(
            &profile,
            &cloud_on,
            &json!({
                "action": "syncConfigure",
                "confirmed": true,
                "revision": rev + 99,
                "preferences": prefs_offline,
            }),
            &cipher,
        ),
        Err("conflict")
    );

    // Enabling sync requires async cloud worker BEFORE writing desktop-preferences.json.
    let mut prefs_enable = prefs_offline.clone();
    prefs_enable["enabled"] = json!(true);
    // The native cloud worker can sync settings and client preferences only.
    prefs_enable["collections"] = json!({});
    assert_eq!(
        service_with_cipher(
            &profile,
            &cloud_on,
            &json!({
                "action": "syncConfigure",
                "confirmed": true,
                "revision": rev,
                "preferences": prefs_enable,
            }),
            &cipher,
        ),
        Err("unsupported_op")
    );
    assert!(!data_dir.join("desktop-preferences.json").exists());

    // Saving offline preferences (`enabled: false`) persists sealed grant locally.
    let updated = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({
            "action": "syncConfigure",
            "confirmed": true,
            "revision": rev,
            "preferences": prefs_offline,
        }),
        &cipher,
    )
    .unwrap();
    assert_eq!(updated["revision"], json!(rev + 1));
    assert_eq!(updated["state"], json!("ready"));
    assert_eq!(updated["preferences"]["layout"], json!(true));
    assert_eq!(updated["preferences"]["collections"]["skills"], json!(true));
    assert!(data_dir.join("desktop-preferences.json").is_file());

    // Re-reading syncStatus reflects persisted offline preferences.
    let reread = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({ "action": "syncStatus" }),
        &cipher,
    )
    .unwrap();
    assert_eq!(reread["preferences"]["layout"], json!(true));
    assert_eq!(reread["preferences"]["collections"]["skills"], json!(true));

    // When persisted grant has `enabled: true`, syncStatus returns ready locally.
    save_local_grant(
        &data_dir.join("desktop-preferences.json"),
        &cipher,
        "acct-sync-1",
        &prefs_enable,
    )
    .unwrap();
    let enabled_status = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({ "action": "syncStatus" }),
        &cipher,
    )
    .unwrap();
    assert_eq!(enabled_status["state"], json!("ready"));
    assert_eq!(enabled_status["preferences"]["enabled"], json!(true));
}

#[test]
fn sync_backends_official_flow_and_own_relay_listing() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let cipher = TestXorCipher::enabled();
    let cloud_on = json!({ "version": 1, "cloud": { "enabled": true } });

    let listed = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({ "action": "syncBackends" }),
        &cipher,
    )
    .unwrap();
    assert_eq!(listed["action"], json!("syncBackends"));
    assert_eq!(listed["selected"], json!(0));
    assert_eq!(listed["relayPush"], json!(true));
    assert_eq!(listed["items"], json!([{ "kind": "official", "name": "" }]));
    let rev = listed["revision"].as_u64().unwrap();

    // Guest can update initial relayPush preference with matching revision.
    let updated = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({ "action": "syncBackends", "relayPush": false, "revision": rev }),
        &cipher,
    )
    .unwrap();
    assert_eq!(updated["relayPush"], json!(false));
    assert_eq!(updated["revision"], json!(rev + 1));

    // Stale revision fails with conflict.
    assert_eq!(
        service_with_cipher(
            &profile,
            &cloud_on,
            &json!({ "action": "syncBackends", "relayPush": true, "revision": rev }),
            &cipher,
        ),
        Err("conflict")
    );

    // Once signed in, initial relayPush inherits guest choice and toggling via syncBackends is restricted.
    write_signed_in_account(&profile, "acct-backend-1", "dev@example.test", None);
    let signed_list = service_with_cipher(
        &profile,
        &cloud_on,
        &json!({ "action": "syncBackends" }),
        &cipher,
    )
    .unwrap();
    assert_eq!(signed_list["relayPush"], json!(false));
    let signed_rev = signed_list["revision"].as_u64().unwrap();
    assert_eq!(
        service_with_cipher(
            &profile,
            &cloud_on,
            &json!({ "action": "syncBackends", "relayPush": true, "revision": signed_rev }),
            &cipher,
        ),
        Err("operation_restricted")
    );

    // Enabled own relays appear in syncBackends with reason while official remains selected.
    let with_relay = json!({
        "version": 1,
        "cloud": { "enabled": true },
        "remote": {
            "enabled": false,
            "ownRelays": [{ "id": "relay-1", "url": "https://relay.example.invalid", "enabled": true }],
        },
    });
    let relay_list = service_with_cipher(
        &profile,
        &with_relay,
        &json!({ "action": "syncBackends" }),
        &cipher,
    )
    .unwrap();
    assert_eq!(relay_list["selected"], json!(0));
    assert_eq!(relay_list["items"][1]["kind"], json!("relay"));
    assert_eq!(
        relay_list["items"][1]["reason"],
        json!("missing_access_key")
    );
    let relay_rev = relay_list["revision"].as_u64().unwrap();
    assert_eq!(
        service_with_cipher(
            &profile,
            &with_relay,
            &json!({ "action": "syncBackends", "index": 1, "revision": relay_rev }),
            &cipher,
        ),
        Err("operation_restricted")
    );

    // Official syncStatus still works when an own relay is merely configured.
    let status = service_with_cipher(
        &profile,
        &with_relay,
        &json!({ "action": "syncStatus" }),
        &cipher,
    )
    .unwrap();
    assert_eq!(status["state"], json!("no-key"));
}

#[test]
fn sync_wire_validation_and_domain_error_guards() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Oinas");
    fs::create_dir(&profile).unwrap();
    let raw = json!({ "version": 1, "cloud": { "enabled": true } });

    // Invalid payloads reject before state checks.
    for invalid in [
        json!({ "action": "syncStatus", "extra": true }),
        json!({ "action": "syncCreate", "confirmed": false, "revision": 1 }),
        json!({ "action": "syncCreate", "confirmed": true, "revision": -1 }),
        json!({ "action": "syncEnableFresh", "confirmed": true, "revision": 1, "starter": { "settings": false, "clientPrefs": false } }),
        json!({ "action": "syncEnableFresh", "confirmed": true, "revision": 1, "starter": { "settings": true, "clientPrefs": false, "themes": true } }),
        json!({ "action": "syncRollback", "confirmed": true, "revision": 1, "backup": 10 }),
        json!({ "action": "syncRollback", "confirmed": true, "revision": 1, "backup": 0, "extras": ["clientPrefs"] }),
        json!({ "action": "syncNow", "confirmed": true, "revision": 1, "extras": ["clientLocal"] }),
        json!({ "action": "syncConfigure", "confirmed": true, "revision": 1, "preferences": { "enabled": false, "relayPush": false, "settings": false, "clientPrefs": false, "layout": true, "usage": false, "terminal": false } }),
        json!({ "action": "syncConfigure", "confirmed": true, "revision": 1, "preferences": { "enabled": false, "relayPush": false, "settings": true, "clientPrefs": false, "layout": false, "usage": false, "terminal": false, "collections": { "botPersonasBackupOnly": true } } }),
        json!({ "action": "syncHandoff", "confirmed": true, "revision": 1, "choice": "approve", "index": 1 }),
        json!({ "action": "syncReview", "confirmed": true, "revision": 1, "choice": "apply", "index": 1 }),
        json!({ "action": "syncCompare", "revision": 0, "ticket": "a".repeat(32), "entries": [{ "index": 0, "reference": "deadbeef" }] }),
        json!({ "action": "takeoverBot", "botId": "not-a-bot" }),
        json!({ "action": "syncBackends", "revision": 0, "index": 0 }),
    ] {
        assert_eq!(
            service(&profile, &raw, &invalid),
            Err("invalid_request"),
            "expected invalid_request for {invalid}"
        );
    }

    // Valid sync/compare/takeover requests return precise domain errors without mutating disk.
    assert_eq!(
        service(
            &profile,
            &raw,
            &json!({ "action": "syncCompare", "revision": 1, "ticket": "a".repeat(32), "entries": [{ "index": 0, "reference": "deadbeef" }] }),
        ),
        Err("conflict")
    );
    assert_eq!(
        service(
            &profile,
            &raw,
            &json!({ "action": "takeoverBot", "botId": "bot-abc123" })
        ),
        Err("operation_restricted")
    );
    for signed_out_sync in [
        json!({ "action": "syncCreate", "confirmed": true, "revision": 1 }),
        json!({ "action": "syncCopy", "confirmed": true, "revision": 1 }),
        json!({ "action": "syncRestore", "confirmed": true, "revision": 1, "recoveryCode": "KTSK-1234" }),
        json!({ "action": "syncEnableFresh", "confirmed": true, "revision": 1, "starter": { "settings": true, "clientPrefs": false } }),
        json!({ "action": "syncNow", "confirmed": true, "revision": 1, "extras": ["layout", "clientPrefs", "clientLocal"] }),
        json!({ "action": "syncRollback", "confirmed": true, "revision": 1, "backup": 0 }),
        json!({ "action": "syncHandoff", "confirmed": true, "revision": 1, "choice": "request", "index": 0 }),
        json!({ "action": "syncReview", "confirmed": true, "revision": 1, "choice": "approve", "index": [0, 2] }),
        json!({ "action": "syncResetReview", "confirmed": true, "revision": 1 }),
        json!({ "action": "syncResetVault", "confirmed": true, "revision": 1 }),
    ] {
        assert_eq!(
            service(&profile, &raw, &signed_out_sync),
            Err("operation_restricted"),
            "expected operation_restricted for signed-out {signed_out_sync}"
        );
    }
    assert!(fs::read_dir(&profile).unwrap().next().is_none());
}
