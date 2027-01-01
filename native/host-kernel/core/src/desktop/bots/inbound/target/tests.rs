use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use crate::desktop::account::vault::CredentialCipher;

use super::super::{InboundPreflight, preflight_with_cipher};
use super::{
    DEFAULT_OFFICIAL_CONNECTORS_URL, EnvVar, Target, is_valid_webhook_host_id, resolve,
    resolve_with_cipher_and_env,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

const REFRESH_CANARY: &str = "rt_synthetic_refresh_canary_0123456789abcdef";
const ACCESS_CANARY: &str = "at_synthetic_access_canary_fedcba9876543210";
const ENTRY_SIG: &str = "wh_entry_target_0123456789";

/// Deterministic test cipher with call counting; never touches OS keychains.
struct CountingXorCipher {
    available: bool,
    tag: u8,
    decrypt_calls: AtomicUsize,
}

impl CountingXorCipher {
    fn enabled() -> Self {
        Self {
            available: true,
            tag: 0x5a,
            decrypt_calls: AtomicUsize::new(0),
        }
    }

    fn disabled() -> Self {
        Self {
            available: false,
            tag: 0x5a,
            decrypt_calls: AtomicUsize::new(0),
        }
    }

    fn wrong_key() -> Self {
        Self {
            available: true,
            tag: 0xa5,
            decrypt_calls: AtomicUsize::new(0),
        }
    }

    fn decrypt_count(&self) -> usize {
        self.decrypt_calls.load(Ordering::Relaxed)
    }
}

impl CredentialCipher for CountingXorCipher {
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
        self.decrypt_calls.fetch_add(1, Ordering::Relaxed);
        if !self.available {
            return Err("operation_restricted");
        }
        if ciphertext.len() < 2 || ciphertext[0] != b'T' || ciphertext[1] != self.tag {
            return Err("request_failed");
        }
        Ok(ciphertext[2..].iter().map(|&b| b ^ self.tag).collect())
    }
}

struct TempProfile {
    dir: PathBuf,
}

