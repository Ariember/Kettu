use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use jiff::tz::TimeZone;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::desktop::account::vault::CredentialCipher;

use super::super::{
    DeliveryGate, DeliveryOutcome, GITHUB_WEBHOOK_SEEN_MS, InboundGate, InboundPreflight,
    InboundRequest, WEBHOOK_SEEN_MS, preflight_with_cipher,
};
use super::{
    BOTS_DB_SCHEMA_VERSION, CommitDelivery, CommitOutcome, DeliveryStoreKind,
    MAX_SESSION_REPEAT_SEEN, RUNTIME_SCHEMA_VERSION, StateError, commit_accepted_delivery_at,
    import_gate_signed_seen, persist_gate_signed_seen, read_runtime_revision, render_webhook_data,
    render_webhook_work_title, webhook_key_hash,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

// 2026-06-15T12:00:00Z
const NOW_MS: i64 = 1_781_524_800_000;
const NOW_SECS: i64 = NOW_MS / 1000;

const BOT_ID: &str = "bot-state01";
const ENTRY_SIG: &str = "wh_state_sig_012345678";
const ENTRY_TOK: &str = "wh_state_tok_012345678";
const TEST_SECRET: &str = "whsec_state_test_canary_0123456789abcdef";

const BOTS_DB_SCHEMA_V1: &str = r#"
  CREATE TABLE lists (
    seq INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    owner TEXT NOT NULL,
    id TEXT NOT NULL,
    at INTEGER NOT NULL,
    json TEXT NOT NULL,
    UNIQUE (kind, owner, id)
  );
  CREATE TABLE requests (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL,
    host_id TEXT,
    session_id TEXT,
    task_id TEXT NOT NULL,
    open INTEGER NOT NULL,
    archived INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    parent_id TEXT,
    source_session TEXT,
    thread_id TEXT,
    outside INTEGER NOT NULL,
    json TEXT NOT NULL
  );
  CREATE TABLE webhook_calls (
    webhook_id TEXT NOT NULL,
    id TEXT NOT NULL,
    bot_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    json TEXT NOT NULL,
    PRIMARY KEY (webhook_id, id)
  ) WITHOUT ROWID;
  PRAGMA user_version = 1;
"#;

struct TestXorCipher {
    tag: u8,
}

impl TestXorCipher {
    fn enabled() -> Self {
        Self { tag: 0x5a }
    }
}

impl CredentialCipher for TestXorCipher {
    fn available(&self) -> bool {
        true
    }

    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, &'static str> {
        let mut out = Vec::with_capacity(plaintext.len() + 2);
        out.push(b'T');
        out.push(self.tag);
        for &b in plaintext {
            out.push(b ^ self.tag);
        }
        Ok(out)
    }

    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, &'static str> {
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
            "kettu-bots-inbound-state-test-{}-{}-{}",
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

    fn read_json(&self, rel: &str) -> Value {
        let raw = fs::read_to_string(self.dir.join(rel)).expect("read json file");
        serde_json::from_str(&raw).expect("parse json file")
    }

    fn create_bots_db_v1(&self) -> Connection {
        let db_path = self.dir.join("state").join("bots.db");
        fs::create_dir_all(db_path.parent().expect("state dir")).expect("create state dir");
        let conn = Connection::open(&db_path).expect("open bots.db");
        conn.execute_batch(BOTS_DB_SCHEMA_V1)
            .expect("init bots.db v1 schema");
        conn
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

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

fn github_sig(secret: &str, body: &[u8]) -> String {
    format!(
        "sha256={}",
        hex_lower(&test_hmac_sha256(secret.as_bytes(), body))
    )
}

fn kettu_sig(secret: &str, ts_secs: i64, body: &[u8]) -> String {
    let mut msg = format!("{ts_secs}.").into_bytes();
    msg.extend_from_slice(body);
    format!(
        "sha256={}",
        hex_lower(&test_hmac_sha256(secret.as_bytes(), &msg))
    )
}

fn default_settings() -> Value {
    json!({
        "version": 1,
        "onboarding": { "done": true },
        "cloud": { "enabled": true },
        "remote": { "officialRelay": true }
    })
}

fn hdrs(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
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
                "id": "acct-state-01",
                "email": "tester@example.invalid"
            }
        }),
    );
}

