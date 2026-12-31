use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use jiff::tz::TimeZone;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::desktop::account::vault::CredentialCipher;

use super::super::state::DeliveryStoreKind;
use super::super::{
    DeliveryOutcome, InboundGate, InboundPreflight, InboundRequest, preflight_with_cipher,
};
use super::{
    DeniedOutcome, NeedsHostReason, RepeatSource, RouteDecision, RouteError, RouteState,
    StorageErrorKind, WakeReason, route_with_cipher_at,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

// 2026-06-15T12:00:00Z
const NOW_MS: i64 = 1_781_524_800_000;
const NOW_SECS: i64 = NOW_MS / 1000;

const BOT_ID: &str = "bot-route01";
const ENTRY_SIG: &str = "wh_route_sig_012345678";
const ENTRY_TOK: &str = "wh_route_tok_012345678";
const TEST_SECRET: &str = "whsec_route_test_canary_0123456789abcdef";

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

struct TempProfile {
    dir: PathBuf,
}

impl TempProfile {
    fn new(label: &str) -> Self {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kettu-bots-inbound-route-test-{}-{}-{}",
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
                "id": "acct-route-01",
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

fn bot_json(
    id: &str,
    paused: bool,
    max_daily: Option<i64>,
    calls_per_minute: Option<u32>,
) -> Value {
    let mut sig_hook = json!({
        "id": ENTRY_SIG,
        "name": "PR Review",
        "instruction": "Review the pull request.",
        "enabled": true,
        "authMode": "signature",
        "maxLevel": "read",
        "createdAt": 1_700_000_000_000i64,
        "secretAt": 1_700_000_000_000i64
    });
    if let Some(cpm) = calls_per_minute {
        sig_hook["callsPerMinute"] = json!(cpm);
    }
    json!({
        "id": id,
        "name": "RouteBot",
        "handle": "routebot",
        "description": "Route test bot",
        "avatar": { "kind": "preset", "preset": "fox", "palette": "indigo" },
        "agentId": "claude-code",
        "model": "claude-sonnet-4-5",
        "effort": "high",
        "grants": [],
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
        "createdAt": 1_700_000_000_000i64,
        "webhooks": [
            sig_hook,
            {
                "id": ENTRY_TOK,
                "name": "Deploy Hook",
                "instruction": "Check deployment status.",
                "enabled": true,
                "authMode": "token",
                "maxLevel": "read",
                "createdAt": 1_700_000_000_000i64,
                "secretAt": 1_700_000_000_000i64
            }
        ]
    })
}

fn build_gate(profile: &TempProfile, cipher: &dyn CredentialCipher) -> InboundGate {
    match preflight_with_cipher(profile.path(), &default_settings(), cipher).expect("preflight ok")
    {
        InboundPreflight::Ready(gate) => gate,
        other => panic!("expected Ready gate, got {other:?}"),
    }
}

fn setup_profile(
    label: &str,
    max_daily: Option<i64>,
    calls_per_minute: Option<u32>,
) -> (TempProfile, TestXorCipher, RouteState) {
    let profile = TempProfile::new(label);
    let cipher = TestXorCipher::enabled();
    write_signed_in_account(&profile);
    write_sealed_secrets(
        &profile,
        &json!({ ENTRY_SIG: TEST_SECRET, ENTRY_TOK: TEST_SECRET }),
        &cipher,
    );
    profile.write_json(
        &format!("bots/{BOT_ID}/bot.json"),
        &bot_json(BOT_ID, false, max_daily, calls_per_minute),
    );
    let gate = build_gate(&profile, &cipher);
    (profile, cipher, RouteState::new(gate))
}

fn signed_keyed_req(
    delivery_id: &str,
    key: &str,
    repeat_id: Option<&str>,
    body: &[u8],
) -> InboundRequest {
    let sig = kettu_sig(TEST_SECRET, NOW_SECS, body);
    let ts = NOW_SECS.to_string();
    let mut headers = hdrs(&[
        ("content-type", "application/json"),
        ("x-kettu-signature", &sig),
        ("x-kettu-timestamp", &ts),
        ("x-kettu-key", key),
    ]);
    if let Some(rid) = repeat_id {
        headers.insert("x-kettu-delivery".to_owned(), rid.to_owned());
    }
    InboundRequest::from_parts(
        delivery_id.to_owned(),
        ENTRY_SIG.to_owned(),
        "POST",
        headers,
        None,
        body.to_vec(),
        NOW_MS,
    )
    .expect("valid signed keyed request")
}

fn native_profile(label: &str) -> (TempProfile, TestXorCipher, RouteState, Connection) {
    let (profile, cipher, _) = setup_profile(label, Some(5), None);
    let conn = profile.create_bots_db_v1();
    let mut raw = bot_json(BOT_ID, false, Some(5), None);
    raw["agentId"] = json!("codex");
    raw["model"] = json!("test-model");
    profile.write_json(&format!("bots/{BOT_ID}/bot.json"), &raw);
    profile.write(&format!("bots/{BOT_ID}/ROLE.md"), "Check the build.");
    let gate = build_gate(&profile, &cipher);
    let route = RouteState::open_native(profile.path(), gate, NOW_MS).unwrap();
    assert!(super::super::state::work::supported(profile.path()).is_ok());
    (profile, cipher, route, conn)
}

fn call_row(db: &Connection, id: &str) -> Value {
    let raw: String = db
        .query_row("SELECT json FROM webhook_calls WHERE id=?1", [id], |row| {
            row.get(0)
        })
        .unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[test]
fn native_deadlines_defer_only_unowned_work_to_the_live_manager() {
    use super::super::state::work;
    use crate::desktop::background::{broker_deadlines, broker_deadlines_active};
    use crate::desktop::management::{
        Management,
        turn::{JobOrigin, Writer},
    };

    let (p, cipher, _, _db) = native_profile("deadlines");
    let mut raw = bot_json(BOT_ID, false, Some(5), None);
    raw["agentId"] = json!("codex");
    raw["model"] = json!("test-model");
    for hook in raw["webhooks"].as_array_mut().unwrap() {
        hook["authMode"] = json!("none");
    }
    let config = format!("bots/{BOT_ID}/bot.json");
    p.write_json(&config, &raw);
    let settings = default_settings();
    let deadlines = || broker_deadlines(p.path(), &settings, NOW_MS).unwrap();
    let none = broker_deadlines(p.path(), &json!({"cloud":{"enabled":false}}), NOW_MS).unwrap();
    assert!(!none.native_hooks);
    assert!(!none.host_due(NOW_MS));
    let mut route = RouteState::open_native(p.path(), build_gate(&p, &cipher), NOW_MS).unwrap();
    let req = signed_keyed_req("wh_running", "build", None, br#"{"key":1}"#);
    let decision = route
        .route_with_cipher_at(p.path(), &req, NOW_MS, &cipher, &TimeZone::UTC)
        .unwrap();
    assert!(decision.is_committed());
    assert!(deadlines().native_hooks);
    assert!(!deadlines().host_due(NOW_MS));
    let mut work = work::next(p.path(), NOW_MS).unwrap().unwrap();
    work.claim(p.path(), NOW_MS).unwrap();
    let session = Management::default()
        .create_job(
            p.path(),
            &json!({"action":"createLocal","agentId":work.agent,"projectPath":work.project,
            "options":{"mode":"read-only","model":work.model,"thought_level":work.effort}}),
            &[],
            &[],
            JobOrigin::Bot(&work.bot),
            NOW_MS as u64,
        )
        .unwrap();
    assert!(Writer::open(p.path(), &session).is_err());
    let writer = Writer::open_job(p.path(), &session, JobOrigin::Bot(&work.bot)).unwrap();
    assert_eq!(writer.mode.as_deref(), Some("read-only"));
    assert_eq!(writer.cwd, Path::new(&work.project));
    drop(writer);
    work.bind(p.path(), &session, NOW_MS).unwrap();
    let running =
        broker_deadlines_active(p.path(), &settings, NOW_MS, false, false, Some(&work)).unwrap();
    assert!(running.native_hooks);
    assert!(!running.host_due(NOW_MS));
    assert!(deadlines().host_due(NOW_MS));
    work.finish(p.path(), Ok("ok"), NOW_MS + 1).unwrap();
    assert!(!deadlines().host_due(NOW_MS));
    raw["agentId"] = json!("claude-code");
    p.write_json(&config, &raw);
    assert!(deadlines().host_due(NOW_MS));
}

#[test]
fn native_one_shot_dispatch_persists_a_scoped_request_and_deduplicates() {
    use super::super::state::work;
    let (p, cipher, mut route, db) = native_profile("one-shot");
    let req = |delivery: &str| {
        InboundRequest::from_parts(
            delivery.into(),
            ENTRY_TOK.into(),
            "POST",
            hdrs(&[
                ("x-kettu-token", TEST_SECRET),
                ("x-kettu-delivery", "external-1"),
                ("content-type", "application/json"),
            ]),
            None,
            br#"{"value":"pipeline-123"}"#.to_vec(),
            NOW_MS,
        )
        .unwrap()
    };
    let first = route
        .route_with_cipher_at(p.path(), &req("wh_first"), NOW_MS, &cipher, &TimeZone::UTC)
        .unwrap();
    assert!(first.is_committed());
    assert_eq!(first.acks()[0].http_status, 202);
    let duplicate = route
        .route_with_cipher_at(p.path(), &req("wh_retry"), NOW_MS, &cipher, &TimeZone::UTC)
        .unwrap();
    assert!(matches!(duplicate, RouteDecision::RepeatAccepted { .. }));
    let mut job = work::next(p.path(), NOW_MS).unwrap().unwrap();
    assert_eq!(job.bot["role"], "work");
    assert_eq!(job.bot["visibility"], "bot_private");
    assert_eq!(job.bot["sourceKind"], "webhook");
    assert!(job.prompt.contains("Check the build."));
    assert!(job.prompt.contains("Check deployment status."));
    assert!(job.prompt.contains("pipeline-123"));
    assert!(!job.prompt.contains(TEST_SECRET));
    let request = job.bot["requestId"].clone();
    job.claim(p.path(), NOW_MS).unwrap();
    assert!(work::next(p.path(), NOW_MS).unwrap().is_none());
    job.bind(p.path(), "s-native", NOW_MS + 1).unwrap();
    job.finish(p.path(), Ok("Ready"), NOW_MS + 2).unwrap();
    let row: String = db
        .query_row(
            "SELECT json FROM requests WHERE session_id='s-native' AND open=0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let row: Value = serde_json::from_str(&row).unwrap();
    assert_eq!(row["id"], request);
    assert_eq!(row["source"]["webhookKey"], Value::Null);
    assert_eq!(row["status"], "delivered");
    assert_eq!(row["summary"], "Ready");
    assert_eq!(call_row(&db, "wh_first")["result"], "done");
    let again = route
        .route_with_cipher_at(
            p.path(),
            &req("wh_again"),
            NOW_MS + 3,
            &cipher,
            &TimeZone::UTC,
        )
        .unwrap();
    assert!(matches!(again, RouteDecision::RepeatAccepted { .. }));
    assert!(work::next(p.path(), NOW_MS + 3).unwrap().is_none());
}

#[test]
fn native_keyed_calls_serialize_and_keep_ownership_through_failure() {
    use super::super::state::work;
    let (p, cipher, mut route, db) = native_profile("keyed");
    let mut dispatch = |id, bytes: &[u8]| {
        route
            .route_with_cipher_at(
                p.path(),
                &signed_keyed_req(id, "build", None, bytes),
                NOW_MS,
                &cipher,
                &TimeZone::UTC,
            )
            .unwrap()
    };
    assert!(dispatch("wh_one", b"first").is_committed());
    let mut stale = work::next(p.path(), NOW_MS).unwrap().unwrap();
    assert!(dispatch("wh_two", b"second").is_committed());
    assert_eq!(stale.claim(p.path(), NOW_MS), Err("webhook_changed"));
    let mut job = work::next(p.path(), NOW_MS).unwrap().unwrap();
    let bot = job.bot.clone();
    job.claim(p.path(), NOW_MS).unwrap();
    job.bind(p.path(), "s-job", NOW_MS + 1).unwrap();
    job.finish(p.path(), Ok("ok"), NOW_MS + 2).unwrap();
    let mut job = work::next(p.path(), NOW_MS + 3).unwrap().unwrap();
    assert_eq!(job.bot, bot);
    assert_eq!(job.session.as_deref(), Some("s-job"));
    assert!(job.prompt.contains("second"));
    job.claim(p.path(), NOW_MS + 3).unwrap();
    assert_eq!(
        job.bind(p.path(), "unrelated", NOW_MS + 3),
        Err("webhook_changed")
    );
    job.bind(p.path(), "s-job", NOW_MS + 4).unwrap();
    job.finish(p.path(), Err(TEST_SECRET), NOW_MS + 5).unwrap();
    assert!(work::next(p.path(), NOW_MS + 6).unwrap().is_none());
    assert_eq!(call_row(&db, "wh_one")["result"], "done");
    assert_eq!(call_row(&db, "wh_two")["outcome"], "joined");
    assert_eq!(call_row(&db, "wh_two")["result"], "failed");
    let row: String = db
        .query_row(
            "SELECT json FROM requests WHERE session_id='s-job' AND open=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!row.contains(TEST_SECRET));
    assert_eq!(
        serde_json::from_str::<Value>(&row).unwrap()["failureSeen"],
        false
    );
}

#[test]
fn native_queue_rechecks_changes_before_dispatch() {
    use super::super::state::work;
    let (p, cipher, mut route, _db) = native_profile("restriction");
    let call = signed_keyed_req("wh_test", "build", None, b"first");
    let result = route
        .route_with_cipher_at(p.path(), &call, NOW_MS, &cipher, &TimeZone::UTC)
        .unwrap();
    assert!(result.is_committed());
    let file = format!("bots/{BOT_ID}/bot.json");
    let raw = p.read_json(&file);
    for key in ["maxLevel", "callbackUrl", "project"] {
        let mut changed = raw.clone();
        changed["webhooks"][0][key] = match key {
            "maxLevel" => json!("full"),
            "callbackUrl" => json!("https://callback.example.invalid/"),
            _ => json!({"path":"/repo","hostId":"other"}),
        };
        p.write_json(&file, &changed);
        assert_eq!(work::supported(p.path()), Err("needs_host"));
        assert_eq!(work::next(p.path(), NOW_MS).err(), Some("needs_host"));
    }
    p.write_json(&file, &raw);
    let mut work = work::next(p.path(), NOW_MS).unwrap().unwrap();
    work.claim(p.path(), NOW_MS).unwrap();
    work.finish(p.path(), Err("agent_unavailable"), NOW_MS + 1)
        .unwrap();
    assert_eq!(call_row(&_db, "wh_test")["cause"], "start_failed");
}

fn token_keyed_req(
    delivery_id: &str,
    key: &str,
    repeat_id: Option<&str>,
    body: &[u8],
) -> InboundRequest {
    let mut headers = hdrs(&[
        ("content-type", "application/json"),
        ("x-kettu-token", TEST_SECRET),
        ("x-kettu-key", key),
    ]);
    if let Some(rid) = repeat_id {
        headers.insert("x-kettu-delivery".to_owned(), rid.to_owned());
    }
    InboundRequest::from_parts(
        delivery_id.to_owned(),
        ENTRY_TOK.to_owned(),
        "POST",
        headers,
        None,
        body.to_vec(),
        NOW_MS,
    )
    .expect("valid token keyed request")
}

struct FailingWriter;

impl io::Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
    }
}

#[test]
fn committed_keyed_signed_delivery_acks_persists_and_wakes_for_drain() {
    let (profile, cipher, mut state) = setup_profile("commit-signed", None, None);
    let _conn = profile.create_bots_db_v1();
    let body = br#"{"pull_request":{"number":42},"action":"opened"}"#;
    let req = signed_keyed_req("wh_commit1", "pr-42", Some("rep-42"), body);

    let decision = route_with_cipher_at(
        &mut state,
        profile.path(),
        &req,
        NOW_MS,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("route succeeds");

    assert!(decision.is_committed());
    assert_eq!(decision.wake_reason(), Some(WakeReason::DrainQueuedWebhook));
    assert_eq!(decision.acks().len(), 1);
    assert_eq!(decision.acks()[0].delivery_id, "wh_commit1");
    assert_eq!(decision.acks()[0].http_status, 202);
    let ack_json: Value = serde_json::from_str(&decision.acks()[0].frame).expect("ack json");
    assert_eq!(
        ack_json,
        json!({"type": "webhook_ack", "deliveryId": "wh_commit1", "status": "accepted"})
    );

    match decision {
        RouteDecision::Committed { committed, .. } => {
            assert_eq!(committed.delivery_store, DeliveryStoreKind::BotsDb);
            assert_eq!(committed.session_binding.queue_len, 1);
            assert!(committed.session_binding.created_session);
            assert!(committed.signed_seen_persisted);
            assert!(committed.needs_agent_drain);
        }
        other => panic!("expected Committed, got {other:?}"),
    }
    assert_eq!(state.in_flight_count(), 0);
    assert_eq!(state.signed_seen_count(), 1);
    assert!(state.runtime_revision().is_some());

    // Exact signed replay hits in-memory fast path with accepted ack and no wake.
    let replay = signed_keyed_req("wh_commit2", "pr-42", Some("rep-42"), body);
    let rep_decision = route_with_cipher_at(
        &mut state,
        profile.path(),
        &replay,
        NOW_MS + 1000,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("replay succeeds");
    assert_eq!(rep_decision.wake_reason(), None);
    assert_eq!(rep_decision.acks().len(), 1);
    assert_eq!(rep_decision.acks()[0].delivery_id, "wh_commit2");
    assert_eq!(rep_decision.acks()[0].http_status, 202);
    assert!(matches!(
        rep_decision,
        RouteDecision::RepeatAccepted {
            source: RepeatSource::InMemorySignedReplay,
            ..
        }
    ));

    let runtime = profile.read_json("state/bots-runtime.json");
    assert_eq!(
        runtime["webhookSessions"][BOT_ID]["sessions"][0]["waiting"]
            .as_array()
            .expect("waiting array")
            .len(),
        1
    );
}

#[test]
fn unsigned_token_delivery_commits_to_runtime_fallback_and_dedups_repeat_and_delivery_id() {
    let (profile, cipher, mut state) = setup_profile("commit-token", None, None);
    let body = br#"{"deploy":"ok"}"#;
    let req = token_keyed_req("wh_tok1", "deploy-1", Some("dep-rep-1"), body);

    let decision = route_with_cipher_at(
        &mut state,
        profile.path(),
        &req,
        NOW_MS,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("token commit");

    assert_eq!(decision.wake_reason(), Some(WakeReason::DrainQueuedWebhook));
    assert_eq!(decision.acks().len(), 1);
    assert_eq!(decision.acks()[0].http_status, 202);
    match decision {
        RouteDecision::Committed { committed, .. } => {
            assert_eq!(committed.delivery_store, DeliveryStoreKind::RuntimeFallback);
            assert!(!committed.signed_seen_persisted);
            assert!(committed.settled.is_none());
        }
        other => panic!("expected Committed, got {other:?}"),
    }

    // Same repeatId -> RepeatAccepted without duplicating queued call or waking.
    let dup_repeat = token_keyed_req("wh_tok2", "deploy-1", Some("dep-rep-1"), body);
    let rep = route_with_cipher_at(
        &mut state,
        profile.path(),
        &dup_repeat,
        NOW_MS + 1000,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("repeat ok");
    assert_eq!(rep.wake_reason(), None);
    assert_eq!(rep.acks().len(), 1);
    assert_eq!(rep.acks()[0].delivery_id, "wh_tok2");
    assert!(matches!(
        rep,
        RouteDecision::RepeatAccepted {
            source: RepeatSource::DuplicateRepeat { ref repeat_id, .. },
            ..
        } if repeat_id == "dep-rep-1"
    ));

    // Same connector deliveryId -> RepeatAccepted (DuplicateDelivery).
    let dup_delivery = token_keyed_req("wh_tok1", "deploy-1", None, body);
    let dup = route_with_cipher_at(
        &mut state,
        profile.path(),
        &dup_delivery,
        NOW_MS + 2000,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("dup delivery ok");
    assert_eq!(dup.wake_reason(), None);
    assert!(matches!(
        dup,
        RouteDecision::RepeatAccepted {
            source: RepeatSource::DuplicateDelivery,
            ..
        }
    ));
}

#[test]
fn persisted_signed_replay_works_with_or_without_startup_sync() {
    let (profile, cipher, mut state1) = setup_profile("restart-replay", None, None);
    let body = br#"{"issue":{"number":7}}"#;
    let first = signed_keyed_req("wh_r1", "issue-7", None, body);
    assert!(
        route_with_cipher_at(
            &mut state1,
            profile.path(),
            &first,
            NOW_MS,
            &cipher,
            &TimeZone::UTC,
        )
        .expect("first commit")
        .is_committed()
    );

    // Cold restart without sync: state.rs catches DuplicateSignedReplay on disk.
    let mut state2 = RouteState::new(build_gate(&profile, &cipher));
    let replay2 = signed_keyed_req("wh_r2", "issue-7", None, body);
    let dec2 = route_with_cipher_at(
        &mut state2,
        profile.path(),
        &replay2,
        NOW_MS + 1000,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("disk replay ok");
    assert_eq!(dec2.wake_reason(), None);
    assert_eq!(dec2.acks().len(), 1);
    assert_eq!(dec2.acks()[0].http_status, 202);
    assert!(matches!(
        dec2,
        RouteDecision::RepeatAccepted {
            source: RepeatSource::PersistedSignedReplay { .. },
            ..
        }
    ));
    assert_eq!(state2.in_flight_count(), 0);
    assert_eq!(state2.signed_seen_count(), 1);

    // Cold restart with `RouteState::open`: fast-path in-memory signed replay.
    let mut state3 = RouteState::open(profile.path(), build_gate(&profile, &cipher), NOW_MS + 2000)
        .expect("open state");
    assert_eq!(state3.signed_seen_count(), 1);
    let replay3 = signed_keyed_req("wh_r3", "issue-7", None, body);
    let dec3 = route_with_cipher_at(
        &mut state3,
        profile.path(),
        &replay3,
        NOW_MS + 2000,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("memory replay ok");
    assert!(matches!(
        dec3,
        RouteDecision::RepeatAccepted {
            source: RepeatSource::InMemorySignedReplay,
            ..
        }
    ));
}

#[test]
fn denied_decisions_emit_exact_ack_frames_without_side_effects_or_poisoning() {
    let (profile, cipher, mut state) = setup_profile("denied", Some(1), Some(2));
    let body = br#"{"event":"ping"}"#;

    // 1. Invalid signature -> 401, no runtime file created.
    let bad_sig = InboundRequest::from_parts(
        "wh_bad1".into(),
        ENTRY_SIG.into(),
        "POST",
        hdrs(&[
            ("x-kettu-signature", "sha256=deadbeef"),
            ("x-kettu-timestamp", &NOW_SECS.to_string()),
        ]),
        None,
        body.to_vec(),
        NOW_MS,
    )
    .expect("valid request");
    let dec_bad = route_with_cipher_at(
        &mut state,
        profile.path(),
        &bad_sig,
        NOW_MS,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("bad sig decision");
    assert_eq!(dec_bad.wake_reason(), None);
    assert_eq!(dec_bad.acks()[0].http_status, 401);
    assert!(matches!(
        dec_bad,
        RouteDecision::Denied {
            outcome: DeniedOutcome::InvalidSignature,
            bot_id: None,
            ..
        }
    ));
    assert!(!profile.path().join("state/bots-runtime.json").exists());

    // 2. Bad sessionKey -> 409 bad_key.
    let bad_key_body = br#"{"sessionKey":"has spaces"}"#;
    let sig_bk = kettu_sig(TEST_SECRET, NOW_SECS, bad_key_body);
    let bad_key_req = InboundRequest::from_parts(
        "wh_bad2".into(),
        ENTRY_SIG.into(),
        "POST",
        hdrs(&[
            ("content-type", "application/json"),
            ("x-kettu-signature", &sig_bk),
            ("x-kettu-timestamp", &NOW_SECS.to_string()),
        ]),
        None,
        bad_key_body.to_vec(),
        NOW_MS,
    )
    .expect("bad key request");
    let dec_bk = route_with_cipher_at(
        &mut state,
        profile.path(),
        &bad_key_req,
        NOW_MS,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("bad key decision");
    assert_eq!(dec_bk.acks()[0].http_status, 409);
    assert!(matches!(
        dec_bk,
        RouteDecision::Denied {
            outcome: DeniedOutcome::Rejected {
                cause: Some("bad_key"),
                ..
            },
            ..
        }
    ));

    // 3. Commit 1 delivery (exhausts callsPerMinute=2 in same minute and maxDaily=1).
    let ok_req = signed_keyed_req("wh_ok1", "k1", None, body);
    assert!(
        route_with_cipher_at(
            &mut state,
            profile.path(),
            &ok_req,
            NOW_MS,
            &cipher,
            &TimeZone::UTC,
        )
        .expect("commit 1")
        .is_committed()
    );

    // Per-minute traffic limit -> 429 too_many from InboundGate.
    let over_cpm = signed_keyed_req("wh_cpm3", "k2", None, br#"{"event":"cpm"}"#);
    let dec_cpm = route_with_cipher_at(
        &mut state,
        profile.path(),
        &over_cpm,
        NOW_MS,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("cpm limit decision");
    assert_eq!(dec_cpm.wake_reason(), None);
    assert_eq!(dec_cpm.acks()[0].http_status, 429);
    assert!(matches!(
        dec_cpm,
        RouteDecision::Denied {
            outcome: DeniedOutcome::RateLimited {
                cause: Some("too_many")
            },
            bot_id: None,
            ..
        }
    ));

    // Next minute clears traffic ring; hits maxDaily=1 -> 429 daily_limit without poisoning dedup.

    let daily_body = br#"{"event":"second"}"#;
    let over_daily = signed_keyed_req("wh_daily2", "k2", None, daily_body);
    let dec_daily = route_with_cipher_at(
        &mut state,
        profile.path(),
        &over_daily,
        NOW_MS + 61_000,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("daily limit decision");
    assert_eq!(dec_daily.wake_reason(), None);
    assert_eq!(dec_daily.acks()[0].http_status, 429);
    assert!(matches!(
        dec_daily,
        RouteDecision::Denied {
            outcome: DeniedOutcome::RateLimited {
                cause: Some("daily_limit")
            },
            bot_id: Some(ref b),
            ..
        } if b == BOT_ID
    ));
    assert_eq!(state.in_flight_count(), 0);
    // Only the first committed delivery is in signed_seen; the rate-limited one is not.
    assert_eq!(state.signed_seen_count(), 1);

    // 4. Bot paused on disk after preflight -> 409 paused, lease released cleanly.
    profile.write_json(
        &format!("bots/{BOT_ID}/bot.json"),
        &bot_json(BOT_ID, true, None, None),
    );
    let paused_req = signed_keyed_req("wh_paused1", "k3", None, br#"{"event":"paused"}"#);
    let dec_paused = route_with_cipher_at(
        &mut state,
        profile.path(),
        &paused_req,
        NOW_MS + 122_000,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("paused decision");
    assert_eq!(dec_paused.acks()[0].http_status, 409);
    assert!(matches!(
        dec_paused,
        RouteDecision::Denied {
            outcome: DeniedOutcome::Rejected {
                cause: Some("paused"),
                ..
            },
            ..
        }
    ));
    assert_eq!(state.in_flight_count(), 0);
    assert_eq!(state.signed_seen_count(), 1);
}

#[test]
fn unkeyed_delivery_hands_off_privately_coalesces_duplicates_and_redacts_debug() {
    let (profile, cipher, mut state) = setup_profile("handoff-unkeyed", None, None);
    let raw_body: Vec<u8> = vec![
        0x7b, 0x22, 0x73, 0x65, 0x63, 0x72, 0x65, 0x74, 0xff, 0x00, 0x7d,
    ];
    let sig = github_sig(TEST_SECRET, &raw_body);
    let canary_hdr = "hdr_canary_never_in_debug_98765";
    let canary_query = "token=qry_canary_never_in_debug_54321&env=prod";

    let req = InboundRequest::from_parts(
        "wh_live1".into(),
        ENTRY_SIG.into(),
        "POST",
        hdrs(&[
            ("x-hub-signature-256", &sig),
            ("x-custom-auth", canary_hdr),
            ("x-github-event", "push"),
        ]),
        Some(canary_query.into()),
        raw_body.clone(),
        NOW_MS,
    )
    .expect("valid unkeyed signed request");

    let dec = route_with_cipher_at(
        &mut state,
        profile.path(),
        &req,
        NOW_MS,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("handoff decision");

    assert!(dec.is_needs_host());
    assert!(
        dec.acks().is_empty(),
        "must never ack before worker handles"
    );
    assert_eq!(
        dec.wake_reason(),
        Some(WakeReason::LiveWebhookHandoff(
            NeedsHostReason::RequiresAgentContinuation
        ))
    );
    assert!(!profile.path().join("state/bots-runtime.json").exists());
    assert_eq!(state.in_flight_count(), 1);

    let handoff = match dec {
        RouteDecision::NeedsHost(h) => h,
        other => panic!("expected NeedsHost, got {other:?}"),
    };
    assert_eq!(handoff.delivery_id(), "wh_live1");
    assert_eq!(handoff.entry_id(), ENTRY_SIG);
    assert_eq!(handoff.bot_id(), Some(BOT_ID));
    assert_eq!(handoff.auth_kind(), Some("github"));
    assert!(handoff.has_signed_lease());

    // Debug output must never expose secrets, headers, query, or body bytes.
    let dbg = format!("{handoff:?}");
    assert!(!dbg.contains(TEST_SECRET));
    assert!(!dbg.contains(&sig));
    assert!(!dbg.contains(canary_hdr));
    assert!(!dbg.contains("qry_canary"));
    assert!(!dbg.contains("secret"));

    // Concurrent duplicate signed delivery coalesces as InFlight (no ack, no second handoff).
    let dup_req = InboundRequest::from_parts(
        "wh_live2".into(),
        ENTRY_SIG.into(),
        "POST",
        hdrs(&[("x-hub-signature-256", &sig), ("x-github-event", "push")]),
        None,
        raw_body,
        NOW_MS + 100,
    )
    .expect("valid duplicate request");
    let dup_dec = route_with_cipher_at(
        &mut state,
        profile.path(),
        &dup_req,
        NOW_MS + 100,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("in-flight decision");
    assert!(dup_dec.acks().is_empty());
    assert_eq!(dup_dec.wake_reason(), None);
    assert!(matches!(
        dup_dec,
        RouteDecision::InFlight {
            ref delivery_id,
            ref primary_delivery_id,
            ..
        } if delivery_id == "wh_live2" && primary_delivery_id == "wh_live1"
    ));

    // Single-use private stdin write produces one exact NDJSON connector frame.
    let mut stdin_pipe = Vec::new();
    let lease = handoff
        .write_private_stdin_line(&mut stdin_pipe)
        .expect("write stdin line");
    assert_eq!(stdin_pipe.last(), Some(&b'\n'));
    let line = std::str::from_utf8(&stdin_pipe[..stdin_pipe.len() - 1]).expect("utf8 line");
    assert!(!line.contains('\n'));
    let round_tripped = InboundRequest::parse_connector_frame(line)
        .expect("parse handoff frame")
        .expect("webhook frame");
    assert_eq!(round_tripped, req);

    // Worker accepts primary -> settles BOTH primary and coalesced waiter!
    let settled = state.settle_handoff(lease, DeliveryOutcome::Accepted, NOW_MS + 500);
    assert!(settled.persisted_changed);
    assert_eq!(state.in_flight_count(), 0);
    assert_eq!(state.signed_seen_count(), 1);
    assert_eq!(settled.acks.len(), 2);
    assert_eq!(settled.acks[0].delivery_id, "wh_live1");
    assert_eq!(settled.acks[0].http_status, 202);
    assert_eq!(settled.acks[1].delivery_id, "wh_live2");
    assert_eq!(settled.acks[1].http_status, 202);
}

#[test]
fn failed_stdin_write_and_cancel_release_lease_without_poisoning_or_false_ack() {
    let (profile, cipher, mut state) = setup_profile("handoff-cancel", None, None);
    let body = br#"{"hello":"world"}"#;
    let sig = github_sig(TEST_SECRET, body);
    let make_req = |id: &str| {
        InboundRequest::from_parts(
            id.into(),
            ENTRY_SIG.into(),
            "POST",
            hdrs(&[("x-hub-signature-256", &sig)]),
            None,
            body.to_vec(),
            NOW_MS,
        )
        .expect("valid req")
    };

    // Write failure returns lease while scrubbing payload; settling Failed clears in_flight.
    let dec = route_with_cipher_at(
        &mut state,
        profile.path(),
        &make_req("wh_fail1"),
        NOW_MS,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("handoff");
    let handoff = match dec {
        RouteDecision::NeedsHost(h) => h,
        other => panic!("expected NeedsHost, got {other:?}"),
    };
    let err = handoff
        .write_private_stdin_line(&mut FailingWriter)
        .expect_err("broken pipe");
    let err_dbg = format!("{err:?}");
    assert!(!err_dbg.contains(TEST_SECRET));
    assert!(!err_dbg.contains(&sig));
    let settled = state.settle_handoff(err.into_lease(), DeliveryOutcome::Failed, NOW_MS + 10);
    assert!(settled.acks.is_empty());
    assert!(!settled.persisted_changed);
    assert_eq!(state.in_flight_count(), 0);
    assert_eq!(state.signed_seen_count(), 0);

    // Retry executes fresh (dedup was NOT poisoned), and `cancel_handoff` cleans up.
    let dec2 = route_with_cipher_at(
        &mut state,
        profile.path(),
        &make_req("wh_fail2"),
        NOW_MS + 20,
        &cipher,
        &TimeZone::UTC,
    )
    .expect("retry handoff");
    let handoff2 = match dec2 {
        RouteDecision::NeedsHost(h) => h,
        other => panic!("expected NeedsHost, got {other:?}"),
    };
    let cancelled = state.cancel_handoff(handoff2, NOW_MS + 30);
    assert!(cancelled.acks.is_empty());
    assert_eq!(state.in_flight_count(), 0);
    assert_eq!(state.signed_seen_count(), 0);
}

#[test]
fn preflight_needs_host_reasons_cover_secret_store_schema_migration_and_runtime_version() {
    // 1. Secret store unavailable (cipher disabled) -> pure preflight NeedsHost.
    let (profile, _cipher, mut state) = setup_profile("preflight-secret", None, None);
    let disabled = TestXorCipher::disabled();
    let req = signed_keyed_req("wh_sec1", "k1", None, br#"{"x":1}"#);
    let dec = route_with_cipher_at(
        &mut state,
        profile.path(),
        &req,
        NOW_MS,
        &disabled,
        &TimeZone::UTC,
    )
    .expect("secret preflight handoff");
    match dec {
        RouteDecision::NeedsHost(h) => {
            assert_eq!(h.reason(), NeedsHostReason::SecretStoreUnavailable);
            assert_eq!(h.bot_id(), None);
            assert_eq!(h.auth_kind(), None);
            assert!(!h.has_signed_lease());
            let (payload, lease) = h.into_private_stdin_payload();
            let parsed = InboundRequest::parse_connector_frame(payload.as_str().expect("utf8"))
                .expect("valid frame")
                .expect("webhook");
            assert_eq!(parsed, req);
            let settled = state.settle_handoff(lease, DeliveryOutcome::Accepted, NOW_MS + 10);
            assert_eq!(settled.acks.len(), 1);
            assert_eq!(settled.acks[0].http_status, 202);
        }
        other => panic!("expected NeedsHost(SecretStoreUnavailable), got {other:?}"),
    }

    // 2. Active running-sessions.json -> RequiresAgentContinuation.
    let (profile2, cipher2, mut state2) = setup_profile("preflight-running", None, None);
    profile2.write_json(
        "state/running-sessions.json",
        &json!({ "version": 1, "sessions": [{ "id": "sess-1" }] }),
    );
    let dec2 = route_with_cipher_at(
        &mut state2,
        profile2.path(),
        &signed_keyed_req("wh_run1", "k1", None, br#"{"x":1}"#),
        NOW_MS,
        &cipher2,
        &TimeZone::UTC,
    )
    .expect("running sessions handoff");
    assert!(matches!(
        dec2,
        RouteDecision::NeedsHost(ref h)
            if h.reason() == NeedsHostReason::RequiresAgentContinuation
    ));

    // 3. Incompatible bots.db schema version -> IncompatibleDbSchema.
    let (profile3, cipher3, mut state3) = setup_profile("preflight-dbver", None, None);
    {
        let conn = profile3.create_bots_db_v1();
        conn.execute_batch("PRAGMA user_version = 99;")
            .expect("bump user_version");
    }
    let dec3 = route_with_cipher_at(
        &mut state3,
        profile3.path(),
        &signed_keyed_req("wh_dbv1", "k1", None, br#"{"x":1}"#),
        NOW_MS,
        &cipher3,
        &TimeZone::UTC,
    )
    .expect("db schema handoff");
    assert!(matches!(
        dec3,
        RouteDecision::NeedsHost(ref h) if h.reason() == NeedsHostReason::IncompatibleDbSchema
    ));

    // 4. Unmigrated legacy bots-requests.json -> RequiresHostMigration.
    let (profile4, cipher4, mut state4) = setup_profile("preflight-legacy", None, None);
    profile4.write_json(
        "state/bots-requests.json",
        &json!({
            "version": 1,
            "requests": [{ "id": "req-legacy-1", "updatedAt": NOW_MS }]
        }),
    );
    let dec4 = route_with_cipher_at(
        &mut state4,
        profile4.path(),
        &signed_keyed_req("wh_leg1", "k1", None, br#"{"x":1}"#),
        NOW_MS,
        &cipher4,
        &TimeZone::UTC,
    )
    .expect("legacy migration handoff");
    assert!(matches!(
        dec4,
        RouteDecision::NeedsHost(ref h) if h.reason() == NeedsHostReason::RequiresHostMigration
    ));

    // 5. Unsupported bots-runtime.json version -> UnsupportedStateVersion.
    let (profile5, cipher5, mut state5) = setup_profile("preflight-rtver", None, None);
    profile5.write_json("state/bots-runtime.json", &json!({ "version": 2 }));
    let dec5 = route_with_cipher_at(
        &mut state5,
        profile5.path(),
        &signed_keyed_req("wh_rtv1", "k1", None, br#"{"x":1}"#),
        NOW_MS,
        &cipher5,
        &TimeZone::UTC,
    )
    .expect("runtime version handoff");
    assert!(matches!(
        dec5,
        RouteDecision::NeedsHost(ref h) if h.reason() == NeedsHostReason::UnsupportedStateVersion
    ));

    // 6. Wrong shape bots-runtime.json -> IncompatibleRuntimeState.
    let (profile6, cipher6, mut state6) = setup_profile("preflight-shape", None, None);
    profile6.write_json(
        "state/bots-runtime.json",
        &json!({ "version": 1, "webhookSignedSeen": "not-an-object" }),
    );
    let dec6 = route_with_cipher_at(
        &mut state6,
        profile6.path(),
        &signed_keyed_req("wh_shp1", "k1", None, br#"{"x":1}"#),
        NOW_MS,
        &cipher6,
        &TimeZone::UTC,
    )
    .expect("runtime shape handoff");
    assert!(matches!(
        dec6,
        RouteDecision::NeedsHost(ref h)
            if h.reason() == NeedsHostReason::IncompatibleRuntimeState
    ));
}

#[test]
fn ambiguous_storage_and_profile_errors_are_isolated_from_needs_host() {
    // 1. Negative timestamp -> InvalidInput before touching gate.
    let (profile, cipher, mut state) = setup_profile("err-isolation", None, None);
    let req = signed_keyed_req("wh_err1", "k1", None, br#"{"x":1}"#);
    assert_eq!(
        route_with_cipher_at(
            &mut state,
            profile.path(),
            &req,
            -1,
            &cipher,
            &TimeZone::UTC
        )
        .expect_err("negative now"),
        RouteError::InvalidInput
    );
    assert_eq!(
        route_with_cipher_at(
            &mut state,
            Path::new(""),
            &req,
            NOW_MS,
            &cipher,
            &TimeZone::UTC,
        )
        .expect_err("empty profile"),
        RouteError::InvalidProfile
    );

    // 2. DatabaseError (corrupt request JSON inside valid v1 bots.db) -> AmbiguousStorage::Database,
    //    never NeedsHost, lease released cleanly.
    {
        let conn = profile.create_bots_db_v1();
        conn.execute(
            "INSERT INTO requests (id, bot_id, host_id, session_id, task_id, open, archived, \
             created_at, updated_at, parent_id, source_session, thread_id, outside, json) \
             VALUES (?1, ?2, NULL, NULL, 'task-1', 0, 0, ?3, ?3, NULL, NULL, NULL, 1, ?4)",
            params!["req-corrupt-1", BOT_ID, NOW_MS, "{not-valid-json"],
        )
        .expect("insert corrupt request row");
    }
    let db_err = route_with_cipher_at(
        &mut state,
        profile.path(),
        &req,
        NOW_MS,
        &cipher,
        &TimeZone::UTC,
    )
    .expect_err("database error isolated");
    assert!(db_err.is_ambiguous_storage());
    assert_eq!(db_err.code(), "ambiguous_database_error");
    assert!(matches!(
        db_err,
        RouteError::AmbiguousStorage {
            kind: StorageErrorKind::Database,
            ref delivery_id,
            ..
        } if delivery_id == "wh_err1"
    ));
    assert_eq!(state.in_flight_count(), 0);
    assert_eq!(state.signed_seen_count(), 0);

    // 3. Invalid profile layout (`state` is a regular file, not a dir) -> InvalidProfile, never NeedsHost.
    let (profile2, cipher2, mut state2) = setup_profile("err-state-file", None, None);
    profile2.write("state", "not a directory");
    let prof_err = route_with_cipher_at(
        &mut state2,
        profile2.path(),
        &signed_keyed_req("wh_err2", "k1", None, br#"{"x":2}"#),
        NOW_MS,
        &cipher2,
        &TimeZone::UTC,
    )
    .expect_err("state file is invalid profile");
    assert_eq!(prof_err, RouteError::InvalidProfile);
    assert_eq!(state2.in_flight_count(), 0);
    assert_eq!(state2.signed_seen_count(), 0);

    // 4. Pre-write SQLite busy lock (`BEGIN EXCLUSIVE` held) -> retryable 429 Denied, not NeedsHost.
    let (profile3, cipher3, mut state3) = setup_profile("err-db-busy", None, None);
    let locker = profile3.create_bots_db_v1();
    locker
        .execute_batch("BEGIN EXCLUSIVE;")
        .expect("acquire exclusive lock");
    let busy_dec = route_with_cipher_at(
        &mut state3,
        profile3.path(),
        &signed_keyed_req("wh_busy1", "k1", None, br#"{"x":3}"#),
        NOW_MS,
        &cipher3,
        &TimeZone::UTC,
    )
    .expect("busy is retryable 429");
    assert!(!busy_dec.is_needs_host());
    assert_eq!(busy_dec.acks().len(), 1);
    assert_eq!(busy_dec.acks()[0].http_status, 429);
    assert!(matches!(
        busy_dec,
        RouteDecision::Denied {
            outcome: DeniedOutcome::RateLimited {
                cause: Some("concurrent_update")
            },
            ..
        }
    ));
    assert_eq!(state3.in_flight_count(), 0);
    assert_eq!(state3.signed_seen_count(), 0);
    drop(locker);
}

#[cfg(windows)]
#[test]
fn windows_locked_runtime_file_triggers_ambiguous_io_not_needs_host() {
    use std::os::windows::fs::OpenOptionsExt;

    let (profile, cipher, mut state) = setup_profile("err-win-io", None, None);
    profile.write_json(
        "state/bots-runtime.json",
        &json!({ "version": 1, "webhookSignedSeen": {}, "webhookSessions": {} }),
    );
    let runtime_path = profile.path().join("state").join("bots-runtime.json");
    let _exclusive = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&runtime_path)
        .expect("open runtime file exclusively");

    let req = signed_keyed_req("wh_io1", "k1", None, br#"{"x":4}"#);
    let err = route_with_cipher_at(
        &mut state,
        profile.path(),
        &req,
        NOW_MS,
        &cipher,
        &TimeZone::UTC,
    )
    .expect_err("exclusive lock causes ambiguous io");
    assert!(err.is_ambiguous_storage());
    assert_eq!(err.code(), "ambiguous_io_error");
    assert!(matches!(
        err,
        RouteError::AmbiguousStorage {
            kind: StorageErrorKind::Io,
            ref delivery_id,
            ..
        } if delivery_id == "wh_io1"
    ));
    assert_eq!(state.in_flight_count(), 0);
    assert_eq!(state.signed_seen_count(), 0);
}

#[test]
fn native_callback_signs_the_exact_result_and_persists_delivery() {
    use super::super::state::work;
    use std::io::{BufRead, BufReader, Read, Write};
    let (p, cipher, mut route, db) = native_profile("callback");
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let file = format!("bots/{BOT_ID}/bot.json");
    let mut raw = p.read_json(&file);
    raw["webhooks"][0]["callbackUrl"] =
        json!(format!("http://{}/result", listener.local_addr().unwrap()));
    p.write_json(&file, &raw);
    let call = signed_keyed_req("wh_callback", "build", None, b"first");
    assert!(
        route
            .route_with_cipher_at(p.path(), &call, NOW_MS, &cipher, &TimeZone::UTC)
            .unwrap()
            .is_committed()
    );
    work::supported(p.path()).unwrap();
    let mut work = work::next(p.path(), NOW_MS).unwrap().unwrap();
    assert!(work.prompt.contains("configured callback"));
    work.claim(p.path(), NOW_MS).unwrap();
    work.bind(p.path(), "callback-session", NOW_MS + 1).unwrap();
    let post = work
        .finish(p.path(), Ok("Build complete"), NOW_MS + 2)
        .unwrap()
        .unwrap();
    p.write_json(
        "market-keys.json",
        &json!({"version":3,"encrypted":false,
        "contents":{"botWebhookSecrets":{ENTRY_SIG:TEST_SECRET}}}),
    );
    let peer = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&mut socket);
        let mut fields = std::collections::HashMap::new();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("POST /result "));
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            let (k, v) = line.split_once(':').unwrap();
            fields.insert(k.to_ascii_lowercase(), v.trim().to_owned());
        }
        let mut bytes = vec![0; fields["content-length"].parse().unwrap()];
        reader.read_exact(&mut bytes).unwrap();
        assert_eq!(
            fields["x-kettu-signature"],
            kettu_sig(
                TEST_SECRET,
                fields["x-kettu-timestamp"].parse().unwrap(),
                &bytes
            )
        );
        let data: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(data["deliveryId"], "wh_callback");
        assert_eq!(data["status"], "done");
        assert_eq!(data["result"], "Build complete");
        assert!(!data.to_string().contains(TEST_SECRET));
        socket
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let (closing, stop) = std::sync::mpsc::channel();
    closing.send(()).unwrap();
    assert!(!post.deliver(p.path(), &stop));
    let sent = post.deliver(p.path(), &stop);
    assert!(sent);
    peer.join().unwrap();
    post.record(p.path(), sent).unwrap();
    assert_eq!(call_row(&db, "wh_callback")["callback"], "sent");
}

#[test]
fn native_bot_uses_only_explicit_full_access_and_respects_pending_holds() {
    use super::super::state::work;
    for (agent, mode) in [
        ("codex", "agent-full-access"),
        ("pi", "full-access"),
        ("gemini", "yolo"),
        ("opencode", "build"),
        ("antigravity", "dangerously-skip-permissions"),
    ] {
        let (p, cipher, mut route, _db) = native_profile("agent-policy");
        let file = format!("bots/{BOT_ID}/bot.json");
        let mut raw = p.read_json(&file);
        raw["webhooks"][0]["start"] = json!({"agentId":agent});
        raw["webhooks"][0]["maxLevel"] = json!("full");
        p.write_json(&file, &raw);
        let call = signed_keyed_req("wh_bot", "build", None, b"first");
        assert!(
            route
                .route_with_cipher_at(p.path(), &call, NOW_MS, &cipher, &TimeZone::UTC)
                .unwrap()
                .is_committed()
        );
        let work = work::next(p.path(), NOW_MS).unwrap().unwrap();
        assert_eq!(work.agent, agent);
        assert_eq!(work.mode, mode);
        raw["grantHolds"] = json!([{"kind":"webhook","webhookId":ENTRY_SIG}]);
        p.write_json(&file, &raw);
        assert_eq!(work::next(p.path(), NOW_MS).err(), Some("needs_host"));
    }
}
