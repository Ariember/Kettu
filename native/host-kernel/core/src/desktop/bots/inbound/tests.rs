use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::desktop::account::vault::CredentialCipher;

use super::{
    Admission, AdmittedWebhook, DeliveryGate, DeliveryOutcome, GITHUB_WEBHOOK_SEEN_MS,
    InboundConfig, InboundGate, InboundPreflight, InboundRequest, MAX_BODY_BYTES,
    MAX_SIGNED_WEBHOOK_SEEN, WEBHOOK_SEEN_MS, WEBHOOK_SIGNATURE_WINDOW_MS, WebhookAuthMode,
    WebhookIngress, parse_signed_webhook_seen, preflight_with_cipher, signed_webhook_dedup_for,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

// 2026-06-15T12:00:00Z
const NOW_MS: i64 = 1_781_524_800_000;
const NOW_SECS: i64 = NOW_MS / 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

const ENTRY_SIG: &str = "wh_entry_sig_0123456789";
const ENTRY_TOK: &str = "wh_entry_tok_0123456789";
const ENTRY_NONE: &str = "wh_entry_none_012345678";
const TEST_SECRET: &str = "whsec_synthetic_canary_only_0123456789abcdef";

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

    fn wrong_key() -> Self {
        Self {
            available: true,
            tag: 0xa5,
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

struct TempProfile {
    dir: PathBuf,
}

impl TempProfile {
    fn new(label: &str) -> Self {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kettu-bots-inbound-test-{}-{}-{}",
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

/// Independent RFC 2104 HMAC-SHA256 implementation for test vectors.
fn test_hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        k_block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn kettu_sig(secret: &str, ts_secs: i64, body: &[u8]) -> String {
    let mut msg = format!("{ts_secs}.").into_bytes();
    msg.extend_from_slice(body);
    format!(
        "sha256={}",
        hex_lower(&test_hmac_sha256(secret.as_bytes(), &msg))
    )
}

fn github_sig(secret: &str, body: &[u8]) -> String {
    format!(
        "sha256={}",
        hex_lower(&test_hmac_sha256(secret.as_bytes(), body))
    )
}

fn gitee_sig(secret: &str, ts_str: &str) -> String {
    let msg = format!("{ts_str}\n{secret}");
    STANDARD.encode(test_hmac_sha256(secret.as_bytes(), msg.as_bytes()))
}

fn write_signed_in_account(profile: &TempProfile) {
    profile.write_json(
        "remote/account.json",
        &json!({
            "version": 1,
            "token": "synthetic-account-token-canary",
            "subscription": "active",
            "encrypted": false,
            "plainText": true,
            "profile": {
                "id": "acct-test-01",
                "email": "tester@example.invalid"
            }
        }),
    );
}

fn write_sealed_webhook_secrets(
    profile: &TempProfile,
    secrets: &Value,
    cipher: &dyn CredentialCipher,
) {
    let contents = json!({
        "values": {},
        "oauth": {},
        "agentEnv": {},
        "botWebhookSecrets": secrets
    });
    let bytes = serde_json::to_vec(&contents).expect("serialize secrets");
    let sealed = cipher.encrypt(&bytes).expect("encrypt test secrets");
    profile.write_json(
        "market-keys.json",
        &json!({
            "version": 3,
            "encrypted": true,
            "contents": STANDARD.encode(sealed)
        }),
    );
}

fn write_plain_webhook_secrets(profile: &TempProfile, secrets: &Value) {
    profile.write_json(
        "market-keys.json",
        &json!({
            "version": 3,
            "encrypted": false,
            "contents": {
                "values": {},
                "oauth": {},
                "agentEnv": {},
                "botWebhookSecrets": secrets
            }
        }),
    );
}

fn valid_bot_json(id: &str, name: &str, handle: &str, webhooks: Value) -> Value {
    json!({
        "id": id,
        "name": name,
        "handle": handle,
        "description": "Webhook test bot",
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
        "webhooks": webhooks,
        "createdAt": NOW_MS - 40 * DAY_MS,
        "updatedAt": NOW_MS - 40 * DAY_MS
    })
}

fn default_settings() -> Value {
    json!({
        "version": 1,
        "onboarding": { "done": true, "step": "done" },
        "cloud": { "enabled": true },
        "remote": { "officialRelay": true }
    })
}

fn ready_gate(
    profile: &TempProfile,
    settings: &Value,
    cipher: &dyn CredentialCipher,
) -> InboundGate {
    match preflight_with_cipher(profile.path(), settings, cipher).expect("preflight") {
        InboundPreflight::Ready(gate) => gate,
        other => panic!("expected Ready gate, got {other:?}"),
    }
}

fn expect_admitted(adm: Admission) -> AdmittedWebhook {
    match adm {
        Admission::Admitted(w) => w,
        other => panic!("expected Admitted, got {other:?}"),
    }
}

fn hdrs(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn make_req(
    delivery_id: &str,
    entry_id: &str,
    headers: BTreeMap<String, String>,
    query: Option<&str>,
    body: &[u8],
) -> InboundRequest {
    InboundRequest::from_parts(
        delivery_id.to_owned(),
        entry_id.to_owned(),
        "POST",
        headers,
        query.map(str::to_owned),
        body.to_vec(),
        NOW_MS,
    )
    .expect("valid request")
}

#[test]
fn connector_frame_parsing_limits_and_non_webhook_frames() {
    // Non-webhook control frames are ignored without error.
    assert_eq!(
        InboundRequest::parse_connector_frame(r#"{"type":"welcome"}"#),
        Ok(None)
    );
    assert_eq!(
        InboundRequest::parse_connector_frame(
            r#"{"type":"webhooks_result","entryIds":[],"taken":[]}"#
        ),
        Ok(None)
    );
    assert_eq!(
        InboundRequest::parse_connector_frame("not-json"),
        Err("invalid_connector_frame")
    );
    assert_eq!(
        InboundRequest::parse_connector_frame(r#"{"type":123}"#),
        Err("invalid_connector_frame")
    );

    // Valid PUT/PATCH/POST frame with mixed-case headers, leading '?' query, and raw body.
    let raw_body = br#"{"status":"ok","n":7}"#;
    for method in ["POST", "PUT", "PATCH"] {
        let frame = json!({
            "type": "webhook",
            "deliveryId": "wh_0d5c3c6a-3c1e-4d5e-9f00-1a2b3c4d5e6f",
            "entryId": ENTRY_SIG,
            "method": method,
            "headers": {
                "Content-Type": "application/json",
                "X-Custom-Env": "staging"
            },
            "query": "?env=prod&branch=main",
            "bodyBase64": STANDARD.encode(raw_body),
            "receivedAt": NOW_MS
        });
        let req = InboundRequest::parse_connector_frame(&frame.to_string())
            .expect("valid webhook frame")
            .expect("some request");
        assert_eq!(req.delivery_id(), "wh_0d5c3c6a-3c1e-4d5e-9f00-1a2b3c4d5e6f");
        assert_eq!(req.entry_id(), ENTRY_SIG);
        assert_eq!(req.body(), raw_body);
    }

    // Exact boundary limits succeed: 64 KiB body, 64 headers, 8192 header chars, 4096 query chars.
    let exact_body = vec![b'x'; MAX_BODY_BYTES];
    let exact_frame = json!({
        "type": "webhook",
        "deliveryId": "wh_exact-1",
        "entryId": ENTRY_SIG,
        "method": "POST",
        "headers": { "x-pad": "a".repeat(8192 - 5) },
        "query": "q".repeat(4096),
        "bodyBase64": STANDARD.encode(&exact_body),
        "receivedAt": -50
    });
    let parsed_exact = InboundRequest::parse_connector_frame(&exact_frame.to_string())
        .expect("exact limits")
        .expect("some");
    assert_eq!(parsed_exact.body().len(), MAX_BODY_BYTES);

    let mut sixty_four_headers = BTreeMap::new();
    for i in 0..64 {
        sixty_four_headers.insert(format!("x-h-{i:02}"), "1".to_owned());
    }
    assert!(
        InboundRequest::from_parts(
            "wh_h64".into(),
            ENTRY_SIG.into(),
            "POST",
            sixty_four_headers.clone(),
            Some("?".into()),
            Vec::new(),
            NOW_MS,
        )
        .is_ok()
    );

    // Exceeding any single wire contract bound fails closed.
    let mut sixty_five_headers = sixty_four_headers;
    sixty_five_headers.insert("x-h-64".into(), "1".into());
    assert_eq!(
        InboundRequest::from_parts(
            "wh_h65".into(),
            ENTRY_SIG.into(),
            "POST",
            sixty_five_headers,
            None,
            Vec::new(),
            NOW_MS,
        ),
        Err("invalid_webhook_request")
    );

    let bad_cases: Vec<Value> = vec![
        json!({ "deliveryId": "nope" }),
        json!({ "deliveryId": "wh_bad_underscore" }),
        json!({ "deliveryId": format!("wh_{}", "a".repeat(65)) }),
        json!({ "entryId": "too_short_15chr" }),
        json!({ "entryId": "a".repeat(65) }),
        json!({ "entryId": "bad entry id with spaces" }),
        json!({ "method": "GET" }),
        json!({ "method": "post" }),
        json!({ "bodyBase64": "%%%not-base64%%%" }),
        json!({ "bodyBase64": STANDARD.encode(vec![b'x'; MAX_BODY_BYTES + 1]) }),
        json!({ "bodyBase64": "A".repeat(96 * 1024 + 4) }),
        json!({ "query": "a".repeat(4097) }),
        json!({ "query": 123 }),
        json!({ "query": Value::Null }),
        json!({ "headers": { "x-num": 42 } }),
        json!({ "headers": { "x-big": "a".repeat(8192) } }),
    ];
    for patch in bad_cases {
        let mut frame = json!({
            "type": "webhook",
            "deliveryId": "wh_1",
            "entryId": ENTRY_SIG,
            "method": "POST",
            "headers": {},
            "bodyBase64": "",
            "receivedAt": NOW_MS
        });
        for (k, v) in patch.as_object().unwrap() {
            frame[k] = v.clone();
        }
        assert_eq!(
            InboundRequest::parse_connector_frame(&frame.to_string()),
            Err("invalid_webhook_frame"),
            "expected rejection for patch {patch}"
        );
    }
}

#[test]
fn inbound_config_routing_and_preflight_dormant_or_unsupported_states() {
    let cipher = TestXorCipher::enabled();

    // Missing profile directory -> DormantNoWebhooks, no direct HTTP.
    let missing = std::env::temp_dir().join(format!(
        "kettu-inbound-missing-{}-{}",
        std::process::id(),
        TEST_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&missing);
    let cfg_missing = InboundConfig::parse(&missing, &default_settings()).expect("missing cfg");
    assert!(!cfg_missing.direct_http_supported);
    assert_eq!(cfg_missing.ingress, WebhookIngress::None);
    assert_eq!(
        preflight_with_cipher(&missing, &default_settings(), &cipher),
        Ok(InboundPreflight::DormantNoWebhooks(cfg_missing))
    );

    // Non-directory profile path fails closed with operation_restricted.
    let p_file = TempProfile::new("not-a-dir");
    p_file.write("not-dir", "x");
    assert_eq!(
        InboundConfig::parse(&p_file.path().join("not-dir"), &default_settings()),
        Err("operation_restricted")
    );

    // Malformed settings fail closed with invalid_request or unsupported_version.
    let p = TempProfile::new("config-matrix");
    write_signed_in_account(&p);
    assert_eq!(
        InboundConfig::parse(p.path(), &json!({ "version": 2 })),
        Err("unsupported_version")
    );
    for bad in [
        json!("bad"),
        json!({ "unread": true }),
        json!({ "remote": "bad" }),
        json!({ "onboarding": { "done": "yes" } }),
        json!({ "remote": { "webhookRelayId": "BAD_UPPER" } }),
        json!({ "remote": { "ownRelays": ["not-an-object"] } }),
    ] {
        assert_eq!(InboundConfig::parse(p.path(), &bad), Err("invalid_request"));
    }

    // Onboarding gating and cloud.enabled gating.
    let cfg_incomplete = InboundConfig::parse(
        p.path(),
        &json!({ "onboarding": { "done": false, "step": "welcome" }, "cloud": { "enabled": true } }),
    )
    .expect("incomplete onboarding");
    assert_eq!(cfg_incomplete.ingress, WebhookIngress::None);

    let cfg_signin_step = InboundConfig::parse(
        p.path(),
        &json!({ "onboarding": { "done": false, "step": "sign-in" }, "cloud": { "enabled": true } }),
    )
    .expect("sign-in step");
    assert_eq!(cfg_signin_step.ingress, WebhookIngress::OfficialConnectors);

    let cfg_cloud_off = InboundConfig::parse(
        p.path(),
        &json!({ "onboarding": { "done": true }, "cloud": { "enabled": false } }),
    )
    .expect("cloud off");
    assert_eq!(cfg_cloud_off.ingress, WebhookIngress::None);

    // Self-hosted relay routing variants (ownRelays array, webhookRelayId scoping, credentials rejected).
    let cfg_both = InboundConfig::parse(
        p.path(),
        &json!({
            "onboarding": { "done": true },
            "cloud": { "enabled": true },
            "remote": {
                "officialRelay": true,
                "ownRelays": [{ "id": "relay-1", "enabled": true, "url": "https://relay.example.invalid/" }]
            }
        }),
    )
    .expect("both");
    assert_eq!(cfg_both.ingress, WebhookIngress::OfficialOrOwnRelay);

    let cfg_own_only = InboundConfig::parse(
        p.path(),
        &json!({
            "onboarding": { "done": true },
            "cloud": { "enabled": true },
            "remote": {
                "officialRelay": false,
                "webhookRelayId": "relay-1",
                "ownRelays": [
                    { "id": "relay-1", "enabled": true, "url": "https://relay.example.invalid" },
                    { "id": "relay-bad", "enabled": true, "url": "https://user:pass@bad.example.invalid" }
                ]
            }
        }),
    )
    .expect("own only");
    assert_eq!(cfg_own_only.ingress, WebhookIngress::OwnRelay);

    // Scoped webhookRelayId targeting an invalid/unmatched relay falls back to official connectors.
    let cfg_unmatched_scope = InboundConfig::parse(
        p.path(),
        &json!({
            "onboarding": { "done": true },
            "cloud": { "enabled": true },
            "remote": {
                "officialRelay": true,
                "webhookRelayId": "missing-relay",
                "ownRelays": [
                    { "id": "relay-1", "enabled": true, "url": "https://relay.example.invalid" }
                ]
            }
        }),
    )
    .expect("unmatched scope");
    assert_eq!(
        cfg_unmatched_scope.ingress,
        WebhookIngress::OfficialConnectors
    );

    // Legacy ownRelayEnabled fallback when ownRelays is omitted.
    let cfg_legacy_own = InboundConfig::parse(
        p.path(),
        &json!({
            "onboarding": { "done": true },
            "cloud": { "enabled": false },
            "remote": {
                "ownRelayEnabled": true,
                "ownRelay": { "url": "http://127.0.0.1:8787" }
            }
        }),
    )
    .expect("legacy own");
    assert_eq!(cfg_legacy_own.ingress, WebhookIngress::OwnRelay);

    // Disabled webhooks -> DormantDisabled.
    p.write_json(
        "bots/bot-dorm01/bot.json",
        &valid_bot_json(
            "bot-dorm01",
            "Dormant",
            "dormant",
            json!([{
                "id": ENTRY_SIG,
                "name": "Off Hook",
                "instruction": "Do nothing",
                "enabled": false,
                "authMode": "signature"
            }]),
        ),
    );
    assert_eq!(
        preflight_with_cipher(p.path(), &default_settings(), &cipher),
        Ok(InboundPreflight::DormantDisabled(InboundConfig {
            direct_http_supported: false,
            ingress: WebhookIngress::OfficialConnectors,
        }))
    );

    // Enable webhook -> DormantNoRoute when cloud is off, Unsupported when own relay is active.
    p.write_json(
        "bots/bot-dorm01/bot.json",
        &valid_bot_json(
            "bot-dorm01",
            "Active",
            "active",
            json!([{
                "id": ENTRY_SIG,
                "name": "Active Hook",
                "instruction": "Review PR",
                "enabled": true,
                "authMode": "signature"
            }]),
        ),
    );
    assert_eq!(
        preflight_with_cipher(
            p.path(),
            &json!({ "onboarding": { "done": true }, "cloud": { "enabled": false } }),
            &cipher
        ),
        Ok(InboundPreflight::DormantNoRoute(InboundConfig {
            direct_http_supported: false,
            ingress: WebhookIngress::None,
        }))
    );
    assert_eq!(
        preflight_with_cipher(
            p.path(),
            &json!({
                "onboarding": { "done": true },
                "cloud": { "enabled": true },
                "remote": {
                    "officialRelay": true,
                    "ownRelays": [{ "id": "relay-1", "enabled": true, "url": "https://relay.example.invalid" }]
                }
            }),
            &cipher
        ),
        Ok(InboundPreflight::Unsupported(
            "own_relay_capability_unprobed"
        ))
    );

    // Encrypted secret store with unavailable or wrong cipher fails preflight for auth-bearing hooks.
    write_sealed_webhook_secrets(&p, &json!({ ENTRY_SIG: TEST_SECRET }), &cipher);
    assert_eq!(
        preflight_with_cipher(p.path(), &default_settings(), &TestXorCipher::disabled()),
        Ok(InboundPreflight::Unsupported("secret_store_unavailable"))
    );
    assert_eq!(
        preflight_with_cipher(p.path(), &default_settings(), &TestXorCipher::wrong_key()),
        Ok(InboundPreflight::Unsupported("secret_store_unavailable"))
    );

    // authMode "none" does not require the secret store during preflight.
    let p_none = TempProfile::new("none-preflight");
    write_signed_in_account(&p_none);
    write_sealed_webhook_secrets(&p_none, &json!({ ENTRY_SIG: TEST_SECRET }), &cipher);
    p_none.write_json(
        "bots/bot-none01/bot.json",
        &valid_bot_json(
            "bot-none01",
            "Open",
            "open",
            json!([{
                "id": ENTRY_NONE,
                "name": "Open Hook",
                "instruction": "Log event",
                "enabled": true,
                "authMode": "none"
            }]),
        ),
    );
    let gate_none = ready_gate(&p_none, &default_settings(), &TestXorCipher::disabled());
    assert_eq!(gate_none.enabled_entry_ids(), vec![ENTRY_NONE]);

    // Duplicate entry_id across two bots -> Unsupported("duplicate_entry_id").
    let p_dup = TempProfile::new("dup-entry");
    write_signed_in_account(&p_dup);
    for bot_id in ["bot-dupa01", "bot-dupb02"] {
        p_dup.write_json(
            &format!("bots/{bot_id}/bot.json"),
            &valid_bot_json(
                bot_id,
                bot_id,
                bot_id,
                json!([{
                    "id": ENTRY_SIG,
                    "name": "Dup",
                    "instruction": "Run",
                    "enabled": true
                }]),
            ),
        );
    }
    assert_eq!(
        preflight_with_cipher(p_dup.path(), &default_settings(), &cipher),
        Ok(InboundPreflight::Unsupported("duplicate_entry_id"))
    );

    // Legacy bot requiring migration -> Unsupported("bot_requires_migration").
    let p_mig = TempProfile::new("legacy-bot");
    write_signed_in_account(&p_mig);
    let mut legacy = valid_bot_json("bot-migr01", "Legacy", "legacy", json!([]));
    legacy["limitsVersion"] = json!(1);
    p_mig.write_json("bots/bot-migr01/bot.json", &legacy);
    assert_eq!(
        preflight_with_cipher(p_mig.path(), &default_settings(), &cipher),
        Ok(InboundPreflight::Unsupported("bot_requires_migration"))
    );
}

#[test]
fn hmac_signatures_timestamps_and_strict_kettu_binding() {
    let cipher = TestXorCipher::enabled();
    let p = TempProfile::new("auth-hmac");
    write_signed_in_account(&p);
    // Secret longer than 64 bytes exercises SHA-256 key-folding in RFC 2104 HMAC.
    let long_secret = "whsec_long_key_".to_owned() + &"k".repeat(70);
    write_sealed_webhook_secrets(
        &p,
        &json!({
            ENTRY_SIG: TEST_SECRET,
            ENTRY_TOK: long_secret
        }),
        &cipher,
    );
    p.write_json(
        "bots/bot-auth01/bot.json",
        &valid_bot_json(
            "bot-auth01",
            "AuthBot",
            "authbot",
            json!([
                {
                    "id": ENTRY_SIG,
                    "name": "Sig Hook",
                    "instruction": "Handle signed call",
                    "enabled": true,
                    "authMode": "signature"
                },
                {
                    "id": ENTRY_TOK,
                    "name": "Tok Hook",
                    "instruction": "Handle token call",
                    "enabled": true,
                    "authMode": "token",
                    "authHeader": "X-Custom-Gate"
                },
                {
                    "id": ENTRY_NONE,
                    "name": "None Hook",
                    "instruction": "Handle open call",
                    "enabled": true,
                    "authMode": "none"
                }
            ]),
        ),
    );

    let mut gate = ready_gate(&p, &default_settings(), &cipher);
    assert_eq!(
        gate.enabled_entry_ids(),
        vec![ENTRY_NONE, ENTRY_SIG, ENTRY_TOK]
    );
    assert_eq!(
        gate.config(),
        InboundConfig {
            direct_http_supported: false,
            ingress: WebhookIngress::OfficialConnectors,
        }
    );

    let body = br#"{"event":"push","run":42}"#;

    // 1. Kettu HMAC: exact -5m and +5m boundaries succeed; 1ms past fails.
    for delta_secs in [0i64, -300, 300] {
        let ts = NOW_SECS + delta_secs;
        let req = make_req(
            "wh_kettu-ok",
            ENTRY_SIG,
            hdrs(&[
                ("x-kettu-timestamp", &ts.to_string()),
                (
                    "x-kettu-signature",
                    &kettu_sig(TEST_SECRET, ts, body).to_ascii_uppercase(),
                ),
            ]),
            None,
            body,
        );
        let adm = expect_admitted(
            gate.admit_with_cipher(p.path(), &req, NOW_MS, &cipher)
                .unwrap(),
        );
        assert_eq!(adm.auth_kind, "kettu");
        assert_eq!(adm.bot_id, "bot-auth01");
    }

    // 1 ms beyond exact 5-minute window fails both in the past and future.
    let past_ts = NOW_SECS - 300;
    let req_past = make_req(
        "wh_kettu-past",
        ENTRY_SIG,
        hdrs(&[
            ("x-kettu-timestamp", &past_ts.to_string()),
            ("x-kettu-signature", &kettu_sig(TEST_SECRET, past_ts, body)),
        ]),
        None,
        body,
    );
    assert_eq!(
        gate.admit_with_cipher(p.path(), &req_past, NOW_MS + 1, &cipher),
        Ok(Admission::InvalidSignature)
    );

    let future_ts = NOW_SECS + 300;
    let req_future = make_req(
        "wh_kettu-future",
        ENTRY_SIG,
        hdrs(&[
            ("x-kettu-timestamp", &future_ts.to_string()),
            (
                "x-kettu-signature",
                &kettu_sig(TEST_SECRET, future_ts, body),
            ),
        ]),
        None,
        body,
    );
    assert_eq!(
        gate.admit_with_cipher(p.path(), &req_future, NOW_MS - 1, &cipher),
        Ok(Admission::InvalidSignature)
    );

    // Malformed Kettu timestamp, tampered body, or missing companion header -> InvalidSignature.
    for bad_hdrs in [
        hdrs(&[
            ("x-kettu-timestamp", &format!("{NOW_SECS}.5")),
            ("x-kettu-signature", &kettu_sig(TEST_SECRET, NOW_SECS, body)),
        ]),
        hdrs(&[("x-kettu-signature", &kettu_sig(TEST_SECRET, NOW_SECS, body))]),
        hdrs(&[("x-kettu-timestamp", &NOW_SECS.to_string())]),
        hdrs(&[
            ("x-kettu-timestamp", &NOW_SECS.to_string()),
            (
                "x-kettu-signature",
                &kettu_sig(TEST_SECRET, NOW_SECS, b"tampered"),
            ),
        ]),
    ] {
        let req = make_req("wh_kettu-bad", ENTRY_SIG, bad_hdrs, None, body);
        assert_eq!(
            gate.admit_with_cipher(p.path(), &req, NOW_MS, &cipher),
            Ok(Admission::InvalidSignature)
        );
    }

    // Strict Kettu binding: expired Kettu headers cannot fall back to valid GitHub HMAC or static token.
    let stale_ts = NOW_SECS - 600;
    let no_gh_fallback = make_req(
        "wh_no-gh-fallback",
        ENTRY_SIG,
        hdrs(&[
            ("x-kettu-timestamp", &stale_ts.to_string()),
            ("x-kettu-signature", &kettu_sig(TEST_SECRET, stale_ts, body)),
            ("x-hub-signature-256", &github_sig(TEST_SECRET, body)),
        ]),
        None,
        body,
    );
    assert_eq!(
        gate.admit_with_cipher(p.path(), &no_gh_fallback, NOW_MS, &cipher),
        Ok(Admission::InvalidSignature)
    );

    let no_tok_fallback = make_req(
        "wh_no-tok-fallback",
        ENTRY_TOK,
        hdrs(&[
            ("x-kettu-timestamp", &stale_ts.to_string()),
            (
                "x-kettu-signature",
                &kettu_sig(&long_secret, stale_ts, body),
            ),
            ("x-codeup-token", &long_secret),
        ]),
        None,
        body,
    );
    assert_eq!(
        gate.admit_with_cipher(p.path(), &no_tok_fallback, NOW_MS, &cipher),
        Ok(Admission::InvalidSignature)
    );

    // 2. GitHub HMAC (including >64-byte key on ENTRY_TOK).
    let gh_ok = make_req(
        "wh_gh-ok",
        ENTRY_TOK,
        hdrs(&[(
            "x-hub-signature-256",
            &github_sig(&long_secret, body).to_ascii_uppercase(),
        )]),
        None,
        body,
    );
    assert_eq!(
        expect_admitted(
            gate.admit_with_cipher(p.path(), &gh_ok, NOW_MS, &cipher)
                .unwrap()
        )
        .auth_kind,
        "github"
    );

    let gh_bad = make_req(
        "wh_gh-bad",
        ENTRY_SIG,
        hdrs(&[("x-hub-signature-256", &github_sig("wrong-secret", body))]),
        None,
        body,
    );
    assert_eq!(
        gate.admit_with_cipher(p.path(), &gh_bad, NOW_MS, &cipher),
        Ok(Admission::InvalidSignature)
    );

    // 3. Gitee HMAC: both 13-digit ms and 10-digit sec timestamps within +/-5m succeed.
    for ts_str in [
        NOW_MS.to_string(),
        (NOW_MS - WEBHOOK_SIGNATURE_WINDOW_MS).to_string(),
        (NOW_MS + WEBHOOK_SIGNATURE_WINDOW_MS).to_string(),
        NOW_SECS.to_string(),
    ] {
        let req = make_req(
            "wh_gitee-ok",
            ENTRY_SIG,
            hdrs(&[
                ("x-gitee-timestamp", &ts_str),
                ("x-gitee-token", &gitee_sig(TEST_SECRET, &ts_str)),
            ]),
            None,
            body,
        );
        assert_eq!(
            expect_admitted(
                gate.admit_with_cipher(p.path(), &req, NOW_MS, &cipher)
                    .unwrap()
            )
            .auth_kind,
            "gitee"
        );
    }

    let gitee_stale_ts = (NOW_MS - WEBHOOK_SIGNATURE_WINDOW_MS - 1).to_string();
    let gitee_stale = make_req(
        "wh_gitee-stale",
        ENTRY_SIG,
        hdrs(&[
            ("x-gitee-timestamp", &gitee_stale_ts),
            ("x-gitee-token", &gitee_sig(TEST_SECRET, &gitee_stale_ts)),
        ]),
        None,
        body,
    );
    assert_eq!(
        gate.admit_with_cipher(p.path(), &gitee_stale, NOW_MS, &cipher),
        Ok(Admission::InvalidSignature)
    );

    // 4. Static token auth rejected in signature mode, accepted in token mode (custom, platform, bearer, query).
    let sig_mode_token = make_req(
        "wh_sig-rejects-tok",
        ENTRY_SIG,
        hdrs(&[("x-codeup-token", TEST_SECRET)]),
        None,
        body,
    );
    assert_eq!(
        gate.admit_with_cipher(p.path(), &sig_mode_token, NOW_MS, &cipher),
        Ok(Admission::InvalidSignature)
    );

    for (hname, hval) in [
        ("x-custom-gate", long_secret.as_str()),
        ("x-codeup-token", long_secret.as_str()),
        ("x-gitlab-token", long_secret.as_str()),
        ("authorization", &format!("bEaReR  {long_secret}")),
    ] {
        let req = make_req("wh_tok-hdr", ENTRY_TOK, hdrs(&[(hname, hval)]), None, body);
        assert_eq!(
            expect_admitted(
                gate.admit_with_cipher(p.path(), &req, NOW_MS, &cipher)
                    .unwrap()
            )
            .auth_kind,
            "token_header"
        );
    }

    let tok_query = make_req(
        "wh_tok-qry",
        ENTRY_TOK,
        BTreeMap::new(),
        Some(&format!("env=prod&kettu_token={long_secret}")),
        body,
    );
    assert_eq!(
        expect_admitted(
            gate.admit_with_cipher(p.path(), &tok_query, NOW_MS, &cipher)
                .unwrap()
        )
        .auth_kind,
        "token_query"
    );

    // 5. None auth mode admits with no headers or secret.
    let none_req = make_req("wh_none-ok", ENTRY_NONE, BTreeMap::new(), None, body);
    assert_eq!(
        expect_admitted(
            gate.admit_with_cipher(p.path(), &none_req, NOW_MS, &cipher)
                .unwrap()
        )
        .auth_kind,
        "none"
    );

    // Ensure WebhookAuthMode variants stay distinct.
    assert_ne!(WebhookAuthMode::Signature, WebhookAuthMode::Token);
    assert_ne!(WebhookAuthMode::Token, WebhookAuthMode::None);
}

#[test]
fn admission_precedence_grants_rate_limits_and_ack_wire_contract() {
    let cipher = TestXorCipher::enabled();
    let p = TempProfile::new("admission-rules");
    write_signed_in_account(&p);

    let entry_off = "wh_entry_off_0123456789";
    let entry_paused = "wh_entry_pau_0123456789";
    let entry_private = "wh_entry_prv_0123456789";
    let entry_grant_gone = "wh_entry_grn_0123456789";
    let entry_grant_ok = "wh_entry_gok_0123456789";
    let entry_no_secret = "wh_entry_nos_0123456789";

    write_plain_webhook_secrets(
        &p,
        &json!({
            entry_off: TEST_SECRET,
            entry_paused: TEST_SECRET,
            entry_private: TEST_SECRET,
            entry_grant_gone: TEST_SECRET,
            entry_grant_ok: TEST_SECRET
        }),
    );

    p.write_json(
        "bots/bot-main01/bot.json",
        &json!({
            "id": "bot-main01",
            "name": "Main",
            "handle": "main",
            "description": "Main bot",
            "avatar": { "kind": "preset", "preset": "fox", "palette": "indigo" },
            "agentId": "claude-code",
            "model": "claude-sonnet-4-5",
            "effort": "high",
            "grants": [
                {
                    "kind": "folder",
                    "hostId": "srv-1",
                    "path": "/srv/work",
                    "level": "read"
                }
            ],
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
            "webhooks": [
                {
                    "id": entry_off,
                    "name": "Off",
                    "instruction": "Off",
                    "enabled": false,
                    "authMode": "signature"
                },
                {
                    "id": entry_grant_gone,
                    "name": "Missing Grant",
                    "instruction": "Check",
                    "enabled": true,
                    "authMode": "signature",
                    "project": { "hostId": "srv-1", "path": "/srv/other" }
                },
                {
                    "id": entry_grant_ok,
                    "name": "Covered Grant",
                    "instruction": "Check",
                    "enabled": true,
                    "authMode": "signature",
                    "callsPerMinute": 2,
                    "project": { "hostId": "srv-1", "path": "/srv/work/subrepo" }
                },
                {
                    "id": entry_no_secret,
                    "name": "No Secret",
                    "instruction": "Check",
                    "enabled": true,
                    "authMode": "signature"
                }
            ],
            "createdAt": NOW_MS - 40 * DAY_MS,
            "updatedAt": NOW_MS - 40 * DAY_MS
        }),
    );

    let mut paused_bot = valid_bot_json(
        "bot-paus01",
        "Paused",
        "paused",
        json!([{
            "id": entry_paused,
            "name": "Paused Hook",
            "instruction": "Run",
            "enabled": true,
            "authMode": "signature"
        }]),
    );
    paused_bot["paused"] = json!(true);
    p.write_json("bots/bot-paus01/bot.json", &paused_bot);

    let mut private_bot = valid_bot_json(
        "bot-priv01",
        "Private",
        "private",
        json!([{
            "id": entry_private,
            "name": "Private Hook",
            "instruction": "Run",
            "enabled": true,
            "authMode": "signature"
        }]),
    );
    private_bot["collab"] = json!({ "private": true });
    p.write_json("bots/bot-priv01/bot.json", &private_bot);

    let mut gate = ready_gate(&p, &default_settings(), &cipher);
    let body = b"{}";

    // Unknown entry -> Rejected(None), HTTP 409.
    let unknown_req = make_req(
        "wh_unk",
        "wh_unknown_0123456789",
        BTreeMap::new(),
        None,
        body,
    );
    let unknown_adm = gate
        .admit_with_cipher(p.path(), &unknown_req, NOW_MS, &cipher)
        .unwrap();
    assert_eq!(unknown_adm.http_status(), 409);
    assert!(matches!(
        unknown_adm,
        Admission::Rejected { cause: None, .. }
    ));

    // Missing secret -> Rejected(Some("no_secret")).
    let no_sec_req = make_req("wh_nos", entry_no_secret, BTreeMap::new(), None, body);
    assert!(matches!(
        gate.admit_with_cipher(p.path(), &no_sec_req, NOW_MS, &cipher),
        Ok(Admission::Rejected {
            cause: Some("no_secret"),
            ..
        })
    ));

    // Auth is checked BEFORE blocked causes (off/paused/private/grant_gone).
    let bad_sig_on_off = make_req("wh_off-forged", entry_off, BTreeMap::new(), None, body);
    let invalid_adm = gate
        .admit_with_cipher(p.path(), &bad_sig_on_off, NOW_MS, &cipher)
        .unwrap();
    assert_eq!(invalid_adm, Admission::InvalidSignature);
    assert_eq!(invalid_adm.http_status(), 401);
    assert_eq!(
        serde_json::from_str::<Value>(&invalid_adm.ack_frame("wh_off-forged")).unwrap(),
        json!({ "type": "webhook_ack", "deliveryId": "wh_off-forged", "status": "invalid_signature" })
    );

    // Valid signature reaches each blocked cause in exact order.
    for (entry_id, expected_cause) in [
        (entry_off, "off"),
        (entry_paused, "paused"),
        (entry_private, "private"),
        (entry_grant_gone, "grant_gone"),
    ] {
        let req = make_req(
            "wh_blocked",
            entry_id,
            hdrs(&[("x-hub-signature-256", &github_sig(TEST_SECRET, body))]),
            None,
            body,
        );
        let adm = gate
            .admit_with_cipher(p.path(), &req, NOW_MS, &cipher)
            .unwrap();
        assert!(
            matches!(adm, Admission::Rejected { cause: Some(c), .. } if c == expected_cause),
            "expected cause {expected_cause} for {entry_id}, got {adm:?}"
        );
    }

    // Rate limiting (callsPerMinute = 2): invalid signatures do not consume budget.
    let forged = make_req("wh_rl-forged", entry_grant_ok, BTreeMap::new(), None, body);
    assert_eq!(
        gate.admit_with_cipher(p.path(), &forged, NOW_MS, &cipher),
        Ok(Admission::InvalidSignature)
    );

    let signed = make_req(
        "wh_rl-1",
        entry_grant_ok,
        hdrs(&[("x-hub-signature-256", &github_sig(TEST_SECRET, body))]),
        None,
        body,
    );
    let adm1 = gate
        .admit_with_cipher(p.path(), &signed, NOW_MS, &cipher)
        .unwrap();
    assert_eq!(adm1.http_status(), 202);
    assert_eq!(
        serde_json::from_str::<Value>(&adm1.ack_frame("wh_rl-1")).unwrap(),
        json!({ "type": "webhook_ack", "deliveryId": "wh_rl-1", "status": "accepted" })
    );

    // Second call 10s later succeeds; note InboundGate currently performs no in-gate
    // replay suppression of identical signed payloads (see handoff report).
    let adm2 = gate
        .admit_with_cipher(p.path(), &signed, NOW_MS + 10_000, &cipher)
        .unwrap();
    assert!(matches!(adm2, Admission::Admitted(_)));

    // Third call at +59s is rate-limited (429), and at +60s the t=0 bucket expires.
    let adm3 = gate
        .admit_with_cipher(p.path(), &signed, NOW_MS + 59_000, &cipher)
        .unwrap();
    assert_eq!(adm3, Admission::RateLimited);
    assert_eq!(adm3.http_status(), 429);
    assert_eq!(
        serde_json::from_str::<Value>(&adm3.ack_frame("wh_rl-3")).unwrap(),
        json!({ "type": "webhook_ack", "deliveryId": "wh_rl-3", "status": "rate_limited" })
    );

    let adm4 = gate
        .admit_with_cipher(p.path(), &signed, NOW_MS + 60_000, &cipher)
        .unwrap();
    assert!(matches!(adm4, Admission::Admitted(_)));

    // Ack frame collapses whitespace and caps rejected reason at 200 chars; empty reason omitted.
    let long_rej = Admission::Rejected {
        cause: Some("paused"),
        reason: format!("Paused\n\t{}", "x".repeat(250)),
    };
    let ack: Value = serde_json::from_str(&long_rej.ack_frame("wh_ack-1")).unwrap();
    assert_eq!(ack["status"], json!("rejected"));
    let reason = ack["reason"].as_str().unwrap();
    assert_eq!(reason.chars().count(), 200);
    assert!(reason.starts_with("Paused x"));

    let empty_rej = Admission::Rejected {
        cause: None,
        reason: "   \n\t ".into(),
    };
    let ack_empty: Value = serde_json::from_str(&empty_rej.ack_frame("wh_ack-2")).unwrap();
    assert!(ack_empty.get("reason").is_none());

    // Corrupting market-keys.json at admit time fails closed with request_failed.
    p.write("market-keys.json", "{corrupt");
    assert_eq!(
        gate.admit_with_cipher(p.path(), &signed, NOW_MS + 120_000, &cipher),
        Err("request_failed")
    );
}

#[test]
fn session_keys_repeat_ids_payload_sanitization_and_no_secrets_in_debug() {
    let cipher = TestXorCipher::enabled();
    let p = TempProfile::new("sanitize-and-keys");
    write_signed_in_account(&p);
    write_sealed_webhook_secrets(&p, &json!({ ENTRY_TOK: TEST_SECRET }), &cipher);
    p.write_json(
        "bots/bot-san001/bot.json",
        &valid_bot_json(
            "bot-san001",
            "Sanitizer",
            "sanitizer",
            json!([{
                "id": ENTRY_TOK,
                "name": "Token Hook",
                "instruction": "Inspect payload",
                "enabled": true,
                "authMode": "token",
                "authHeader": "X-My-Gate"
            }]),
        ),
    );
    let mut gate = ready_gate(&p, &default_settings(), &cipher);

    // 1. Header key overrides body sessionKey while preserving body sessionReset=true;
    // sensitive headers/query params and any value matching the secret are stripped.
    let body = br#"{"sessionKey":"body-key","sessionReset":true,"note":"ok"}"#;
    let req = make_req(
        "wh_san-1",
        ENTRY_TOK,
        hdrs(&[
            ("content-type", "application/json"),
            ("x-github-event", "push"),
            ("x-github-delivery", "gh-deliv-99"),
            ("x-kettu-delivery", "kettu-deliv-fallback"),
            ("x-kettu-key", "header-key-1"),
            ("x-my-gate", TEST_SECRET),
            ("x-leaked-custom", TEST_SECRET),
            ("x-leaked-bearer", &format!("Bearer {TEST_SECRET}")),
            ("cookie", "sid=123"),
            ("authorization", "Bearer other-token"),
            ("x-env", "prod"),
        ]),
        Some(&format!(
            "env=prod&tag=a&tag=b&kettu_key=q-key&token={TEST_SECRET}&sign=abc&leaked={TEST_SECRET}&passwd=123&api_key=hidden-value"
        )),
        body,
    );

    // Debug output of InboundRequest must never expose headers, query, body, or secret.
    let req_dbg = format!("{req:?}");
    assert_eq!(super::parse_query("value=%中+a%aé")[0].1, "%中 a%aé");
    assert!(!req_dbg.contains(TEST_SECRET));
    assert!(!req_dbg.contains("sid=123"));
    assert!(!req_dbg.contains("body-key"));
    assert!(req_dbg.contains("wh_san-1"));

    let adm = expect_admitted(
        gate.admit_with_cipher(p.path(), &req, NOW_MS, &cipher)
            .unwrap(),
    );
    assert_eq!(adm.session_key.as_deref(), Some("header-key-1"));
    assert!(!adm.sanitized_query.contains_key("api_key"));
    assert!(adm.session_reset);
    assert_eq!(adm.repeat_id.as_deref(), Some("gh-deliv-99"));

    // Retained non-sensitive headers & query params.
    assert_eq!(
        adm.sanitized_headers
            .get("content-type")
            .map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        adm.sanitized_headers
            .get("x-github-event")
            .map(String::as_str),
        Some("push")
    );
    assert_eq!(
        adm.sanitized_headers.get("x-env").map(String::as_str),
        Some("prod")
    );
    assert_eq!(
        adm.sanitized_query.get("env"),
        Some(&vec!["prod".to_owned()])
    );
    assert_eq!(
        adm.sanitized_query.get("tag"),
        Some(&vec!["a".to_owned(), "b".to_owned()])
    );

    // Redacted headers & query params.
    for blocked_hdr in [
        "x-kettu-key",
        "x-my-gate",
        "x-leaked-custom",
        "x-leaked-bearer",
        "cookie",
        "authorization",
    ] {
        assert!(
            !adm.sanitized_headers.contains_key(blocked_hdr),
            "header {blocked_hdr} should be stripped"
        );
    }
    for blocked_q in ["kettu_key", "token", "sign", "leaked", "passwd"] {
        assert!(
            !adm.sanitized_query.contains_key(blocked_q),
            "query param {blocked_q} should be stripped"
        );
    }

    // Debug output of gate and admitted webhook must never leak secret canary.
    let gate_dbg = format!("{gate:?}");
    let adm_dbg = format!("{adm:?}");
    assert!(!gate_dbg.contains(TEST_SECRET));
    assert!(!adm_dbg.contains(TEST_SECRET));

    // 2. Form-encoded payload body parses sessionKey + sessionReset, and x-kettu-delivery fallback works.
    let form_req = make_req(
        "wh_san-form",
        ENTRY_TOK,
        hdrs(&[
            ("content-type", "application/x-www-form-urlencoded"),
            ("x-my-gate", TEST_SECRET),
            ("x-kettu-delivery", "kd-42"),
        ]),
        None,
        b"payload=%7B%22sessionKey%22%3A%22form-key-1%22%2C%22sessionReset%22%3Atrue%7D",
    );
    let form_adm = expect_admitted(
        gate.admit_with_cipher(p.path(), &form_req, NOW_MS, &cipher)
            .unwrap(),
    );
    assert_eq!(form_adm.session_key.as_deref(), Some("form-key-1"));
    assert!(form_adm.session_reset);
    assert_eq!(form_adm.repeat_id.as_deref(), Some("kd-42"));

    // 3. Invalid body sessionKey without external key -> Rejected(Some("bad_key")).
    for bad_body in [
        br#"{"sessionKey":"has space"}"#.as_slice(),
        br#"{"sessionKey":""}"#.as_slice(),
        br#"{"sessionKey":123}"#.as_slice(),
    ] {
        let bad_req = make_req(
            "wh_bad-key",
            ENTRY_TOK,
            hdrs(&[("x-my-gate", TEST_SECRET)]),
            None,
            bad_body,
        );
        assert!(matches!(
            gate.admit_with_cipher(p.path(), &bad_req, NOW_MS, &cipher),
            Ok(Admission::Rejected {
                cause: Some("bad_key"),
                ..
            })
        ));
    }

    // External kettu_key query parameter supersedes an invalid body sessionKey.
    let override_req = make_req(
        "wh_override-key",
        ENTRY_TOK,
        hdrs(&[("x-my-gate", TEST_SECRET)]),
        Some("kettu_key=query-key-9"),
        br#"{"sessionKey":"bad space key"}"#,
    );
    let override_adm = expect_admitted(
        gate.admit_with_cipher(p.path(), &override_req, NOW_MS, &cipher)
            .unwrap(),
    );
    assert_eq!(override_adm.session_key.as_deref(), Some("query-key-9"));
    assert!(!override_adm.session_reset);
}

#[test]
fn signed_delivery_dedup_keys_match_ts_spec_and_ignore_unsigned_headers() {
    let cipher = TestXorCipher::enabled();
    let p = TempProfile::new("signed-dedup-keys");
    write_signed_in_account(&p);
    write_sealed_webhook_secrets(&p, &json!({ ENTRY_SIG: TEST_SECRET }), &cipher);
    p.write_json(
        "bots/bot-dedup1/bot.json",
        &valid_bot_json(
            "bot-dedup1",
            "DedupBot",
            "dedupbot",
            json!([{
                "id": ENTRY_SIG,
                "name": "Signed Hook",
                "instruction": "Handle signed payload",
                "enabled": true,
                "authMode": "signature"
            }]),
        ),
    );

    let body = br#"{"action":"opened","issue":{"number":77}}"#;
    let body2 = br#"{"action":"opened","issue":{"number":78}}"#;

    // Kettu key: kettu:<hookId>:sha256(sig.trim().toLowerCase()), TTL = WEBHOOK_SEEN_MS.
    let k_sig = kettu_sig(TEST_SECRET, NOW_SECS, body);
    let k_req = make_req(
        "wh_k1",
        ENTRY_SIG,
        hdrs(&[
            ("x-kettu-timestamp", &NOW_SECS.to_string()),
            (
                "x-kettu-signature",
                &format!("  {}  ", k_sig.to_ascii_uppercase()),
            ),
            ("x-kettu-delivery", "kd-1"),
        ]),
        None,
        body,
    );
    let expected_kettu_key = format!(
        "kettu:{ENTRY_SIG}:{}",
        hex_lower(&Sha256::digest(k_sig.as_bytes()))
    );
    let k_spec = signed_webhook_dedup_for(ENTRY_SIG, "kettu", &k_req).expect("kettu spec");
    assert_eq!(k_spec.key, expected_kettu_key);
    assert_eq!(k_spec.ttl_ms, WEBHOOK_SEEN_MS);

    // GitHub key: github:<hookId>:sha256(sig.trim().toLowerCase() + "\0" + rawBody), TTL = 30d.
    let gh_sig = github_sig(TEST_SECRET, body);
    let gh_req = make_req(
        "wh_gh1",
        ENTRY_SIG,
        hdrs(&[
            (
                "x-hub-signature-256",
                &format!(" {} ", gh_sig.to_ascii_uppercase()),
            ),
            ("x-github-delivery", "gh-a"),
        ]),
        None,
        body,
    );
    let mut gh_hasher = Sha256::new();
    gh_hasher.update(gh_sig.as_bytes());
    gh_hasher.update(b"\0");
    gh_hasher.update(body);
    let expected_gh_key = format!("github:{ENTRY_SIG}:{}", hex_lower(&gh_hasher.finalize()));
    let gh_spec = signed_webhook_dedup_for(ENTRY_SIG, "github", &gh_req).expect("github spec");
    assert_eq!(gh_spec.key, expected_gh_key);
    assert_eq!(gh_spec.ttl_ms, GITHUB_WEBHOOK_SEEN_MS);

    // Gitee key: gitee:<hookId>:sha256(stamp + "\n" + token + "\0" + rawBody), TTL = WEBHOOK_SEEN_MS.
    let gt_stamp = NOW_MS.to_string();
    let gt_tok = gitee_sig(TEST_SECRET, &gt_stamp);
    let gt_req = make_req(
        "wh_gt1",
        ENTRY_SIG,
        hdrs(&[
            ("x-gitee-timestamp", &format!(" {gt_stamp} ")),
            ("x-gitee-token", &format!(" {gt_tok} ")),
            ("x-kettu-delivery", "gt-1"),
        ]),
        None,
        body,
    );
    let mut gt_hasher = Sha256::new();
    gt_hasher.update(format!("{gt_stamp}\n{gt_tok}\0").as_bytes());
    gt_hasher.update(body);
    let expected_gt_key = format!("gitee:{ENTRY_SIG}:{}", hex_lower(&gt_hasher.finalize()));
    let gt_spec = signed_webhook_dedup_for(ENTRY_SIG, "gitee", &gt_req).expect("gitee spec");
    assert_eq!(gt_spec.key, expected_gt_key);
    assert_eq!(gt_spec.ttl_ms, WEBHOOK_SEEN_MS);

    // Non-signed auth kinds produce no signed dedup spec.
    for kind in ["token_header", "token_query", "none"] {
        assert_eq!(signed_webhook_dedup_for(ENTRY_SIG, kind, &gh_req), None);
    }

    // Mutating or omitting unsigned headers still hits RepeatAccepted; distinct bodies still run.
    let mut gate = ready_gate(&p, &default_settings(), &cipher);
    let lease = match gate
        .gate_delivery_with_cipher(p.path(), &gh_req, NOW_MS, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Execute with lease, got {other:?}"),
    };
    let settled = gate
        .settle_delivery(lease, DeliveryOutcome::Accepted, NOW_MS)
        .expect("settled");
    assert!(settled.persisted_changed);

    for (id, headers) in [
        (
            "wh_gh-changed-delivery",
            hdrs(&[
                ("x-hub-signature-256", &gh_sig),
                ("x-github-delivery", "gh-b"),
            ]),
        ),
        (
            "wh_gh-omitted-delivery",
            hdrs(&[("x-hub-signature-256", &gh_sig)]),
        ),
        (
            "wh_gh-spoofed-key",
            hdrs(&[
                (
                    "x-hub-signature-256",
                    &format!(" {} ", gh_sig.to_ascii_uppercase()),
                ),
                ("x-kettu-key", "spoofed-key"),
            ]),
        ),
    ] {
        let replay = make_req(id, ENTRY_SIG, headers, None, body);
        let decision = gate
            .gate_delivery_with_cipher(p.path(), &replay, NOW_MS + 1000, &cipher)
            .unwrap();
        assert_eq!(
            decision,
            DeliveryGate::RepeatAccepted {
                delivery_id: id.into(),
                bot_id: "bot-dedup1".into(),
                entry_id: ENTRY_SIG.into(),
                auth_kind: "github",
            }
        );
        assert_eq!(
            serde_json::from_str::<Value>(&decision.ack_frame(id).unwrap()).unwrap(),
            json!({ "type": "webhook_ack", "deliveryId": id, "status": "accepted" })
        );
    }

    // Gitee replay ignoring unsigned headers deduplicates, while distinct body at same timestamp runs.
    let gt_lease = match gate
        .gate_delivery_with_cipher(p.path(), &gt_req, NOW_MS, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Gitee Execute, got {other:?}"),
    };
    gate.settle_delivery(gt_lease, DeliveryOutcome::Accepted, NOW_MS)
        .expect("gitee settled");

    let gt_replay = make_req(
        "wh_gt-replay",
        ENTRY_SIG,
        hdrs(&[("x-gitee-timestamp", &gt_stamp), ("x-gitee-token", &gt_tok)]),
        None,
        body,
    );
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &gt_replay, NOW_MS + 500, &cipher),
        Ok(DeliveryGate::RepeatAccepted {
            auth_kind: "gitee",
            ..
        })
    ));

    let gt_distinct = make_req(
        "wh_gt-distinct",
        ENTRY_SIG,
        hdrs(&[("x-gitee-timestamp", &gt_stamp), ("x-gitee-token", &gt_tok)]),
        None,
        body2,
    );
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &gt_distinct, NOW_MS + 500, &cipher),
        Ok(DeliveryGate::Execute { lease: Some(_), .. })
    ));
}

#[test]
fn gate_delivery_in_flight_coalescing_failure_recovery_and_accepted_repeat() {
    let cipher = TestXorCipher::enabled();
    let p = TempProfile::new("inflight-coalescing");
    write_signed_in_account(&p);
    write_sealed_webhook_secrets(
        &p,
        &json!({ ENTRY_SIG: TEST_SECRET, ENTRY_TOK: TEST_SECRET }),
        &cipher,
    );
    p.write_json(
        "bots/bot-coal01/bot.json",
        &valid_bot_json(
            "bot-coal01",
            "CoalesceBot",
            "coalesce",
            json!([
                {
                    "id": ENTRY_SIG,
                    "name": "Sig Hook",
                    "instruction": "Handle signed",
                    "enabled": true,
                    "authMode": "signature"
                },
                {
                    "id": ENTRY_TOK,
                    "name": "Tok Hook",
                    "instruction": "Handle token",
                    "enabled": true,
                    "authMode": "token"
                },
                {
                    "id": ENTRY_NONE,
                    "name": "None Hook",
                    "instruction": "Handle open",
                    "enabled": true,
                    "authMode": "none"
                }
            ]),
        ),
    );

    let mut gate = ready_gate(&p, &default_settings(), &cipher);
    let body = br#"{"run":101}"#;
    let sig = kettu_sig(TEST_SECRET, NOW_SECS, body);
    let make_kettu = |id: &str| {
        make_req(
            id,
            ENTRY_SIG,
            hdrs(&[
                ("x-kettu-timestamp", &NOW_SECS.to_string()),
                ("x-kettu-signature", &sig),
            ]),
            None,
            body,
        )
    };

    // 1. In-flight failure with RateLimited propagates to waiter without early ack or poisoning dedup.
    let first = make_kettu("wh_busy-1");
    let gate1 = gate
        .gate_delivery_with_cipher(p.path(), &first, NOW_MS, &cipher)
        .unwrap();
    assert_eq!(gate1.ack_frame("wh_busy-1"), None);
    let lease1 = match gate1 {
        DeliveryGate::Execute {
            webhook,
            lease: Some(l),
        } => {
            assert_eq!(webhook.delivery_id, "wh_busy-1");
            assert_eq!(webhook.auth_kind, "kettu");
            l
        }
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(gate.in_flight_count(), 1);
    assert_eq!(gate.signed_seen_count(), 0);

    // Lease debug never leaks secret.
    assert!(!format!("{lease1:?}").contains(TEST_SECRET));

    let dup_busy = make_kettu("wh_dup-busy");
    let gate_dup = gate
        .gate_delivery_with_cipher(p.path(), &dup_busy, NOW_MS + 100, &cipher)
        .unwrap();
    assert_eq!(gate_dup.ack_frame("wh_dup-busy"), None);
    assert!(matches!(
        gate_dup,
        DeliveryGate::InFlight {
            ref delivery_id,
            ref primary_delivery_id,
            auth_kind: "kettu",
            ..
        } if delivery_id == "wh_dup-busy" && primary_delivery_id == "wh_busy-1"
    ));

    // Re-delivering the same waiter ID while in-flight does not duplicate waiter entries.
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &dup_busy, NOW_MS + 120, &cipher),
        Ok(DeliveryGate::InFlight { .. })
    ));

    let settled_busy = gate
        .settle_delivery(lease1, DeliveryOutcome::RateLimited, NOW_MS + 200)
        .expect("settled busy");
    assert_eq!(settled_busy.primary_delivery_id, "wh_busy-1");
    assert_eq!(settled_busy.outcome, DeliveryOutcome::RateLimited);
    assert_eq!(settled_busy.waiter_delivery_ids, vec!["wh_dup-busy"]);
    assert_eq!(settled_busy.waiter_outcome, DeliveryOutcome::RateLimited);
    assert_eq!(settled_busy.waiter_outcome.http_status(), Some(429));
    assert!(!settled_busy.persisted_changed);
    assert_eq!(gate.in_flight_count(), 0);
    assert_eq!(gate.signed_seen_count(), 0);

    // 2. Retry after busy fails with Rejected; waiter gets exact Rejected, dedup still clean.
    let retry_fail = make_kettu("wh_fail-1");
    let lease2 = match gate
        .gate_delivery_with_cipher(p.path(), &retry_fail, NOW_MS + 300, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected fresh Execute after RateLimited, got {other:?}"),
    };
    let dup_fail = make_kettu("wh_dup-fail");
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &dup_fail, NOW_MS + 350, &cipher),
        Ok(DeliveryGate::InFlight { .. })
    ));
    let rej_outcome = DeliveryOutcome::Rejected {
        cause: Some("start_failed"),
        reason: "simulated\nstart failure".into(),
    };
    let settled_fail = gate
        .settle_delivery(lease2, rej_outcome.clone(), NOW_MS + 400)
        .expect("settled fail");
    assert_eq!(settled_fail.waiter_delivery_ids, vec!["wh_dup-fail"]);
    assert_eq!(settled_fail.waiter_outcome, rej_outcome);
    assert_eq!(settled_fail.waiter_outcome.http_status(), Some(409));
    assert_eq!(
        serde_json::from_str::<Value>(
            &settled_fail
                .waiter_outcome
                .ack_frame("wh_dup-fail")
                .unwrap()
        )
        .unwrap(),
        json!({
            "type": "webhook_ack",
            "deliveryId": "wh_dup-fail",
            "status": "rejected",
            "reason": "simulated start failure"
        })
    );
    assert!(!settled_fail.persisted_changed);
    assert_eq!(gate.signed_seen_count(), 0);

    // 3. Unclassified Failed abort also clears in-flight without poisoning dedup.
    let retry_abort = make_kettu("wh_abort-1");
    let lease3 = match gate
        .gate_delivery_with_cipher(p.path(), &retry_abort, NOW_MS + 450, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Execute after Rejected, got {other:?}"),
    };
    let dup_abort = make_kettu("wh_dup-abort");
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &dup_abort, NOW_MS + 460, &cipher),
        Ok(DeliveryGate::InFlight { .. })
    ));
    let settled_abort = gate
        .settle_delivery(lease3, DeliveryOutcome::Failed, NOW_MS + 470)
        .expect("settled abort");
    assert_eq!(settled_abort.waiter_delivery_ids, vec!["wh_dup-abort"]);
    assert_eq!(settled_abort.waiter_outcome, DeliveryOutcome::Failed);
    assert_eq!(settled_abort.waiter_outcome.http_status(), None);
    assert_eq!(settled_abort.waiter_outcome.ack_frame("wh_dup-abort"), None);
    assert!(!settled_abort.persisted_changed);
    assert_eq!(gate.signed_seen_count(), 0);

    // 4. Retry succeeds; concurrent waiter settles as RepeatAccepted and later replay hits seen.
    let retry_ok = make_kettu("wh_ok-1");
    let lease4 = match gate
        .gate_delivery_with_cipher(p.path(), &retry_ok, NOW_MS + 500, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Execute after Failed, got {other:?}"),
    };
    let dup_ok = make_kettu("wh_dup-ok");
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &dup_ok, NOW_MS + 550, &cipher),
        Ok(DeliveryGate::InFlight { .. })
    ));
    let settled_ok = gate
        .settle_delivery(lease4, DeliveryOutcome::Accepted, NOW_MS + 600)
        .expect("settled ok");
    assert_eq!(settled_ok.outcome, DeliveryOutcome::Accepted);
    assert_eq!(settled_ok.waiter_delivery_ids, vec!["wh_dup-ok"]);
    assert_eq!(settled_ok.waiter_outcome, DeliveryOutcome::RepeatAccepted);
    assert_eq!(settled_ok.waiter_outcome.http_status(), Some(202));
    assert!(settled_ok.persisted_changed);
    assert_eq!(gate.in_flight_count(), 0);
    assert_eq!(gate.signed_seen_count(), 1);

    let after_ok = make_kettu("wh_after-ok");
    assert_eq!(
        gate.gate_delivery_with_cipher(p.path(), &after_ok, NOW_MS + 700, &cipher)
            .unwrap(),
        DeliveryGate::RepeatAccepted {
            delivery_id: "wh_after-ok".into(),
            bot_id: "bot-coal01".into(),
            entry_id: ENTRY_SIG.into(),
            auth_kind: "kettu",
        }
    );

    // 5. Invalid body sessionKey on a fresh signed delivery denies without entering in-flight or seen.
    let bad_body = br#"{"sessionKey":"has space"}"#;
    let bad_req = make_req(
        "wh_bad-k",
        ENTRY_SIG,
        hdrs(&[("x-hub-signature-256", &github_sig(TEST_SECRET, bad_body))]),
        None,
        bad_body,
    );
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &bad_req, NOW_MS + 800, &cipher),
        Ok(DeliveryGate::Denied(Admission::Rejected {
            cause: Some("bad_key"),
            ..
        }))
    ));
    assert_eq!(gate.in_flight_count(), 0);
    assert_eq!(gate.signed_seen_count(), 1);

    // 6. Unsigned token and none modes run directly with lease = None (no signed dedup).
    for (entry_id, headers) in [
        (ENTRY_TOK, hdrs(&[("x-codeup-token", TEST_SECRET)])),
        (ENTRY_NONE, BTreeMap::new()),
    ] {
        for id in ["wh_u1", "wh_u2"] {
            let req = make_req(id, entry_id, headers.clone(), None, body);
            assert!(matches!(
                gate.gate_delivery_with_cipher(p.path(), &req, NOW_MS + 900, &cipher),
                Ok(DeliveryGate::Execute { lease: None, .. })
            ));
        }
    }
}