impl TempProfile {
    fn new(label: &str) -> Self {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kettu-bots-target-test-{}-{}-{}",
            std::process::id(),
            label,
            n
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp profile dir");
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, content).expect("write test file");
    }

    fn write_json(&self, rel: &str, val: &Value) {
        self.write(rel, &serde_json::to_string_pretty(val).expect("json"));
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn empty_env(_: &str) -> EnvVar {
    EnvVar::Unset
}

fn map_env(pairs: &[(&str, EnvVar)]) -> impl Fn(&str) -> EnvVar {
    let map: HashMap<String, EnvVar> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();
    move |key: &str| map.get(key).cloned().unwrap_or(EnvVar::Unset)
}

fn default_settings() -> Value {
    json!({
        "version": 1,
        "onboarding": { "done": true, "step": "done" },
        "cloud": { "enabled": true },
        "remote": { "officialRelay": true }
    })
}

fn write_encrypted_account(profile: &TempProfile, cipher: &dyn CredentialCipher, refresh: &str) {
    let sealed = STANDARD.encode(cipher.encrypt(refresh.as_bytes()).expect("seal refresh"));
    profile.write_json(
        "remote/account.json",
        &json!({
            "version": 1,
            "profile": {
                "id": "acct-target-01",
                "email": "tester@example.invalid",
                "name": null,
                "avatarUrl": null
            },
            "subscription": "active",
            "token": sealed,
            "encrypted": true,
            "plainText": false
        }),
    );
}

fn write_plain_account(profile: &TempProfile, refresh: &str) {
    profile.write_json(
        "remote/account.json",
        &json!({
            "version": 1,
            "profile": {
                "id": "acct-target-01",
                "email": "tester@example.invalid",
                "name": "Tester",
                "avatarUrl": null
            },
            "subscription": "active",
            "token": refresh,
            "encrypted": false,
            "plainText": true
        }),
    );
}

#[test]
fn disabled_and_no_route_return_none_without_side_effects_or_credential_access() {
    let cipher = CountingXorCipher::enabled();

    // Missing profile directory returns Ok(None) without creating it.
    let missing_base = TempProfile::new("missing-base");
    let missing = missing_base.path().join("never-created");
    assert_eq!(
        resolve_with_cipher_and_env(
            &missing,
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Ok(None)
    );
    assert!(!missing.exists());

    // Signed out profile returns Ok(None) without writing bot-webhooks.json.
    let p = TempProfile::new("signed-out");
    assert_eq!(
        resolve_with_cipher_and_env(
            p.path(),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Ok(None)
    );
    assert!(!p.path().join("bot-webhooks.json").exists());

    // Cloud disabled returns Ok(None) even when an encrypted account and custom proxy exist,
    // without touching OS credentials or bot-webhooks.json.
    write_encrypted_account(&p, &cipher, REFRESH_CANARY);
    let cloud_off = json!({
        "version": 1,
        "onboarding": { "done": true },
        "cloud": { "enabled": false },
        "networkProxy": { "url": "http://127.0.0.1:8080", "noProxy": "" },
        "hosting": {
            "ownRelays": [{ "id": "r1", "enabled": false, "url": "https://relay.example.invalid" }]
        }
    });
    assert_eq!(
        resolve_with_cipher_and_env(
            p.path(),
            &cloud_off,
            Some(ACCESS_CANARY),
            &cipher,
            map_env(&[("HTTPS_PROXY", EnvVar::Text("http://127.0.0.1:7890".into()))])
        ),
        Ok(None)
    );
    assert_eq!(cipher.decrypt_count(), 0);
    assert!(!p.path().join("bot-webhooks.json").exists());

    // Incomplete onboarding (welcome step) keeps cloud off and returns Ok(None).
    let onboarding_welcome = json!({
        "version": 1,
        "onboarding": { "done": false, "step": "welcome" },
        "cloud": { "enabled": true }
    });
    assert_eq!(
        resolve_with_cipher_and_env(
            p.path(),
            &onboarding_welcome,
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Ok(None)
    );
    assert_eq!(cipher.decrypt_count(), 0);
    assert!(!p.path().join("bot-webhooks.json").exists());

    // Disabled legacy ownRelay with cloud off returns Ok(None).
    let legacy_off = json!({
        "version": 1,
        "cloud": { "enabled": false },
        "remote": {
            "ownRelayEnabled": false,
            "ownRelay": { "url": "https://relay.example.invalid", "pin": "AAAA" }
        }
    });
    assert_eq!(resolve(p.path(), &legacy_off), Ok(None));
    assert!(!p.path().join("bot-webhooks.json").exists());
}

#[test]
fn cold_signed_in_recovery_requires_host_refresh_before_any_side_effects() {
    let cipher = CountingXorCipher::enabled();
    let p = TempProfile::new("cold-refresh");
    write_encrypted_account(&p, &cipher, REFRESH_CANARY);

    // Cold resolve has only the persisted refresh token in remote/account.json;
    // it must require OAuth authentication without creating bot-webhooks.json.
    let err = resolve_with_cipher_and_env(p.path(), &default_settings(), None, &cipher, empty_env)
        .expect_err("cold recovery needs OAuth refresh");
    assert_eq!(err, "auth_required");
    assert_eq!(cipher.decrypt_count(), 1);
    assert!(!p.path().join("bot-webhooks.json").exists());

    // Public resolve() also requires auth on plaintext accounts without an access token.
    let p_plain = TempProfile::new("cold-refresh-plain");
    write_plain_account(&p_plain, REFRESH_CANARY);
    assert_eq!(
        resolve(p_plain.path(), &default_settings()),
        Err("auth_required")
    );
    assert!(!p_plain.path().join("bot-webhooks.json").exists());

    // Supplying the stored refresh token as the bearer token must be rejected before writes.
    assert_eq!(
        resolve_with_cipher_and_env(
            p.path(),
            &default_settings(),
            Some(REFRESH_CANARY),
            &cipher,
            empty_env
        ),
        Err("operation_restricted")
    );
    assert!(!p.path().join("bot-webhooks.json").exists());
}

#[test]
fn resolves_official_target_and_persists_stable_host_id_atomically() {
    let cipher = CountingXorCipher::enabled();
    let p = TempProfile::new("stable-host-id");
    write_encrypted_account(&p, &cipher, REFRESH_CANARY);

    let first = resolve_with_cipher_and_env(
        p.path(),
        &default_settings(),
        Some(ACCESS_CANARY),
        &cipher,
        empty_env,
    )
    .expect("resolve ok")
    .expect("expected target");

    assert_eq!(first.url, DEFAULT_OFFICIAL_CONNECTORS_URL);
    assert_eq!(first.token, ACCESS_CANARY);
    assert!(is_valid_webhook_host_id(&first.host_id));

    let host_file = p.path().join("bot-webhooks.json");
    let raw_disk = fs::read_to_string(&host_file).expect("read bot-webhooks.json");
    assert!(raw_disk.ends_with('\n'));
    let parsed: Value = serde_json::from_str(&raw_disk).expect("valid json");
    assert_eq!(parsed, json!({ "hostId": first.host_id }));

    // No stray temporary files remain beside bot-webhooks.json.
    for entry in fs::read_dir(p.path()).expect("read profile dir") {
        let name = entry.expect("entry").file_name();
        let name = name.to_string_lossy();
        assert!(
            !name.ends_with(".tmp"),
            "unexpected leftover temp file: {name}"
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&host_file).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Second call returns the exact same host_id without changing it.
    let second = resolve_with_cipher_and_env(
        p.path(),
        &Value::Null,
        Some(ACCESS_CANARY),
        &cipher,
        empty_env,
    )
    .expect("second resolve ok")
    .expect("expected target");
    assert_eq!(second.host_id, first.host_id);
    assert_eq!(second.url, DEFAULT_OFFICIAL_CONNECTORS_URL);

    // Invalid hostId value (e.g. computer hostname or corrupt JSON) is atomically replaced
    // with a fresh wh-<32 hex> ID and remains stable afterward.
    p.write("bot-webhooks.json", r#"{"hostId":"my-laptop"}"#);
    let repaired = resolve_with_cipher_and_env(
        p.path(),
        &default_settings(),
        Some(ACCESS_CANARY),
        &cipher,
        empty_env,
    )
    .expect("repaired ok")
    .expect("expected target");
    assert_ne!(repaired.host_id, "my-laptop");
    assert!(is_valid_webhook_host_id(&repaired.host_id));

    let again = resolve_with_cipher_and_env(
        p.path(),
        &default_settings(),
        Some(ACCESS_CANARY),
        &cipher,
        empty_env,
    )
    .expect("stable after repair")
    .expect("expected target");
    assert_eq!(again.host_id, repaired.host_id);

    // Valid hostId with UTF-8 BOM is accepted and preserved.
    let bom_id = "wh-0123456789abcdef0123456789abcdef";
    p.write(
        "bot-webhooks.json",
        &format!("\u{feff}{{\"hostId\":\"{bom_id}\"}}\n"),
    );
    let from_bom = resolve_with_cipher_and_env(
        p.path(),
        &default_settings(),
        Some(ACCESS_CANARY),
        &cipher,
        empty_env,
    )
    .expect("bom ok")
    .expect("expected target");
    assert_eq!(from_bom.host_id, bom_id);

    // Debug output must never contain the bearer token.
    let dbg = format!("{from_bom:?}");
    assert!(dbg.contains(DEFAULT_OFFICIAL_CONNECTORS_URL));
    assert!(dbg.contains(bom_id));
    assert!(!dbg.contains(ACCESS_CANARY));
    assert!(!dbg.contains(REFRESH_CANARY));
}

#[test]
fn strict_official_origin_allowlist_rejects_arbitrary_urls_without_downgrade() {
    let cipher = CountingXorCipher::enabled();
    let p = TempProfile::new("origin-allowlist");
    write_encrypted_account(&p, &cipher, REFRESH_CANARY);

    for bad_origin in [
        "http://connectors.kettu.sh",
        "https://connectors.kettu.sh:8443",
        "https://connectors.kettu.sh/hooks",
        "https://connectors.kettu.sh?a=1",
        "https://connectors.kettu.sh#frag",
        "https://user:pass@connectors.kettu.sh",
        "https://connectors.kettu.sh@evil.example",
        "https://connectors.kettu.sh.evil.example",
        "https://evil.connectors.kettu.sh",
        "https://connectors.kettu.sh.",
        "https://kettu.sh",
        "https://www.kettu.sh",
        "https://user-page.kettu.page",
        "http://127.0.0.1:8787",
        "https://evil.example.invalid",
        "wss://connectors.kettu.sh",
    ] {
        let vars = [("KETTU_CONNECTORS_URL", EnvVar::Text(bad_origin.into()))];
        let env = map_env(&vars);
        let res = resolve_with_cipher_and_env(
            p.path(),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            env,
        );
        assert_eq!(
            res,
            Err("operation_restricted"),
            "must reject non-allowlisted official origin {bad_origin}"
        );
        assert!(!p.path().join("bot-webhooks.json").exists());
    }

    // Non-UTF-8 KETTU_CONNECTORS_URL fails closed without downgrading to default.
    assert_eq!(
        resolve_with_cipher_and_env(
            p.path(),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            map_env(&[("KETTU_CONNECTORS_URL", EnvVar::NonUtf8)])
        ),
        Err("operation_restricted")
    );
    assert!(!p.path().join("bot-webhooks.json").exists());

    // Canonical allowlisted variants succeed and normalize to DEFAULT_OFFICIAL_CONNECTORS_URL.
    for ok_origin in [
        "",
        "   ",
        "https://connectors.kettu.sh",
        "https://connectors.kettu.sh/",
        "HTTPS://CONNECTORS.KETTU.SH:443/",
    ] {
        let vars = [("KETTU_CONNECTORS_URL", EnvVar::Text(ok_origin.into()))];
        let env = map_env(&vars);
        let target = resolve_with_cipher_and_env(
            p.path(),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            env,
        )
        .expect("allowlisted origin ok")
        .expect("expected target");
        assert_eq!(target.url, DEFAULT_OFFICIAL_CONNECTORS_URL);
    }
}

#[test]
fn preflights_own_relay_pinned_proxy_and_malformed_settings_before_side_effects() {
    let cipher = CountingXorCipher::enabled();
    let p = TempProfile::new("preflight-matrix");
    write_encrypted_account(&p, &cipher, REFRESH_CANARY);

    // Own-relay (pinned and unpinned, under hosting and remote, modern and legacy) must fail
    // closed without downgrading to official connectors or writing bot-webhooks.json.
    for cfg in [
        json!({
            "version": 1,
            "cloud": { "enabled": true },
            "hosting": {
                "officialRelay": true,
                "ownRelays": [{
                    "id": "office",
                    "enabled": true,
                    "url": "https://relay.example.invalid",
                    "pin": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                }]
            }
        }),
        json!({
            "version": 1,
            "cloud": { "enabled": true },
            "remote": {
                "officialRelay": true,
                "webhookRelayId": "lab",
                "ownRelays": [{
                    "id": "lab",
                    "enabled": true,
                    "url": "https://lab.example.invalid/"
                }]
            }
        }),
        json!({
            "version": 1,
            "cloud": { "enabled": false },
            "remote": {
                "ownRelayEnabled": true,
                "ownRelay": {
                    "url": "http://127.0.0.1:8787",
                    "pin": null
                }
            }
        }),
        json!({
            "version": 1,
            "cloud": { "enabled": true },
            "remote": {
                "relay": "own",
                "ownRelay": {
                    "url": "https://selfhosted.example.invalid",
                    "pin": "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"
                }
            }
        }),
    ] {
        assert_eq!(
            resolve_with_cipher_and_env(p.path(), &cfg, Some(ACCESS_CANARY), &cipher, empty_env),
            Err("operation_restricted")
        );
        assert!(!p.path().join("bot-webhooks.json").exists());
    }

    // Custom / sealed / direct proxies in settings fail closed before any write.
    for (proxy_cfg, expected_err) in [
        (
            json!({ "networkProxy": { "url": "http://127.0.0.1:8080", "noProxy": "" } }),
            "operation_restricted",
        ),
        (
            json!({ "networkProxy": { "sealedUrl": "c2VhbGVk", "noProxy": "" } }),
            "operation_restricted",
        ),
        (
            json!({ "networkProxy": { "mode": "direct" } }),
            "operation_restricted",
        ),
        (json!({ "networkProxy": "bad" }), "invalid_request"),
        (
            json!({ "proxy": { "mode": "custom", "url": "http://127.0.0.1:8080", "noProxy": "" } }),
            "operation_restricted",
        ),
        (
            json!({ "proxy": { "mode": "direct" } }),
            "operation_restricted",
        ),
        (
            json!({ "proxy": { "sealedUrl": "c2VhbGVk" } }),
            "operation_restricted",
        ),
    ] {
        assert_eq!(
            resolve_with_cipher_and_env(
                p.path(),
                &proxy_cfg,
                Some(ACCESS_CANARY),
                &cipher,
                empty_env
            ),
            Err(expected_err)
        );
        assert!(!p.path().join("bot-webhooks.json").exists());
    }

    // Proxy environment variables fail closed before any write.
    for var in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        assert_eq!(
            resolve_with_cipher_and_env(
                p.path(),
                &default_settings(),
                Some(ACCESS_CANARY),
                &cipher,
                map_env(&[(var, EnvVar::Text("http://127.0.0.1:7890".into()))])
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            resolve_with_cipher_and_env(
                p.path(),
                &default_settings(),
                Some(ACCESS_CANARY),
                &cipher,
                map_env(&[(var, EnvVar::NonUtf8)])
            ),
            Err("operation_restricted")
        );
        assert!(!p.path().join("bot-webhooks.json").exists());
    }

    // Malformed settings fail closed before any write.
    assert_eq!(
        resolve_with_cipher_and_env(
            p.path(),
            &json!({ "version": 2 }),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Err("unsupported_version")
    );
    for bad in [
        json!("bad"),
        json!({ "unread": true }),
        json!({ "cloud": "bad" }),
        json!({ "onboarding": { "done": "yes" } }),
        json!({ "hosting": "bad" }),
        json!({ "remote": { "webhookRelayId": "BAD_UPPER" } }),
        json!({ "remote": { "ownRelays": ["not-an-object"] } }),
    ] {
        assert_eq!(
            resolve_with_cipher_and_env(p.path(), &bad, Some(ACCESS_CANARY), &cipher, empty_env),
            Err("invalid_request")
        );
        assert!(!p.path().join("bot-webhooks.json").exists());
    }

    // Explicit environment/off proxy settings and unmatched webhookRelayId do not block official route.
    let clean_cfg = json!({
        "version": 1,
        "cloud": { "enabled": true },
        "networkProxy": { "mode": "environment" },
        "proxy": { "mode": "off" },
        "hosting": {
            "officialRelay": true,
            "webhookRelayId": "missing-relay",
            "ownRelays": [{ "id": "office", "enabled": true, "url": "https://relay.example.invalid" }]
        }
    });
    let target = resolve_with_cipher_and_env(
        p.path(),
        &clean_cfg,
        Some(ACCESS_CANARY),
        &cipher,
        empty_env,
    )
    .expect("clean config ok")
    .expect("expected target");
    assert_eq!(target.url, DEFAULT_OFFICIAL_CONNECTORS_URL);
}

#[test]
fn protects_credentials_and_refuses_restricted_paths_without_mutating_disk() {
    let cipher = CountingXorCipher::enabled();

    // Unavailable or wrong OS cipher fails closed without writing bot-webhooks.json.
    let p_enc = TempProfile::new("cipher-protect");
    write_encrypted_account(&p_enc, &cipher, REFRESH_CANARY);
    for (bad_cipher, expected_err) in [
        (CountingXorCipher::disabled(), "operation_restricted"),
        (CountingXorCipher::wrong_key(), "request_failed"),
    ] {
        assert_eq!(
            resolve_with_cipher_and_env(
                p_enc.path(),
                &default_settings(),
                Some(ACCESS_CANARY),
                &bad_cipher,
                empty_env
            ),
            Err(expected_err)
        );
        assert!(!p_enc.path().join("bot-webhooks.json").exists());
    }

    // Corrupt or newer-version account.json fails closed without quarantining or writing.
    let p_corrupt = TempProfile::new("corrupt-account");
    p_corrupt.write("remote/account.json", "{not-json");
    assert_eq!(
        resolve_with_cipher_and_env(
            p_corrupt.path(),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Err("request_failed")
    );
    assert_eq!(
        fs::read_to_string(p_corrupt.path().join("remote/account.json")).expect("unchanged"),
        "{not-json"
    );
    assert!(!p_corrupt.path().join("bot-webhooks.json").exists());

    // Malformed access tokens fail closed without writing bot-webhooks.json.
    for bad_token in ["", "   ", "has space", "line\nbreak", "nul\0byte"] {
        assert_eq!(
            resolve_with_cipher_and_env(
                p_enc.path(),
                &default_settings(),
                Some(bad_token),
                &cipher,
                empty_env
            ),
            Err("invalid_request")
        );
        assert!(!p_enc.path().join("bot-webhooks.json").exists());
    }

    // Relative, empty, NUL, and non-directory profile paths fail closed.
    assert_eq!(
        resolve_with_cipher_and_env(
            Path::new("relative/profile"),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Err("invalid_path")
    );
    assert_eq!(
        resolve_with_cipher_and_env(
            Path::new(""),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Err("invalid_path")
    );
    let p_file = TempProfile::new("profile-is-file");
    p_file.write("not-a-dir", "x");
    assert_eq!(
        resolve_with_cipher_and_env(
            &p_file.path().join("not-a-dir"),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Err("operation_restricted")
    );

    // Poisoned remote/account.json.tmp sibling (directory) fails closed without side effects.
    let p_acct_tmp = TempProfile::new("account-tmp-dir");
    write_encrypted_account(&p_acct_tmp, &cipher, REFRESH_CANARY);
    fs::create_dir(p_acct_tmp.path().join("remote/account.json.tmp")).expect("dir tmp");
    assert_eq!(
        resolve_with_cipher_and_env(
            p_acct_tmp.path(),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Err("operation_restricted")
    );
    assert!(!p_acct_tmp.path().join("bot-webhooks.json").exists());

    // Poisoned bot-webhooks.json.tmp sibling (directory) fails closed without writing.
    let p_hook_tmp = TempProfile::new("hook-tmp-dir");
    write_encrypted_account(&p_hook_tmp, &cipher, REFRESH_CANARY);
    fs::create_dir(p_hook_tmp.path().join("bot-webhooks.json.tmp")).expect("hook tmp dir");
    assert_eq!(
        resolve_with_cipher_and_env(
            p_hook_tmp.path(),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Err("operation_restricted")
    );
    assert!(!p_hook_tmp.path().join("bot-webhooks.json").exists());

    // Oversized bot-webhooks.json fails closed without clobbering it.
    let p_big = TempProfile::new("oversized-host-file");
    write_encrypted_account(&p_big, &cipher, REFRESH_CANARY);
    let oversized = "x".repeat(20 * 1024);
    p_big.write("bot-webhooks.json", &oversized);
    assert_eq!(
        resolve_with_cipher_and_env(
            p_big.path(),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        fs::read_to_string(p_big.path().join("bot-webhooks.json")).expect("preserved"),
        oversized
    );

    // Hardlinked bot-webhooks.json (nlink == 2) fails closed without overwriting.
    let p_hard = TempProfile::new("hardlink-host-file");
    write_encrypted_account(&p_hard, &cipher, REFRESH_CANARY);
    let external = p_hard.path().join("external-sentinel.json");
    fs::write(&external, r#"{"hostId":"my-laptop"}"#).expect("write sentinel");
    fs::hard_link(&external, p_hard.path().join("bot-webhooks.json")).expect("hard link");
    assert_eq!(
        resolve_with_cipher_and_env(
            p_hard.path(),
            &default_settings(),
            Some(ACCESS_CANARY),
            &cipher,
            empty_env
        ),
        Err("operation_restricted")
    );
    assert_eq!(
        fs::read_to_string(&external).expect("sentinel intact"),
        r#"{"hostId":"my-laptop"}"#
    );

    // Symlinked bot-webhooks.json fails closed on Unix (and Windows when permitted).
    #[cfg(unix)]
    {
        let p_sym = TempProfile::new("symlink-host-file");
        write_encrypted_account(&p_sym, &cipher, REFRESH_CANARY);
        let outside = p_sym.path().join("outside.json");
        fs::write(&outside, r#"{"hostId":"outside"}"#).expect("write outside");
        std::os::unix::fs::symlink(&outside, p_sym.path().join("bot-webhooks.json"))
            .expect("symlink");
        assert_eq!(
            resolve_with_cipher_and_env(
                p_sym.path(),
                &default_settings(),
                Some(ACCESS_CANARY),
                &cipher,
                empty_env
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            fs::read_to_string(&outside).expect("outside intact"),
            r#"{"hostId":"outside"}"#
        );
    }
}

#[test]
fn composes_with_inbound_gate_for_authorized_entry_ids() {
    let cipher = CountingXorCipher::enabled();
    let p = TempProfile::new("compose-gate");
    write_encrypted_account(&p, &cipher, REFRESH_CANARY);
    p.write_json(
        "bots/bot-comp01/bot.json",
        &json!({
            "id": "bot-comp01",
            "name": "Target Compose Bot",
            "handle": "target-compose",
            "description": "Tests caller composition of InboundGate and Target",
            "avatar": { "kind": "preset", "preset": "fox", "palette": "indigo" },
            "agentId": "claude-code",
            "model": "claude-sonnet-4-5",
            "effort": "high",
            "grants": [],
            "limitsVersion": 2,
            "grantsVersion": 1,
            "limits": {
                "maxConcurrent": null,
                "maxDaily": null,
                "timeLimitMinutes": null,
                "maxUnattendedRounds": null
            },
            "paused": false,
            "mainSessionId": null,
            "chats": [],
            "webhooks": [{
                "id": ENTRY_SIG,
                "name": "Open Hook",
                "instruction": "Handle event",
                "enabled": true,
                "authMode": "none"
            }],
            "createdAt": 1_780_000_000_000_i64,
            "updatedAt": 1_780_000_000_000_i64
        }),
    );

    let gate = match preflight_with_cipher(p.path(), &default_settings(), &cipher)
        .expect("inbound preflight")
    {
        InboundPreflight::Ready(gate) => gate,
        other => panic!("expected Ready gate, got {other:?}"),
    };
    let target: Target = resolve_with_cipher_and_env(
        p.path(),
        &default_settings(),
        Some(ACCESS_CANARY),
        &cipher,
        empty_env,
    )
    .expect("resolve ok")
    .expect("expected target");

    assert_eq!(gate.enabled_entry_ids(), vec![ENTRY_SIG]);
    assert_eq!(target.url, DEFAULT_OFFICIAL_CONNECTORS_URL);
    assert_eq!(target.token, ACCESS_CANARY);
    assert!(is_valid_webhook_host_id(&target.host_id));
}