fn write_sealed_secrets(profile: &TempProfile, secrets: &Value, cipher: &dyn CredentialCipher) {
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

fn bot_json_with_limits(
    id: &str,
    webhooks: Value,
    grants: Value,
    max_daily: Option<i64>,
    paused: bool,
) -> Value {
    json!({
        "id": id,
        "name": "StateBot",
        "handle": "statebot",
        "description": "Webhook state test bot",
        "avatar": { "kind": "preset", "preset": "fox", "palette": "indigo" },
        "agentId": "claude-code",
        "model": "claude-sonnet-4-5",
        "effort": "high",
        "grants": grants,
        "limitsVersion": 2,
        "grantsVersion": 1,
        "limits": {
            "maxConcurrent": null,
            "maxDaily": max_daily,
            "timeLimitMinutes": null,
            "maxUnattendedRounds": null,
            "inactivityLimitMinutes": null
        },
        "paused": paused,
        "chats": [],
        "webhooks": webhooks,
        "createdAt": 1_700_000_000_000_i64
    })
}

fn setup_profile_with_gate(label: &str) -> (TempProfile, TestXorCipher, InboundGate) {
    let cipher = TestXorCipher::enabled();
    let p = TempProfile::new(label);
    write_signed_in_account(&p);
    write_sealed_secrets(
        &p,
        &json!({ ENTRY_SIG: TEST_SECRET, ENTRY_TOK: TEST_SECRET }),
        &cipher,
    );
    p.write_json(
        &format!("bots/{BOT_ID}/bot.json"),
        &bot_json_with_limits(
            BOT_ID,
            json!([
                {
                    "id": ENTRY_SIG,
                    "name": "CI Hook",
                    "instruction": "Triage incoming CI events",
                    "enabled": true,
                    "authMode": "signature",
                    "project": { "hostId": null, "path": "/repo/app" }
                },
                {
                    "id": ENTRY_TOK,
                    "name": "Token Hook",
                    "instruction": "Handle token events",
                    "enabled": true,
                    "authMode": "token"
                }
            ]),
            json!([
                {
                    "kind": "project",
                    "hostId": null,
                    "path": "/repo/app",
                    "level": "full"
                }
            ]),
            None,
            false,
        ),
    );
    let gate = ready_gate(&p, &cipher);
    (p, cipher, gate)
}

fn ready_gate(profile: &TempProfile, cipher: &dyn CredentialCipher) -> InboundGate {
    match preflight_with_cipher(profile.path(), &default_settings(), cipher).expect("preflight") {
        InboundPreflight::Ready(gate) => gate,
        other => panic!("expected Ready gate, got {other:?}"),
    }
}

fn make_github_req(
    delivery_id: &str,
    entry_id: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> InboundRequest {
    let mut map = hdrs(extra_headers);
    map.insert(
        "x-hub-signature-256".to_owned(),
        github_sig(TEST_SECRET, body),
    );
    map.insert("content-type".to_owned(), "application/json".to_owned());
    InboundRequest::from_parts(
        delivery_id.to_owned(),
        entry_id.to_owned(),
        "POST",
        map,
        None,
        body.to_vec(),
        NOW_MS,
    )
    .expect("valid inbound request")
}

fn insert_db_request(
    conn: &Connection,
    id: &str,
    bot_id: &str,
    session_id: Option<&str>,
    open: i64,
    created_at: i64,
    json_val: &Value,
) {
    conn.execute(
        "INSERT INTO requests \
         (id, bot_id, host_id, session_id, task_id, open, archived, created_at, updated_at, \
          parent_id, source_session, thread_id, outside, json) \
         VALUES (?1, ?2, NULL, ?3, ?4, ?5, 0, ?6, ?6, NULL, NULL, NULL, 1, ?7)",
        params![
            id,
            bot_id,
            session_id,
            format!("task-{id}"),
            open,
            created_at,
            serde_json::to_string(json_val).expect("req json")
        ],
    )
    .expect("insert request");
}

#[test]
fn import_and_persist_signed_seen_preserves_unrelated_state_and_survives_restart() {
    let (p, cipher, mut gate) = setup_profile_with_gate("import-persist");
    assert_eq!(RUNTIME_SCHEMA_VERSION, 1);
    assert_eq!(BOTS_DB_SCHEMA_VERSION, 1);

    // Missing runtime file yields missing revision and zero imported markers.
    let initial = import_gate_signed_seen(p.path(), &mut gate, NOW_MS).expect("empty import");
    assert!(!initial.revision.exists());
    assert_eq!(initial.imported, 0);
    assert_eq!(initial.disk_entries, 0);

    // Seed runtime file with valid active, expired, unknown-hook markers and unrelated state.
    let active_sig_key = format!("github:{ENTRY_SIG}:{}", "a".repeat(64));
    let expired_sig_key = format!("kettu:{ENTRY_SIG}:{}", "b".repeat(64));
    let other_hook_key = format!("github:wh_other_hook_01234567:{}", "c".repeat(64));
    p.write_json(
        "state/bots-runtime.json",
        &json!({
            "version": 1,
            "pendingReports": { BOT_ID: ["req_pending_1"] },
            "heldCleanups": ["req_hold_1"],
            "webhookSignedSeen": {
                &active_sig_key: NOW_MS + 60_000,
                &expired_sig_key: NOW_MS - 1,
                &other_hook_key: NOW_MS + 120_000
            },
            "webhookSessions": {},
            "webhookDeliveries": {}
        }),
    );

    let imported = import_gate_signed_seen(p.path(), &mut gate, NOW_MS).expect("import seen");
    assert!(imported.revision.exists());
    assert_eq!(imported.disk_entries, 3);
    assert_eq!(imported.imported, 1);
    assert_eq!(gate.signed_seen_count(), 1);

    // Settle one new signed delivery in memory and persist via persist_gate_signed_seen.
    let body = br#"{"sessionKey":"k1","action":"opened"}"#;
    let req = make_github_req("wh_seen-1", ENTRY_SIG, &[], body);
    let lease = match gate
        .gate_delivery_with_cipher(p.path(), &req, NOW_MS, &cipher)
        .expect("gate")
    {
        DeliveryGate::Execute { lease: Some(l), .. } => l,
        other => panic!("expected Execute with lease, got {other:?}"),
    };
    let dedup_key = lease.dedup_key().to_owned();
    gate.settle_delivery(lease, DeliveryOutcome::Accepted, NOW_MS)
        .expect("settled");

    let persisted = persist_gate_signed_seen(
        p.path(),
        &mut gate,
        Some(&imported.revision),
        NOW_MS + 1_000,
    )
    .expect("persist seen");
    assert_eq!(persisted.persisted_entries, 3); // active_sig_key + dedup_key + unmanaged other_hook_key

    let saved = p.read_json("state/bots-runtime.json");
    assert_eq!(saved["version"], 1);
    assert_eq!(saved["pendingReports"][BOT_ID], json!(["req_pending_1"]));
    assert_eq!(saved["heldCleanups"], json!(["req_hold_1"]));
    assert!(saved["webhookSignedSeen"][&dedup_key].as_i64().is_some());
    assert!(
        saved["webhookSignedSeen"][&other_hook_key]
            .as_i64()
            .is_some()
    );
    assert!(saved["webhookSignedSeen"][&expired_sig_key].is_null());

    // Stale expected_revision must fail with ConcurrentUpdate.
    assert_eq!(
        persist_gate_signed_seen(
            p.path(),
            &mut gate,
            Some(&imported.revision),
            NOW_MS + 2_000
        ),
        Err(StateError::ConcurrentUpdate)
    );

    // Restarted gate imports persisted marker and rejects replay.
    let mut gate2 = ready_gate(&p, &cipher);
    let reimported =
        import_gate_signed_seen(p.path(), &mut gate2, NOW_MS + 5_000).expect("reimport");
    assert_eq!(reimported.revision, persisted.revision);
    assert_eq!(reimported.imported, 2);
    let replay = make_github_req("wh_seen-2", ENTRY_SIG, &[], body);
    assert!(matches!(
        gate2.gate_delivery_with_cipher(p.path(), &replay, NOW_MS + 5_000, &cipher),
        Ok(DeliveryGate::RepeatAccepted {
            auth_kind: "github",
            ..
        })
    ));
}

#[test]
fn commit_keyed_delivery_to_bots_db_binds_existing_session_and_preserves_unrelated_state() {
    let (p, cipher, mut gate) = setup_profile_with_gate("commit-db");
    let conn = p.create_bots_db_v1();
    insert_db_request(
        &conn,
        "req_prev_1",
        BOT_ID,
        Some("sess-prev-1"),
        0,
        NOW_MS - 60_000,
        &json!({
            "id": "req_prev_1",
            "botId": BOT_ID,
            "workspace": false,
            "targetHostId": null,
            "projectPath": "/repo/app",
            "status": "delivered",
            "startedAt": NOW_MS - 59_000,
            "source": {
                "kind": "webhook",
                "webhookId": ENTRY_SIG,
                "webhookKey": "pr-42",
                "deliveryId": "wh_earlier-0"
            }
        }),
    );
    drop(conn);

    p.write_json(
        "state/bots-runtime.json",
        &json!({
            "version": 1,
            "pendingReports": { BOT_ID: ["req_unrelated"] },
            "channelReplies": { BOT_ID: [{ "id": "reply-1" }] },
            "siblingBriefs": { "sess-sib": { "brief": "keep me" } },
            "webhookDeliveries": {},
            "webhookSessions": {},
            "webhookSignedSeen": {}
        }),
    );

    let imported = import_gate_signed_seen(p.path(), &mut gate, NOW_MS).expect("import");
    let body = br#"{"sessionKey":"pr-42","sessionReset":true,"pull_request":{"number":42},"note":"```sh\necho hi\n```"}"#;
    let req1 = make_github_req(
        "wh_commit-1",
        ENTRY_SIG,
        &[
            ("x-github-delivery", "gh-rep-42"),
            ("x-github-event", "pull_request"),
        ],
        body,
    );
    let (webhook, mut lease) = match gate
        .gate_delivery_with_cipher(p.path(), &req1, NOW_MS, &cipher)
        .expect("gate 1")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    // Coalesce an in-flight duplicate waiter before commit.
    let req_waiter = make_github_req("wh_commit-waiter", ENTRY_SIG, &[], body);
    assert!(matches!(
        gate.gate_delivery_with_cipher(p.path(), &req_waiter, NOW_MS + 100, &cipher),
        Ok(DeliveryGate::InFlight { .. })
    ));

    let outcome = commit_accepted_delivery_at(
        p.path(),
        &mut gate,
        CommitDelivery {
            webhook: &webhook,
            raw_body: req1.body(),
            expected_revision: Some(&imported.revision),
        },
        &mut lease,
        NOW_MS,
        &TimeZone::UTC,
    )
    .expect("commit");

    assert!(lease.is_none());
    assert_eq!(gate.in_flight_count(), 0);
    assert_eq!(gate.signed_seen_count(), 1);

    let committed = match outcome {
        CommitOutcome::Committed(c) => c,
        other => panic!("expected Committed, got {other:?}"),
    };
    assert_eq!(committed.delivery_store, DeliveryStoreKind::BotsDb);
    assert!(committed.signed_seen_persisted);
    assert!(committed.needs_agent_drain);
    assert_eq!(
        committed.session_binding.bound_request_id.as_deref(),
        Some("req_prev_1")
    );
    assert_eq!(committed.session_binding.place, "\n/repo/app");
    assert_eq!(committed.session_binding.queue_len, 1);
    assert!(committed.session_binding.created_session);
    assert_eq!(
        committed.session_binding.key_hash,
        webhook_key_hash(BOT_ID, ENTRY_SIG, "pr-42")
    );
    let settled = committed.settled.expect("settled lease");
    assert_eq!(settled.primary_delivery_id, "wh_commit-1");
    assert_eq!(
        settled.waiter_delivery_ids,
        vec!["wh_commit-waiter".to_owned()]
    );
    assert_eq!(settled.waiter_outcome, DeliveryOutcome::RepeatAccepted);

    // Verify bots.db received the exact BotWebhookDelivery metadata row.
    let conn = Connection::open(p.path().join("state/bots.db")).expect("reopen db");
    let row: (String, i64, String) = conn
        .query_row(
            "SELECT bot_id, at, json FROM webhook_calls WHERE webhook_id = ?1 AND id = ?2",
            params![ENTRY_SIG, "wh_commit-1"],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("webhook_calls row");
    assert_eq!(row.0, BOT_ID);
    assert_eq!(row.1, NOW_MS);
    let row_json: Value = serde_json::from_str(&row.2).expect("row json");
    assert_eq!(
        row_json,
        json!({
            "id": "wh_commit-1",
            "webhookId": ENTRY_SIG,
            "at": NOW_MS,
            "status": "accepted"
        })
    );

    // Verify bots-runtime.json updated ledger + queue while preserving unrelated keys.
    let runtime = p.read_json("state/bots-runtime.json");
    assert_eq!(runtime["version"], 1);
    assert_eq!(runtime["pendingReports"][BOT_ID], json!(["req_unrelated"]));
    assert_eq!(runtime["channelReplies"][BOT_ID][0]["id"], "reply-1");
    assert_eq!(runtime["siblingBriefs"]["sess-sib"]["brief"], "keep me");
    // Delivery metadata went to bots.db, not duplicated into webhookDeliveries.
    assert_eq!(runtime["webhookDeliveries"], json!({}));

    let session = &runtime["webhookSessions"][BOT_ID]["sessions"][0];
    assert_eq!(session["webhookId"], ENTRY_SIG);
    assert_eq!(session["keyHash"], committed.session_binding.key_hash);
    assert_eq!(session["requestId"], "req_prev_1");
    assert_eq!(session["place"], "\n/repo/app");
    assert_eq!(session["seen"], json!(["gh-rep-42"]));
    let waiting = &session["waiting"][0];
    assert_eq!(waiting["deliveryId"], "wh_commit-1");
    assert_eq!(waiting["title"], "#42 CI Hook");
    assert_eq!(waiting["key"], "pr-42");
    assert_eq!(waiting["reset"], true);
    assert_eq!(waiting["repeatId"], "gh-rep-42");
    let data = waiting["data"].as_str().expect("data text");
    assert!(data.contains("github-event=\"pull_request\""));
    assert!(data.contains("````json"));
    assert!(!data.contains(TEST_SECRET));

    // Verify no separate extra state files were created.
    let mut state_files: Vec<String> = fs::read_dir(p.path().join("state"))
        .expect("read state dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    state_files.sort();
    assert_eq!(state_files, vec!["bots-runtime.json", "bots.db"]);
}

#[test]
fn commit_without_bots_db_uses_runtime_fallback_and_handles_unsigned_token_calls() {
    let (p, cipher, mut gate) = setup_profile_with_gate("no-db-fallback");
    let body = br#"{"sessionKey":"tok-key","msg":"hello"}"#;
    let req = InboundRequest::from_parts(
        "wh_tok-1".to_owned(),
        ENTRY_TOK.to_owned(),
        "POST",
        hdrs(&[
            ("x-kettu-token", TEST_SECRET),
            ("content-type", "application/json"),
            ("x-kettu-delivery", "rep-tok-1"),
        ]),
        None,
        body.to_vec(),
        NOW_MS,
    )
    .expect("token req");

    let (webhook, mut lease) = match gate
        .gate_delivery_with_cipher(p.path(), &req, NOW_MS, &cipher)
        .expect("gate tok")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert!(lease.is_none());

    let outcome = commit_accepted_delivery_at(
        p.path(),
        &mut gate,
        CommitDelivery {
            webhook: &webhook,
            raw_body: req.body(),
            expected_revision: None,
        },
        &mut lease,
        NOW_MS,
        &TimeZone::UTC,
    )
    .expect("commit tok");

    let committed = match outcome {
        CommitOutcome::Committed(c) => c,
        other => panic!("expected Committed, got {other:?}"),
    };
    assert_eq!(committed.delivery_store, DeliveryStoreKind::RuntimeFallback);
    assert!(!committed.signed_seen_persisted);
    assert!(committed.settled.is_none());
    assert!(!p.path().join("state/bots.db").exists());

    let runtime = p.read_json("state/bots-runtime.json");
    assert_eq!(runtime["version"], 1);
    assert_eq!(runtime["webhookDeliveries"][BOT_ID][0]["id"], "wh_tok-1");
    assert_eq!(
        runtime["webhookDeliveries"][BOT_ID][0]["webhookId"],
        ENTRY_TOK
    );
    assert_eq!(
        runtime["webhookSessions"][BOT_ID]["sessions"][0]["waiting"][0]["deliveryId"],
        "wh_tok-1"
    );
}

#[test]
fn rejects_duplicate_repeat_id_delivery_id_and_signed_replay_and_allows_never_started_retry() {
    let (p, cipher, mut gate) = setup_profile_with_gate("dedup-repeats");
    let _conn = p.create_bots_db_v1();

    // 1. Commit first keyed delivery with repeatId "rep-1".
    let body1 = br#"{"sessionKey":"k-dup","n":1}"#;
    let req1 = make_github_req(
        "wh_dup-1",
        ENTRY_SIG,
        &[("x-github-delivery", "rep-1")],
        body1,
    );
    let (wh1, mut lease1) = match gate
        .gate_delivery_with_cipher(p.path(), &req1, NOW_MS, &cipher)
        .expect("gate 1")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert!(
        commit_accepted_delivery_at(
            p.path(),
            &mut gate,
            CommitDelivery {
                webhook: &wh1,
                raw_body: req1.body(),
                expected_revision: None,
            },
            &mut lease1,
            NOW_MS,
            &TimeZone::UTC,
        )
        .expect("commit 1")
        .is_committed()
    );
    let rev_after_1 = read_runtime_revision(p.path()).expect("rev 1");

    // 2. Different body/signature but same repeatId must be rejected as DuplicateRepeat.
    let body2 = br#"{"sessionKey":"k-dup","n":2}"#;
    let req2 = make_github_req(
        "wh_dup-2",
        ENTRY_SIG,
        &[("x-github-delivery", "rep-1")],
        body2,
    );
    let (wh2, mut lease2) = match gate
        .gate_delivery_with_cipher(p.path(), &req2, NOW_MS + 1_000, &cipher)
        .expect("gate 2")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    let out2 = commit_accepted_delivery_at(
        p.path(),
        &mut gate,
        CommitDelivery {
            webhook: &wh2,
            raw_body: req2.body(),
            expected_revision: Some(&rev_after_1),
        },
        &mut lease2,
        NOW_MS + 1_000,
        &TimeZone::UTC,
    )
    .expect("dup repeat");
    assert_eq!(
        out2,
        CommitOutcome::DuplicateRepeat {
            repeat_id: "rep-1".to_owned(),
            existing_request_id: None,
        }
    );
    assert!(lease2.is_some());
    assert_eq!(
        read_runtime_revision(p.path()).expect("unchanged"),
        rev_after_1
    );
    gate.settle_delivery(
        lease2.take().unwrap(),
        DeliveryOutcome::Failed,
        NOW_MS + 1_000,
    );

    // 3. Same delivery_id on a fresh gate must be rejected as DuplicateDelivery.
    let mut fresh_gate = ready_gate(&p, &cipher);
    let req_same_id = make_github_req("wh_dup-1", ENTRY_SIG, &[], body2);
    let (wh_same_id, mut lease_same_id) = match fresh_gate
        .gate_delivery_with_cipher(p.path(), &req_same_id, NOW_MS + 2_000, &cipher)
        .expect("gate same id")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        commit_accepted_delivery_at(
            p.path(),
            &mut fresh_gate,
            CommitDelivery {
                webhook: &wh_same_id,
                raw_body: req_same_id.body(),
                expected_revision: None,
            },
            &mut lease_same_id,
            NOW_MS + 2_000,
            &TimeZone::UTC,
        )
        .expect("dup delivery"),
        CommitOutcome::DuplicateDelivery {
            delivery_id: "wh_dup-1".to_owned(),
        }
    );
    assert!(lease_same_id.is_some());

    // 4. Signed replay already on disk caught even if a fresh gate did not import it yet.
    let req_disk_replay = make_github_req("wh_dup-replay", ENTRY_SIG, &[], body1);
    let (wh_rep, mut lease_rep) = match fresh_gate
        .gate_delivery_with_cipher(p.path(), &req_disk_replay, NOW_MS + 3_000, &cipher)
        .expect("gate replay")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert!(matches!(
        commit_accepted_delivery_at(
            p.path(),
            &mut fresh_gate,
            CommitDelivery {
                webhook: &wh_rep,
                raw_body: req_disk_replay.body(),
                expected_revision: None,
            },
            &mut lease_rep,
            NOW_MS + 3_000,
            &TimeZone::UTC,
        )
        .expect("disk replay"),
        CommitOutcome::DuplicateSignedReplay { .. }
    ));
    assert!(lease_rep.is_some());

    // 5. Never-started failed request allows retrying the same repeatId once waiting is empty.
    let key_hash = webhook_key_hash(BOT_ID, ENTRY_SIG, "k-retry");
    let dedup_key = format!("webhook:{ENTRY_SIG}:{}:rep-retry", &key_hash[..16]);
    let conn = Connection::open(p.path().join("state/bots.db")).expect("open db");
    insert_db_request(
        &conn,
        "req_never_started",
        BOT_ID,
        None,
        0,
        NOW_MS - 1_000,
        &json!({
            "id": "req_never_started",
            "botId": BOT_ID,
            "status": "failed",
            "dedupKey": dedup_key,
            "source": { "kind": "webhook", "webhookId": ENTRY_SIG, "webhookKey": "k-retry" }
        }),
    );
    drop(conn);

    p.write_json(
        "state/bots-runtime.json",
        &json!({
            "version": 1,
            "webhookSignedSeen": {},
            "webhookDeliveries": {},
            "webhookSessions": {
                BOT_ID: {
                    "sessions": [{
                        "webhookId": ENTRY_SIG,
                        "keyHash": key_hash,
                        "requestId": "req_never_started",
                        "place": "\n/repo/app",
                        "lastUsedAt": NOW_MS - 1_000,
                        "waiting": [],
                        "seen": ["rep-retry"]
                    }],
                    "followUps": null
                }
            }
        }),
    );
    let body_retry = br#"{"sessionKey":"k-retry","attempt":2}"#;
    let req_retry = make_github_req(
        "wh_retry-ok",
        ENTRY_SIG,
        &[("x-github-delivery", "rep-retry")],
        body_retry,
    );
    let (wh_retry, mut lease_retry) = match gate
        .gate_delivery_with_cipher(p.path(), &req_retry, NOW_MS + 4_000, &cipher)
        .expect("gate retry")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert!(
        commit_accepted_delivery_at(
            p.path(),
            &mut gate,
            CommitDelivery {
                webhook: &wh_retry,
                raw_body: req_retry.body(),
                expected_revision: None,
            },
            &mut lease_retry,
            NOW_MS + 4_000,
            &TimeZone::UTC,
        )
        .expect("retry allowed")
        .is_committed()
    );
    assert!(lease_retry.is_none());
}

#[test]
fn unkeyed_commits_natively_and_preflight_errors_block_incompatible_db_running_sessions_and_legacy_migration()
 {
    // 1. Unkeyed delivery commits natively as a one-shot queue item and deduplicates repeats.
    let (p, cipher, mut gate) = setup_profile_with_gate("native-unkeyed");
    let conn = p.create_bots_db_v1();
    insert_db_request(
        &conn,
        "req_unkeyed_prev",
        BOT_ID,
        Some("sess-u1"),
        0,
        NOW_MS - 500,
        &json!({
            "id": "req_unkeyed_prev",
            "botId": BOT_ID,
            "status": "delivered",
            "dedupKey": format!("webhook:{ENTRY_SIG}:gh-unkeyed-dup"),
            "source": { "kind": "webhook", "webhookId": ENTRY_SIG }
        }),
    );
    drop(conn);

    // Unkeyed duplicate repeatId matching a started request in bots.db returns DuplicateRepeat.
    let dup_body = br#"{"action":"push"}"#;
    let dup_req = make_github_req(
        "wh_unkeyed-dup",
        ENTRY_SIG,
        &[("x-github-delivery", "gh-unkeyed-dup")],
        dup_body,
    );
    let (wh_dup, mut lease_dup) = match gate
        .gate_delivery_with_cipher(p.path(), &dup_req, NOW_MS, &cipher)
        .expect("gate unkeyed dup")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        commit_accepted_delivery_at(
            p.path(),
            &mut gate,
            CommitDelivery {
                webhook: &wh_dup,
                raw_body: dup_req.body(),
                expected_revision: None,
            },
            &mut lease_dup,
            NOW_MS,
            &TimeZone::UTC,
        )
        .expect("unkeyed dup"),
        CommitOutcome::DuplicateRepeat {
            repeat_id: "gh-unkeyed-dup".to_owned(),
            existing_request_id: Some("req_unkeyed_prev".to_owned()),
        }
    );
    assert!(lease_dup.is_some());

    // Fresh unkeyed delivery commits natively without needing a live handoff.
    let fresh_body = br#"{"action":"opened"}"#;
    let fresh_req = make_github_req(
        "wh_unkeyed-1",
        ENTRY_SIG,
        &[("x-github-delivery", "gh-unkeyed-1")],
        fresh_body,
    );
    let (wh, mut lease) = match gate
        .gate_delivery_with_cipher(p.path(), &fresh_req, NOW_MS + 10, &cipher)
        .expect("gate unkeyed")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    let out = commit_accepted_delivery_at(
        p.path(),
        &mut gate,
        CommitDelivery {
            webhook: &wh,
            raw_body: fresh_req.body(),
            expected_revision: None,
        },
        &mut lease,
        NOW_MS + 10,
        &TimeZone::UTC,
    )
    .expect("commit unkeyed");
    assert!(out.is_committed());
    assert!(lease.is_none());
    let conn = Connection::open(p.path().join("state/bots.db")).expect("db");
    let calls: i64 = conn
        .query_row("SELECT COUNT(*) FROM webhook_calls", [], |r| r.get(0))
        .expect("count");
    assert_eq!(calls, 1);
    drop(conn);

    // 2. Incompatible DB user_version != 1 fails before effects with IncompatibleSchema.
    let (p_v2, cipher_v2, mut gate_v2) = setup_profile_with_gate("preflight-db-v2");
    let conn_v2 = p_v2.create_bots_db_v1();
    conn_v2
        .execute_batch("PRAGMA user_version = 2;")
        .expect("bump version");
    drop(conn_v2);
    let keyed_body = br#"{"sessionKey":"k-v2"}"#;
    let keyed_req = make_github_req("wh_v2-1", ENTRY_SIG, &[], keyed_body);
    let (wh_v2, mut lease_v2) = match gate_v2
        .gate_delivery_with_cipher(p_v2.path(), &keyed_req, NOW_MS, &cipher_v2)
        .expect("gate v2")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        commit_accepted_delivery_at(
            p_v2.path(),
            &mut gate_v2,
            CommitDelivery {
                webhook: &wh_v2,
                raw_body: keyed_req.body(),
                expected_revision: None,
            },
            &mut lease_v2,
            NOW_MS,
            &TimeZone::UTC,
        ),
        Err(StateError::IncompatibleSchema)
    );
    assert!(lease_v2.is_some());
    assert!(!p_v2.path().join("state/bots-runtime.json").exists());

    // 3. Corrupt non-SQLite bots.db fails before effects with IncompatibleSchema.
    let (p_bad, cipher_bad, mut gate_bad) = setup_profile_with_gate("preflight-db-corrupt");
    p_bad.write("state/bots.db", "definitely-not-a-sqlite-file");
    let (wh_bad, mut lease_bad) = match gate_bad
        .gate_delivery_with_cipher(p_bad.path(), &keyed_req, NOW_MS, &cipher_bad)
        .expect("gate bad")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        commit_accepted_delivery_at(
            p_bad.path(),
            &mut gate_bad,
            CommitDelivery {
                webhook: &wh_bad,
                raw_body: keyed_req.body(),
                expected_revision: None,
            },
            &mut lease_bad,
            NOW_MS,
            &TimeZone::UTC,
        ),
        Err(StateError::IncompatibleSchema)
    );
    assert!(lease_bad.is_some());

    // 4. Active running-sessions.json fails before effects with SessionBusy.
    let (p_run, cipher_run, mut gate_run) = setup_profile_with_gate("preflight-running");
    p_run.write_json(
        "state/running-sessions.json",
        &json!({ "version": 1, "sessions": ["sess-live-1"] }),
    );
    let (wh_run, mut lease_run) = match gate_run
        .gate_delivery_with_cipher(p_run.path(), &keyed_req, NOW_MS, &cipher_run)
        .expect("gate run")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        commit_accepted_delivery_at(
            p_run.path(),
            &mut gate_run,
            CommitDelivery {
                webhook: &wh_run,
                raw_body: keyed_req.body(),
                expected_revision: None,
            },
            &mut lease_run,
            NOW_MS,
            &TimeZone::UTC,
        ),
        Err(StateError::SessionBusy)
    );
    assert!(lease_run.is_some());

    // 5. Unmigrated legacy bots-requests.json fails before effects with MigrationRequired.
    let (p_leg, cipher_leg, mut gate_leg) = setup_profile_with_gate("preflight-legacy");
    p_leg.write_json(
        "state/bots-requests.json",
        &json!({
            "version": 1,
            "requests": [{ "id": "req_legacy_1", "updatedAt": NOW_MS - 100 }]
        }),
    );
    let (wh_leg, mut lease_leg) = match gate_leg
        .gate_delivery_with_cipher(p_leg.path(), &keyed_req, NOW_MS, &cipher_leg)
        .expect("gate leg")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        commit_accepted_delivery_at(
            p_leg.path(),
            &mut gate_leg,
            CommitDelivery {
                webhook: &wh_leg,
                raw_body: keyed_req.body(),
                expected_revision: None,
            },
            &mut lease_leg,
            NOW_MS,
            &TimeZone::UTC,
        ),
        Err(StateError::MigrationRequired)
    );
    assert!(lease_leg.is_some());
}