#[test]
fn gate_delivery_authenticates_before_charging_rate_budget_and_enforces_ttl_bounds() {
    let cipher = TestXorCipher::enabled();
    let p = TempProfile::new("rate-and-ttl");
    write_signed_in_account(&p);
    let entry_off = "wh_entry_off_9876543210";
    write_sealed_webhook_secrets(
        &p,
        &json!({ ENTRY_SIG: TEST_SECRET, entry_off: TEST_SECRET }),
        &cipher,
    );
    p.write_json(
        "bots/bot-rate01/bot.json",
        &valid_bot_json(
            "bot-rate01",
            "RateBot",
            "ratebot",
            json!([
                {
                    "id": ENTRY_SIG,
                    "name": "Limited Hook",
                    "instruction": "Run",
                    "enabled": true,
                    "authMode": "signature",
                    "callsPerMinute": 2
                },
                {
                    "id": entry_off,
                    "name": "Off Hook",
                    "instruction": "Run",
                    "enabled": false,
                    "authMode": "signature",
                    "callsPerMinute": 1
                }
            ]),
        ),
    );

    let mut gate = ready_gate(&p, &default_settings(), &cipher);
    let body = br#"{"item":1}"#;
    let gh_sig = github_sig(TEST_SECRET, body);

    // Forged calls never consume rate budget or touch dedup.
    for i in 0..5 {
        let forged = make_req(
            &format!("wh_forged-{i}"),
            ENTRY_SIG,
            BTreeMap::new(),
            None,
            body,
        );
        assert_eq!(
            gate.gate_delivery_with_cipher(p.path(), &forged, NOW_MS, &cipher),
            Ok(DeliveryGate::Denied(Admission::InvalidSignature))
        );
    }

    // Blocked hooks reject without charging budget or entering dedup.
    let off_req = make_req(
        "wh_off-1",
        entry_off,
        hdrs(&[("x-hub-signature-256", &gh_sig)]),
        None,
        body,
    );
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &off_req, NOW_MS, &cipher),
        Ok(DeliveryGate::Denied(Admission::Rejected {
            cause: Some("off"),
            ..
        }))
    ));
    assert_eq!(gate.in_flight_count(), 0);
    assert_eq!(gate.signed_seen_count(), 0);

    // Authenticated call 1 of 2 succeeds and settles at NOW_MS + 1000.
    let req1 = make_req(
        "wh_rl-g1",
        ENTRY_SIG,
        hdrs(&[("x-hub-signature-256", &gh_sig)]),
        None,
        body,
    );
    let lease1 = match gate
        .gate_delivery_with_cipher(p.path(), &req1, NOW_MS, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Execute, got {other:?}"),
    };
    let settled_at = NOW_MS + 1_000;
    gate.settle_delivery(lease1, DeliveryOutcome::Accepted, settled_at)
        .expect("settled");

    // Authenticated call 2 of 2 hits RepeatAccepted and consumes budget (matching manager.ts).
    let req2 = make_req(
        "wh_rl-g2",
        ENTRY_SIG,
        hdrs(&[("x-hub-signature-256", &gh_sig)]),
        None,
        body,
    );
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &req2, NOW_MS + 2_000, &cipher),
        Ok(DeliveryGate::RepeatAccepted { .. })
    ));

    // Authenticated call 3 within 60s is rate-limited before dedup.
    let req3 = make_req(
        "wh_rl-g3",
        ENTRY_SIG,
        hdrs(&[("x-hub-signature-256", &gh_sig)]),
        None,
        body,
    );
    let limited = gate
        .gate_delivery_with_cipher(p.path(), &req3, NOW_MS + 3_000, &cipher)
        .unwrap();
    assert_eq!(limited, DeliveryGate::Denied(Admission::RateLimited));
    assert_eq!(
        serde_json::from_str::<Value>(&limited.ack_frame("wh_rl-g3").unwrap()).unwrap(),
        json!({ "type": "webhook_ack", "deliveryId": "wh_rl-g3", "status": "rate_limited" })
    );

    // GitHub TTL boundary: still deduplicated 1 ms before expiry, fresh at exact expiry.
    let gh_before_exp = settled_at + GITHUB_WEBHOOK_SEEN_MS - 1;
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &req2, gh_before_exp, &cipher),
        Ok(DeliveryGate::RepeatAccepted { .. })
    ));
    let gh_at_exp = settled_at + GITHUB_WEBHOOK_SEEN_MS;
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &req2, gh_at_exp, &cipher),
        Ok(DeliveryGate::Execute { lease: Some(_), .. })
    ));

    // Kettu 10-minute TTL boundary: stamp at base + 300s remains auth-valid across the 10m window.
    let k_base = gh_at_exp + 120_000;
    let k_stamp = k_base / 1000 + 300;
    let k_req = make_req(
        "wh_k-ttl",
        ENTRY_SIG,
        hdrs(&[
            ("x-kettu-timestamp", &k_stamp.to_string()),
            ("x-kettu-signature", &kettu_sig(TEST_SECRET, k_stamp, body)),
        ]),
        None,
        body,
    );
    let k_lease = match gate
        .gate_delivery_with_cipher(p.path(), &k_req, k_base, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Kettu Execute, got {other:?}"),
    };
    gate.settle_delivery(k_lease, DeliveryOutcome::Accepted, k_base)
        .expect("kettu settled");
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &k_req, k_base + WEBHOOK_SEEN_MS - 1, &cipher),
        Ok(DeliveryGate::RepeatAccepted {
            auth_kind: "kettu",
            ..
        })
    ));
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &k_req, k_base + WEBHOOK_SEEN_MS, &cipher),
        Ok(DeliveryGate::Execute { lease: Some(_), .. })
    ));

    // Gitee 10-minute TTL boundary: stamp at base + 300_000ms remains auth-valid across 10m.
    let g_base = k_base + WEBHOOK_SEEN_MS + 120_000;
    let g_stamp = (g_base + WEBHOOK_SIGNATURE_WINDOW_MS).to_string();
    let g_req = make_req(
        "wh_g-ttl",
        ENTRY_SIG,
        hdrs(&[
            ("x-gitee-timestamp", &g_stamp),
            ("x-gitee-token", &gitee_sig(TEST_SECRET, &g_stamp)),
        ]),
        None,
        body,
    );
    let g_lease = match gate
        .gate_delivery_with_cipher(p.path(), &g_req, g_base, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Gitee Execute, got {other:?}"),
    };
    gate.settle_delivery(g_lease, DeliveryOutcome::Accepted, g_base)
        .expect("gitee settled");
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &g_req, g_base + WEBHOOK_SEEN_MS - 1, &cipher),
        Ok(DeliveryGate::RepeatAccepted {
            auth_kind: "gitee",
            ..
        })
    ));
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &g_req, g_base + WEBHOOK_SEEN_MS, &cipher),
        Ok(DeliveryGate::Execute { lease: Some(_), .. })
    ));

    // Corrupting secret store fails closed with request_failed before touching rate or dedup.
    p.write("market-keys.json", "{broken");
    assert_eq!(
        gate.gate_delivery_with_cipher(p.path(), &req1, g_base + WEBHOOK_SEEN_MS + 60_000, &cipher),
        Err("request_failed")
    );
}