#[test]
fn rejects_wrong_shapes_unsupported_versions_and_invalid_leases_without_mutation() {
    let (p, cipher, mut gate) = setup_profile_with_gate("wrong-shapes");

    // Version > 1 -> UnsupportedVersion without mutating gate.
    p.write_json(
        "state/bots-runtime.json",
        &json!({ "version": 2, "webhookSignedSeen": {} }),
    );
    assert_eq!(
        import_gate_signed_seen(p.path(), &mut gate, NOW_MS),
        Err(StateError::UnsupportedVersion)
    );

    // Wrong shapes across runtime fields.
    let bad_docs = [
        json!(["not-an-object"]),
        json!({ "version": "1", "webhookSignedSeen": {} }),
        json!({ "version": 0, "webhookSignedSeen": {} }),
        json!({ "version": 1, "webhookSignedSeen": [] }),
        json!({ "version": 1, "webhookSignedSeen": { "bad-key": NOW_MS + 1000 } }),
        json!({
            "version": 1,
            "webhookSignedSeen": { format!("github:{ENTRY_SIG}:{}", "a".repeat(64)): 0 }
        }),
        json!({ "version": 1, "webhookSessions": { "not-a-bot": { "sessions": [], "followUps": null } } }),
        json!({
            "version": 1,
            "webhookSessions": {
                BOT_ID: {
                    "sessions": [{
                        "webhookId": ENTRY_SIG,
                        "keyHash": "not-64-hex",
                        "requestId": null,
                        "place": "",
                        "lastUsedAt": NOW_MS,
                        "waiting": [],
                        "seen": []
                    }],
                    "followUps": null
                }
            }
        }),
        json!({
            "version": 1,
            "webhookDeliveries": {
                BOT_ID: [{
                    "id": "wh_1",
                    "webhookId": ENTRY_SIG,
                    "at": NOW_MS,
                    "status": "unknown_status"
                }]
            }
        }),
    ];
    for bad in &bad_docs {
        p.write_json("state/bots-runtime.json", bad);
        assert_eq!(
            import_gate_signed_seen(p.path(), &mut gate, NOW_MS),
            Err(StateError::WrongShape),
            "expected WrongShape for {bad}"
        );
    }

    // Invalid lease cases must fail with StateError::InvalidLease before disk access.
    p.write_json(
        "state/bots-runtime.json",
        &json!({ "version": 1, "webhookSignedSeen": {}, "webhookSessions": {}, "webhookDeliveries": {} }),
    );
    let body = br#"{"sessionKey":"k-lease"}"#;
    let req = make_github_req("wh_lease-1", ENTRY_SIG, &[], body);
    let (wh, mut lease) = match gate
        .gate_delivery_with_cipher(p.path(), &req, NOW_MS, &cipher)
        .expect("gate")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    let mut missing_lease = None;
    assert_eq!(
        commit_accepted_delivery_at(
            p.path(),
            &mut gate,
            CommitDelivery {
                webhook: &wh,
                raw_body: req.body(),
                expected_revision: None,
            },
            &mut missing_lease,
            NOW_MS,
            &TimeZone::UTC,
        ),
        Err(StateError::InvalidLease)
    );
    gate.clear_signed_seen();
    assert_eq!(
        commit_accepted_delivery_at(
            p.path(),
            &mut gate,
            CommitDelivery {
                webhook: &wh,
                raw_body: req.body(),
                expected_revision: None,
            },
            &mut lease,
            NOW_MS,
            &TimeZone::UTC,
        ),
        Err(StateError::InvalidLease)
    );
}