#[test]
fn persisted_signed_seen_import_export_bounds_and_hook_invalidation() {
    let cipher = TestXorCipher::enabled();
    let p = TempProfile::new("signed-seen-persist");
    write_signed_in_account(&p);
    let entry_other = "wh_entry_oth_0123456789";
    write_sealed_webhook_secrets(
        &p,
        &json!({ ENTRY_SIG: TEST_SECRET, entry_other: TEST_SECRET }),
        &cipher,
    );
    p.write_json(
        "bots/bot-pers01/bot.json",
        &valid_bot_json(
            "bot-pers01",
            "PersistBot",
            "persistbot",
            json!([
                {
                    "id": ENTRY_SIG,
                    "name": "Hook A",
                    "instruction": "Run A",
                    "enabled": true,
                    "authMode": "signature"
                },
                {
                    "id": entry_other,
                    "name": "Hook B",
                    "instruction": "Run B",
                    "enabled": true,
                    "authMode": "signature"
                }
            ]),
        ),
    );

    // 1. parse_signed_webhook_seen matches TS validation and MAX_SIGNED_WEBHOOK_SEEN trim.
    assert!(parse_signed_webhook_seen(&Value::Null).is_empty());
    assert!(parse_signed_webhook_seen(&json!(["not-an-object"])).is_empty());

    let valid_hex = "a".repeat(64);
    let valid_key = format!("github:{ENTRY_SIG}:{valid_hex}");
    let mut mixed = serde_json::Map::new();
    mixed.insert(
        valid_key.clone(),
        Value::from((NOW_MS + 50_000) as f64 + 0.5),
    );
    mixed.insert(
        format!("other:{ENTRY_SIG}:{valid_hex}"),
        Value::from(NOW_MS + 50_000),
    );
    mixed.insert(
        format!("kettu:bad space:{valid_hex}"),
        Value::from(NOW_MS + 50_000),
    );
    mixed.insert(
        format!("kettu:a:b:{valid_hex}"),
        Value::from(NOW_MS + 50_000),
    );
    mixed.insert(format!("kettu:::{valid_hex}"), Value::from(NOW_MS + 50_000));
    mixed.insert(
        format!("kettu:{}:{}", "x".repeat(65), valid_hex),
        Value::from(NOW_MS + 50_000),
    );
    mixed.insert(
        format!("github:{ENTRY_SIG}:{}", "A".repeat(64)),
        Value::from(NOW_MS + 50_000),
    );
    mixed.insert(
        format!("github:{ENTRY_SIG}:{}", "a".repeat(63)),
        Value::from(NOW_MS + 50_000),
    );
    mixed.insert(format!("gitee:{ENTRY_SIG}:{valid_hex}"), Value::from(0));
    mixed.insert(format!("kettu:{ENTRY_SIG}:{valid_hex}"), Value::from(-10));
    mixed.insert(
        format!("github:{entry_other}:{valid_hex}"),
        Value::from("12345"),
    );
    let parsed = parse_signed_webhook_seen(&Value::Object(mixed));
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed.get(&valid_key), Some(&(NOW_MS + 50_000)));

    // 4100 entries trim down to MAX_SIGNED_WEBHOOK_SEEN (4096), dropping the 4 earliest.
    let mut oversized = serde_json::Map::new();
    for i in 0..(MAX_SIGNED_WEBHOOK_SEEN + 4) {
        let key = format!("github:{ENTRY_SIG}:{i:064x}");
        oversized.insert(key, Value::from(NOW_MS + 10_000 + i as i64));
    }
    let trimmed = parse_signed_webhook_seen(&Value::Object(oversized));
    assert_eq!(trimmed.len(), MAX_SIGNED_WEBHOOK_SEEN);
    assert!(!trimmed.contains_key(&format!("github:{ENTRY_SIG}:{:064x}", 0)));
    assert!(!trimmed.contains_key(&format!("github:{ENTRY_SIG}:{:064x}", 3)));
    assert!(trimmed.contains_key(&format!("github:{ENTRY_SIG}:{:064x}", 4)));
    assert!(trimmed.contains_key(&format!(
        "github:{ENTRY_SIG}:{:064x}",
        MAX_SIGNED_WEBHOOK_SEEN + 3
    )));

    // 2. Round-trip export -> simulated restart -> import preserves GitHub dedup and drops
    //    expired entries and markers for removed hooks.
    let mut gate1 = ready_gate(&p, &default_settings(), &cipher);
    let body = br#"{"action":"opened","pr":9}"#;
    let gh_req = make_req(
        "wh_restart-1",
        ENTRY_SIG,
        hdrs(&[("x-hub-signature-256", &github_sig(TEST_SECRET, body))]),
        None,
        body,
    );
    let lease = match gate1
        .gate_delivery_with_cipher(p.path(), &gh_req, NOW_MS, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Execute, got {other:?}"),
    };
    gate1
        .settle_delivery(lease, DeliveryOutcome::Accepted, NOW_MS)
        .expect("settled");

    let mut exported = gate1.export_signed_seen_json(NOW_MS);
    let obj = exported.as_object_mut().expect("json object");
    assert_eq!(obj.len(), 1);
    obj.insert(
        format!("github:wh_removed_hook_012345:{valid_hex}"),
        Value::from(NOW_MS + 100_000),
    );
    obj.insert(
        format!("kettu:{entry_other}:{valid_hex}"),
        Value::from(NOW_MS + 5_000),
    );
    obj.insert(
        format!("github:{entry_other}:{valid_hex}"),
        Value::from(NOW_MS + 10 * 60 * 60_000),
    );

    let restart_now = NOW_MS + 6 * 60 * 60_000;
    let mut gate2 = ready_gate(&p, &default_settings(), &cipher);
    gate2.import_signed_seen_json(&exported, restart_now);
    // Only the persisted ENTRY_SIG delivery and unexpired entry_other marker survive.
    assert_eq!(gate2.signed_seen_count(), 2);

    // Replay 6 hours after restart still deduplicates.
    let after_restart = make_req(
        "wh_restart-2",
        ENTRY_SIG,
        hdrs(&[("x-hub-signature-256", &github_sig(TEST_SECRET, body))]),
        None,
        body,
    );
    assert!(matches!(
        gate2.gate_delivery_with_cipher(p.path(), &after_restart, restart_now, &cipher),
        Ok(DeliveryGate::RepeatAccepted {
            auth_kind: "github",
            ..
        })
    ));

    // 3. remove_hook_signed_seen clears only the target entry's markers.
    assert!(gate2.remove_hook_signed_seen(ENTRY_SIG));
    assert!(!gate2.remove_hook_signed_seen(ENTRY_SIG));
    assert_eq!(gate2.signed_seen_count(), 1);
    assert!(
        gate2
            .export_signed_seen(restart_now)
            .contains_key(&format!("github:{entry_other}:{valid_hex}"))
    );

    // 4. Live cap enforcement when settling a new delivery on top of MAX_SIGNED_WEBHOOK_SEEN entries.
    gate2.import_signed_seen(&trimmed, NOW_MS);
    assert_eq!(gate2.signed_seen_count(), MAX_SIGNED_WEBHOOK_SEEN);
    let cap_lease = match gate2
        .gate_delivery_with_cipher(p.path(), &gh_req, NOW_MS, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Execute on cap test, got {other:?}"),
    };
    gate2
        .settle_delivery(cap_lease, DeliveryOutcome::Accepted, NOW_MS)
        .expect("cap settled");
    assert_eq!(gate2.signed_seen_count(), MAX_SIGNED_WEBHOOK_SEEN);
    let snap = gate2.export_signed_seen(NOW_MS);
    assert!(!snap.contains_key(&format!("github:{ENTRY_SIG}:{:064x}", 4)));
    assert!(snap.contains_key(&format!("github:{ENTRY_SIG}:{:064x}", 5)));

    // 5. clear_signed_seen invalidates outstanding leases so stale settle cannot resurrect seen.
    let stale_body = br#"{"action":"stale"}"#;
    let stale_req = make_req(
        "wh_stale-1",
        ENTRY_SIG,
        hdrs(&[("x-hub-signature-256", &github_sig(TEST_SECRET, stale_body))]),
        None,
        stale_body,
    );
    let stale_lease = match gate2
        .gate_delivery_with_cipher(p.path(), &stale_req, NOW_MS + 60_000, &cipher)
        .unwrap()
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Execute for stale test, got {other:?}"),
    };
    gate2.clear_signed_seen();
    assert_eq!(gate2.in_flight_count(), 0);
    assert_eq!(gate2.signed_seen_count(), 0);
    assert_eq!(
        gate2.settle_delivery(stale_lease, DeliveryOutcome::Accepted, NOW_MS + 61_000),
        None
    );
    assert_eq!(gate2.signed_seen_count(), 0);
    assert!(!format!("{gate2:?}").contains(TEST_SECRET));
}