#[test]
fn rejects_concurrent_updates_via_revision_threads_and_locked_sqlite() {
    let (p, cipher, mut gate) = setup_profile_with_gate("concurrency");
    let _conn = p.create_bots_db_v1();
    p.write_json(
        "state/bots-runtime.json",
        &json!({
            "version": 1,
            "pendingReports": {},
            "webhookSignedSeen": {},
            "webhookSessions": {},
            "webhookDeliveries": {}
        }),
    );

    // 1. External edit invalidates expected_revision and returns ConcurrentUpdate before effects.
    let imported = import_gate_signed_seen(p.path(), &mut gate, NOW_MS).expect("import");
    p.write_json(
        "state/bots-runtime.json",
        &json!({
            "version": 1,
            "pendingReports": { BOT_ID: ["external-edit"] },
            "webhookSignedSeen": {},
            "webhookSessions": {},
            "webhookDeliveries": {}
        }),
    );
    let body1 = br#"{"sessionKey":"k-occ"}"#;
    let req1 = make_github_req("wh_occ-1", ENTRY_SIG, &[], body1);
    let (wh1, mut lease1) = match gate
        .gate_delivery_with_cipher(p.path(), &req1, NOW_MS, &cipher)
        .expect("gate")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        commit_accepted_delivery_at(
            p.path(),
            &mut gate,
            CommitDelivery {
                webhook: &wh1,
                raw_body: req1.body(),
                expected_revision: Some(&imported.revision),
            },
            &mut lease1,
            NOW_MS,
            &TimeZone::UTC,
        )
        .expect("occ"),
        CommitOutcome::ConcurrentUpdate
    );
    assert!(lease1.is_some());
    assert_eq!(
        p.read_json("state/bots-runtime.json")["pendingReports"][BOT_ID],
        json!(["external-edit"])
    );
    gate.settle_delivery(lease1.take().unwrap(), DeliveryOutcome::Failed, NOW_MS);

    // 2. Exclusive SQLite lock on bots.db produces ConcurrentUpdate without touching runtime JSON.
    let rev_before_lock = read_runtime_revision(p.path()).expect("rev");
    let locker = Connection::open(p.path().join("state/bots.db")).expect("locker conn");
    locker
        .execute_batch("BEGIN EXCLUSIVE;")
        .expect("exclusive lock");
    let req_lock = make_github_req("wh_occ-lock", ENTRY_SIG, &[], body1);
    let (wh_lock, mut lease_lock) = match gate
        .gate_delivery_with_cipher(p.path(), &req_lock, NOW_MS + 500, &cipher)
        .expect("gate lock")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        commit_accepted_delivery_at(
            p.path(),
            &mut gate,
            CommitDelivery {
                webhook: &wh_lock,
                raw_body: req_lock.body(),
                expected_revision: Some(&rev_before_lock),
            },
            &mut lease_lock,
            NOW_MS + 500,
            &TimeZone::UTC,
        )
        .expect("busy db"),
        CommitOutcome::ConcurrentUpdate
    );
    assert!(lease_lock.is_some());
    assert_eq!(
        read_runtime_revision(p.path()).expect("still same"),
        rev_before_lock
    );
    locker.execute_batch("ROLLBACK;").expect("unlock");
    drop(locker);
    gate.settle_delivery(
        lease_lock.take().unwrap(),
        DeliveryOutcome::Failed,
        NOW_MS + 500,
    );

    // 3. Two threads racing with the same expected_revision: one commits, one gets ConcurrentUpdate.
    let shared_rev = read_runtime_revision(p.path()).expect("shared rev");
    let barrier = Arc::new(Barrier::new(2));
    let profile_path = p.path().to_path_buf();
    let handles: Vec<_> = (0..2)
        .map(|i| {
            let b = Arc::clone(&barrier);
            let prof = profile_path.clone();
            let rev = shared_rev.clone();
            thread::spawn(move || {
                let c = TestXorCipher::enabled();
                let mut g = match preflight_with_cipher(&prof, &default_settings(), &c)
                    .expect("thread preflight")
                {
                    InboundPreflight::Ready(g) => g,
                    other => panic!("expected Ready, got {other:?}"),
                };
                let body = format!(r#"{{"sessionKey":"race-{i}"}}"#).into_bytes();
                let ts = NOW_SECS.to_string();
                let req = InboundRequest::from_parts(
                    format!("wh_race-{i}"),
                    ENTRY_SIG.to_owned(),
                    "POST",
                    hdrs(&[
                        ("x-kettu-timestamp", &ts),
                        (
                            "x-kettu-signature",
                            &kettu_sig(TEST_SECRET, NOW_SECS, &body),
                        ),
                        ("content-type", "application/json"),
                    ]),
                    None,
                    body,
                    NOW_MS + 1_000,
                )
                .expect("race req");
                let (wh, mut l) = match g
                    .gate_delivery_with_cipher(&prof, &req, NOW_MS + 1_000, &c)
                    .expect("race gate")
                {
                    DeliveryGate::Execute { webhook, lease } => (webhook, lease),
                    other => panic!("expected Execute, got {other:?}"),
                };
                b.wait();
                commit_accepted_delivery_at(
                    &prof,
                    &mut g,
                    CommitDelivery {
                        webhook: &wh,
                        raw_body: req.body(),
                        expected_revision: Some(&rev),
                    },
                    &mut l,
                    NOW_MS + 1_000,
                    &TimeZone::UTC,
                )
                .expect("race commit")
            })
        })
        .collect();

    let outcomes: Vec<CommitOutcome> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();
    let committed_count = outcomes.iter().filter(|o| o.is_committed()).count();
    let concurrent_count = outcomes
        .iter()
        .filter(|o| matches!(o, CommitOutcome::ConcurrentUpdate))
        .count();
    assert_eq!(committed_count, 1);
    assert_eq!(concurrent_count, 1);
    let _ = p.read_json("state/bots-runtime.json");
}

#[test]
fn enforces_daily_limit_rechecks_bot_state_and_renders_titles_and_data_safely() {
    // 1. Daily limit reached across followUps + waiting + db requests.
    let cipher = TestXorCipher::enabled();
    let p = TempProfile::new("daily-limit");
    write_signed_in_account(&p);
    write_sealed_secrets(&p, &json!({ ENTRY_SIG: TEST_SECRET }), &cipher);
    p.write_json(
        &format!("bots/{BOT_ID}/bot.json"),
        &bot_json_with_limits(
            BOT_ID,
            json!([{
                "id": ENTRY_SIG,
                "name": "Limited Hook",
                "instruction": "Check daily quota",
                "enabled": true,
                "authMode": "signature"
            }]),
            json!([]),
            Some(2),
            false,
        ),
    );
    let conn = p.create_bots_db_v1();
    insert_db_request(
        &conn,
        "req_today_1",
        BOT_ID,
        Some("s1"),
        0,
        NOW_MS - 10_000,
        &json!({ "id": "req_today_1", "botId": BOT_ID, "status": "delivered", "startedAt": NOW_MS - 9_000 }),
    );
    drop(conn);
    p.write_json(
        "state/bots-runtime.json",
        &json!({
            "version": 1,
            "webhookSignedSeen": {},
            "webhookDeliveries": {},
            "webhookSessions": {
                BOT_ID: {
                    "sessions": [],
                    "followUps": { "at": NOW_MS - 5_000, "count": 1 }
                }
            }
        }),
    );

    let mut gate = ready_gate(&p, &cipher);
    let body = br#"{"sessionKey":"quota-k1"}"#;
    let req = make_github_req("wh_quota-1", ENTRY_SIG, &[], body);
    let (wh, mut lease) = match gate
        .gate_delivery_with_cipher(p.path(), &req, NOW_MS, &cipher)
        .expect("gate quota")
    {
        DeliveryGate::Execute { webhook, lease } => (webhook, lease),
        other => panic!("expected Execute, got {other:?}"),
    };
    assert_eq!(
        commit_accepted_delivery_at(
            p.path(),
            &mut gate,
            CommitDelivery {
                webhook: &wh,
                raw_body: req.body(),
                expected_revision: None,
            },
            &mut lease,
            NOW_MS,
            &TimeZone::UTC,
        )
        .expect("daily limit"),
        CommitOutcome::RateLimited {
            cause: "daily_limit"
        }
    );
    assert!(lease.is_some());

    // 2. Bot paused on disk after preflight -> Rejected before effects.
    p.write_json(
        &format!("bots/{BOT_ID}/bot.json"),
        &bot_json_with_limits(
            BOT_ID,
            json!([{
                "id": ENTRY_SIG,
                "name": "Limited Hook",
                "instruction": "Check daily quota",
                "enabled": true,
                "authMode": "signature"
            }]),
            json!([]),
            None,
            true,
        ),
    );
    assert!(matches!(
        commit_accepted_delivery_at(
            p.path(),
            &mut gate,
            CommitDelivery {
                webhook: &wh,
                raw_body: req.body(),
                expected_revision: None,
            },
            &mut lease,
            NOW_MS,
            &TimeZone::UTC,
        )
        .expect("paused"),
        CommitOutcome::Rejected {
            cause: Some("paused"),
            ..
        }
    ));
    assert!(lease.is_some());

    // 3. Rendering helpers and safe Debug redaction.
    assert_eq!(
        render_webhook_work_title(
            "MR Hook",
            "wh_mr-1",
            Some("application/json"),
            br#"{"object_kind":"merge_request","object_attributes":{"iid":108}}"#,
        ),
        "#108 MR Hook"
    );
    let fallback_title = render_webhook_work_title("Plain", "wh_plain-1", None, b"hello");
    assert!(fallback_title.starts_with('[') && fallback_title.ends_with("] Plain"));

    let rendered_bin = render_webhook_data(&wh, &[0xff, 0xfe, 0x00, 0x01]);
    assert!(rendered_bin.contains("```base64"));
    let dbg_str = format!(
        "{:?}",
        CommitDelivery {
            webhook: &wh,
            raw_body: b"super-sensitive-body-token",
            expected_revision: None,
        }
    );
    assert!(!dbg_str.contains("super-sensitive-body-token"));

    // Verify constant bounds match TS values.
    assert_eq!(MAX_SESSION_REPEAT_SEEN, 200);
    assert_eq!(WEBHOOK_SEEN_MS, 10 * 60_000);
    assert_eq!(GITHUB_WEBHOOK_SEEN_MS, 30 * 24 * 60 * 60_000);
}
