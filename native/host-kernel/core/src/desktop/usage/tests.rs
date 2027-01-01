//! Unit, security, DST, and heavy-usage tests for `desktop::usage::today` and
//! `desktop::usage::service`. All tests run in isolated temporary directories and
//! never read or modify real user profiles or credentials.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};
use time::{Date, Month, UtcOffset};

use super::db::{FileCursorInput, UsageRowInput, UsageStore};
use super::locations::ScanEnv;
use super::prefs::USAGE_QUOTA_PREFS_FILE;
use super::pricing::{normalize_model, price_for};
use super::query::{service_with, service_with_env};
use super::time_ranges::{
    DAY_MS, HOUR_MS, MAX_USAGE_DAYS, clock_zones_with, day_starts_with, hour_starts_with,
    local_day_bounds_with,
};
use super::{
    LOG_READERS, QUARTER_MS, clear_record, local_day_bounds_now, reimport_with, service,
    settings_action, sync_with, today, today_for_bounds,
};

static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

struct TempProfile {
    path: PathBuf,
}

impl TempProfile {
    fn new(label: &str) -> Self {
        let seq = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "kettu-desktop-usage-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp profile dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn state_dir(&self) -> PathBuf {
        self.path.join("state")
    }

    fn db_path(&self) -> PathBuf {
        self.state_dir().join("usage.db")
    }

    fn write_state(&self, name: &str, value: &Value) {
        fs::create_dir_all(self.state_dir()).expect("create state dir");
        fs::write(
            self.state_dir().join(name),
            serde_json::to_string_pretty(value).expect("serialize state json"),
        )
        .expect("write state json");
    }
}

impl Drop for TempProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// Mirrors `Today` and `LogStatus` deserialization in `native/desktop/src/settings_live.rs`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientLogStatus {
    agent_id: String,
    rows: u64,
    failed: bool,
    found: Option<bool>,
    first: Option<i64>,
    synced_at: Option<i64>,
    shared_with: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ClientScanProgress {
    #[allow(dead_code)]
    bytes: u64,
    #[allow(dead_code)]
    done: u64,
}

#[derive(Debug, Deserialize)]
struct ClientToday {
    total: u64,
    cost: Option<f64>,
    unpriced: u64,
    scanning: bool,
    progress: Option<ClientScanProgress>,
    recorded: bool,
    logs: Vec<ClientLogStatus>,
}

// Mirrors `UsageSnapshot` deserialization in `native/desktop/src/usage_live.rs`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientTokenParts {
    input: f64,
    output: f64,
    reasoning: f64,
    cache_read: f64,
    cache_write: f64,
    requests: u64,
    #[serde(default)]
    unknown_requests: u64,
    turns: u64,
    cost: Option<f64>,
    unpriced_tokens: f64,
    cache_saved: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientDayUsage {
    day: usize,
    agent_id: String,
    #[serde(flatten)]
    parts: ClientTokenParts,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientHourUsage {
    hour: usize,
    agent_id: String,
    #[serde(flatten)]
    parts: ClientTokenParts,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientModelUsage {
    agent_id: String,
    model: String,
    #[serde(flatten)]
    parts: ClientTokenParts,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientProjectUsage {
    agent_id: String,
    project: Option<String>,
    name: Option<String>,
    #[serde(default)]
    scratch: bool,
    #[serde(flatten)]
    parts: ClientTokenParts,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientUsageSummary {
    days: Vec<ClientDayUsage>,
    clock: Vec<ClientHourUsage>,
    models: Vec<ClientModelUsage>,
    projects: Vec<ClientProjectUsage>,
    sources: BTreeMap<String, String>,
    first: Option<i64>,
    agents: Vec<String>,
    prices_as_of: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientUsageStatus {
    from_computer: bool,
    scanning: Option<Value>,
    record_since: Option<i64>,
    unavailable: bool,
    latest_synced_at: Option<i64>,
    found_agents: Vec<String>,
    log_earliest: Option<i64>,
    has_log_error: bool,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientQuotaPrefs {
    quota_sort: String,
    card_order: Vec<String>,
    ring_sources: Vec<String>,
    collapsed_sources: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientUsageSnapshot {
    action: String,
    generated_at: i64,
    today: i64,
    range: String,
    scope: String,
    range_from: i64,
    range_to: i64,
    clock_from: i64,
    clock_to: i64,
    compare_kind: String,
    compare_from: i64,
    compare_to: i64,
    starts: Vec<i64>,
    hour_starts: Option<Vec<i64>>,
    summary: ClientUsageSummary,
    recent_days: Option<Vec<ClientDayUsage>>,
    hours_summary: Option<ClientUsageSummary>,
    same_time_summary: Option<ClientUsageSummary>,
    status: ClientUsageStatus,
    limits: Vec<Value>,
    external_quotas: Value,
    quota_prefs: ClientQuotaPrefs,
    unreported_agents: Vec<String>,
    agent_names: BTreeMap<String, String>,
}

const V11_SCHEMA_SQL: &str = "
    PRAGMA journal_mode = WAL;
    CREATE TABLE usage (
        key TEXT PRIMARY KEY,
        source TEXT NOT NULL,
        agent_id TEXT NOT NULL,
        session_id TEXT,
        project TEXT,
        model TEXT NOT NULL,
        at INTEGER NOT NULL,
        input INTEGER NOT NULL,
        output INTEGER NOT NULL,
        reasoning INTEGER,
        cache_read INTEGER NOT NULL,
        cache_write INTEGER NOT NULL,
        cache_write_1h INTEGER NOT NULL,
        turn INTEGER NOT NULL,
        cost REAL,
        model_turn INTEGER NOT NULL DEFAULT 0,
        usage_unknown INTEGER NOT NULL DEFAULT 0
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE buckets (
        quarter INTEGER NOT NULL,
        source TEXT NOT NULL,
        agent_id TEXT NOT NULL,
        model TEXT NOT NULL,
        project TEXT NOT NULL,
        reported INTEGER NOT NULL DEFAULT 0,
        rows INTEGER NOT NULL,
        input INTEGER NOT NULL,
        output INTEGER NOT NULL,
        reasoning INTEGER NOT NULL,
        cache_read INTEGER NOT NULL,
        cache_write INTEGER NOT NULL,
        cache_write_1h INTEGER NOT NULL,
        turns INTEGER NOT NULL,
        cost REAL NOT NULL DEFAULT 0,
        model_turns INTEGER NOT NULL DEFAULT 0,
        unknown_requests INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (quarter, source, agent_id, model, project, reported)
    ) STRICT, WITHOUT ROWID;
    PRAGMA user_version = 11;
";

fn create_v11_db(profile: &TempProfile) -> Connection {
    fs::create_dir_all(profile.state_dir()).expect("create state dir");
    let conn = Connection::open(profile.db_path()).expect("create usage.db");
    conn.execute_batch(V11_SCHEMA_SQL).expect("init v11 schema");
    conn
}

#[allow(clippy::too_many_arguments)]
fn insert_bucket_full(
    conn: &Connection,
    quarter: i64,
    source: &str,
    agent_id: &str,
    model: &str,
    project: &str,
    reported: i64,
    rows: i64,
    input: i64,
    output: i64,
    reasoning: i64,
    cache_read: i64,
    cache_write: i64,
    cache_write_1h: i64,
    turns: i64,
    cost: f64,
    model_turns: i64,
    unknown_requests: i64,
) {
    conn.execute(
        "INSERT INTO buckets (
            quarter, source, agent_id, model, project, reported, rows,
            input, output, reasoning, cache_read, cache_write, cache_write_1h,
            turns, cost, model_turns, unknown_requests
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            quarter,
            source,
            agent_id,
            model,
            project,
            reported,
            rows,
            input,
            output,
            reasoning,
            cache_read,
            cache_write,
            cache_write_1h,
            turns,
            cost,
            model_turns,
            unknown_requests,
        ],
    )
    .expect("insert bucket");
}

#[allow(clippy::too_many_arguments)]
fn insert_bucket(
    conn: &Connection,
    quarter: i64,
    source: &str,
    agent_id: &str,
    model: &str,
    reported: i64,
    rows: i64,
    input: i64,
    output: i64,
    reasoning: i64,
    cache_read: i64,
    cache_write: i64,
    cache_write_1h: i64,
    cost: f64,
    unknown_requests: i64,
) {
    insert_bucket_full(
        conn,
        quarter,
        source,
        agent_id,
        model,
        "",
        reported,
        rows,
        input,
        output,
        reasoning,
        cache_read,
        cache_write,
        cache_write_1h,
        rows,
        cost,
        rows,
        unknown_requests,
    );
}

fn utc_offset(_: time::OffsetDateTime) -> Result<UtcOffset, &'static str> {
    Ok(UtcOffset::UTC)
}

fn fixed_offset(h: i8, m: i8) -> impl Fn(time::OffsetDateTime) -> Result<UtcOffset, &'static str> {
    let off = UtcOffset::from_hms(h, m, 0).unwrap();
    move |_| Ok(off)
}

// ---------------------------------------------------------------------------
// Preserved `today()` tests
// ---------------------------------------------------------------------------

#[test]
fn new_profile_without_db_returns_empty_and_creates_nothing() {
    let profile = TempProfile::new("empty");
    let raw = today(profile.path(), &json!({})).expect("empty profile should succeed");
    assert!(raw.get("progress").is_none());
    let parsed: ClientToday =
        serde_json::from_value(raw).expect("response must deserialize into desktop Today");
    assert_eq!(parsed.total, 0);
    assert_eq!(parsed.cost, None);
    assert_eq!(parsed.unpriced, 0);
    assert!(!parsed.scanning);
    assert!(parsed.progress.is_none());
    assert!(!parsed.recorded);
    assert_eq!(parsed.logs.len(), LOG_READERS.len());
    assert_eq!(parsed.logs[0].agent_id, "claude-code");
    assert_eq!(parsed.logs[1].agent_id, "codex");
    assert!(parsed.logs.iter().all(|log| {
        log.rows == 0
            && !log.failed
            && log.found.is_none()
            && log.first.is_none()
            && log.synced_at.is_none()
            && log.shared_with.is_none()
    }));
    assert!(!profile.state_dir().exists());

    let missing = profile.path().join("does-not-exist");
    let missing_res = today(
        &missing,
        &json!({ "version": 1, "usage": { "fromComputer": false } }),
    )
    .expect("missing profile should succeed");
    assert_eq!(missing_res["total"], 0);
    assert_eq!(missing_res["recorded"], false);
    assert!(!missing.exists());
}

#[test]
fn today_uses_recorded_totals_without_starting_a_log_scan_and_rejects_invalid_settings() {
    let profile = TempProfile::new("settings");
    let totals = today(
        profile.path(),
        &json!({ "version": 1, "usage": { "fromComputer": true } }),
    )
    .unwrap();
    assert_eq!(totals["total"], 0);
    assert_eq!(totals["scanning"], false);
    assert_eq!(totals["recorded"], false);
    assert!(!profile.state_dir().exists());
    assert_eq!(today(profile.path(), &json!(null)), Err("request_failed"));
    assert_eq!(today(profile.path(), &json!([])), Err("request_failed"));
    assert_eq!(
        today(profile.path(), &json!({ "version": 2 })),
        Err("request_failed")
    );
    assert_eq!(
        today(profile.path(), &json!({ "version": "1" })),
        Err("request_failed")
    );
    assert_eq!(
        today(profile.path(), &json!({ "usage": null })),
        Err("request_failed")
    );
    assert_eq!(
        today(
            profile.path(),
            &json!({ "usage": { "fromComputer": "false" } })
        ),
        Err("request_failed")
    );
    assert_eq!(
        today(profile.path(), &json!({ "addedAgents": "bad" })),
        Err("request_failed")
    );
    assert_eq!(
        today(
            profile.path(),
            &json!({ "addedAgents": [{ "id": "BAD_ID", "name": "x", "configDir": "y", "created": true }] })
        ),
        Err("request_failed")
    );
}

#[test]
fn seeded_v11_db_computes_exact_kettu_totals_costs_and_logs() {
    let profile = TempProfile::new("seeded");
    let day_start_q: i64 = 1_997_280; // 2026-12-18T00:00:00Z in 15-min quarters
    let day_end_q: i64 = day_start_q + 96;
    let from_ms = day_start_q * QUARTER_MS;
    let to_ms = day_end_q * QUARTER_MS;

    {
        let conn = create_v11_db(&profile);
        insert_bucket(
            &conn,
            day_start_q + 4,
            "kettu",
            "claude-code",
            "claude-opus-4-6-20260101",
            0,
            2,
            1_000,
            200,
            100,
            400,
            300,
            100,
            0.0,
            0,
        );
        insert_bucket(
            &conn,
            day_start_q + 8,
            "kettu",
            "antigravity",
            "gemini-4-helium-high",
            0,
            1,
            2_000,
            400,
            0,
            0,
            0,
            0,
            0.0,
            0,
        );
        insert_bucket(
            &conn,
            day_start_q + 10,
            "kettu",
            "codex",
            "custom-reported-model",
            1,
            1,
            500,
            250,
            0,
            0,
            0,
            0,
            0.42,
            0,
        );
        insert_bucket(
            &conn,
            day_start_q + 12,
            "kettu",
            "codex",
            "unknown-local-model-xyz",
            0,
            1,
            700,
            300,
            0,
            0,
            0,
            0,
            0.0,
            0,
        );
        insert_bucket(
            &conn,
            day_start_q + 14,
            "kettu",
            "claude-code",
            "claude-opus-4-6",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0.0,
            3,
        );
        insert_bucket(
            &conn,
            day_start_q - 10,
            "log",
            "codex",
            "gpt-5",
            0,
            5,
            99_000,
            1_000,
            0,
            0,
            0,
            0,
            0.0,
            2,
        );
        insert_bucket(
            &conn,
            day_start_q + 2,
            "log",
            "codex",
            "gpt-5",
            0,
            3,
            50_000,
            5_000,
            0,
            0,
            0,
            0,
            0.0,
            0,
        );
        insert_bucket(
            &conn,
            day_start_q - 1,
            "kettu",
            "codex",
            "custom-reported-model",
            1,
            1,
            8_000,
            2_000,
            0,
            0,
            0,
            0,
            9.99,
            0,
        );
        insert_bucket(
            &conn,
            day_end_q,
            "kettu",
            "codex",
            "custom-reported-model",
            1,
            1,
            8_000,
            2_000,
            0,
            0,
            0,
            0,
            9.99,
            0,
        );
    }

    let settings = json!({
        "version": 1,
        "usage": { "fromComputer": false },
        "addedAgents": [
            {
                "id": "codex~work",
                "name": "Codex Work",
                "configDir": "C:/example/work",
                "created": true,
                "sharedConfig": true
            },
            {
                "id": "antigravity~extra",
                "name": "Agy Extra",
                "configDir": "C:/example/agy",
                "created": true
            }
        ]
    });

    let raw = today_for_bounds(profile.path(), &settings, from_ms, to_ms)
        .expect("seeded db should succeed");
    let parsed: ClientToday =
        serde_json::from_value(raw).expect("seeded response must deserialize");

    assert_eq!(parsed.total, 6_150);
    assert_eq!(parsed.unpriced, 1_000);
    let expected_cost = 0.005 + 0.0075 + 0.0002 + 0.00125 + 0.001 + 0.003 + 0.003 + 0.42;
    let actual_cost = parsed.cost.expect("cost should be present");
    assert!(
        (actual_cost - expected_cost).abs() < 1e-12,
        "actual={actual_cost}, expected={expected_cost}"
    );
    assert!(!parsed.scanning);
    assert!(parsed.recorded);

    assert_eq!(parsed.logs.len(), LOG_READERS.len() + 1);
    let codex_pos = parsed
        .logs
        .iter()
        .position(|l| l.agent_id == "codex")
        .expect("codex log entry");
    let codex_log = &parsed.logs[codex_pos];
    assert_eq!(codex_log.rows, 10);
    assert_eq!(codex_log.first, Some((day_start_q - 10) * QUARTER_MS));
    assert_eq!(codex_log.shared_with, None);

    let work_log = &parsed.logs[codex_pos + 1];
    assert_eq!(work_log.agent_id, "codex~work");
    assert_eq!(work_log.rows, 0);
    assert_eq!(work_log.first, None);
    assert_eq!(work_log.shared_with.as_deref(), Some("codex"));
    assert!(
        !parsed
            .logs
            .iter()
            .any(|l| l.agent_id == "antigravity~extra")
    );
    assert!(!profile.state_dir().join("usage.db-shm").exists());
}

#[test]
fn unknown_only_and_yesterday_and_log_only_cases() {
    let day_start_q: i64 = 1_997_280;
    let from_ms = day_start_q * QUARTER_MS;
    let to_ms = (day_start_q + 96) * QUARTER_MS;

    let p1 = TempProfile::new("unknown-only");
    {
        let conn = create_v11_db(&p1);
        insert_bucket(
            &conn,
            day_start_q + 1,
            "kettu",
            "claude-code",
            "claude-opus-4-6",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0.0,
            2,
        );
    }
    let r1: ClientToday = serde_json::from_value(
        today_for_bounds(p1.path(), &json!({}), from_ms, to_ms).expect("unknown-only ok"),
    )
    .expect("deserialize");
    assert_eq!(r1.total, 0);
    assert_eq!(r1.cost, None);
    assert_eq!(r1.unpriced, 0);
    assert!(r1.recorded);

    let p2 = TempProfile::new("yesterday-only");
    {
        let conn = create_v11_db(&p2);
        insert_bucket(
            &conn,
            day_start_q - 5,
            "kettu",
            "codex",
            "custom-model",
            1,
            1,
            100,
            50,
            0,
            0,
            0,
            0,
            0.05,
            0,
        );
    }
    let r2: ClientToday = serde_json::from_value(
        today_for_bounds(p2.path(), &json!({}), from_ms, to_ms).expect("yesterday ok"),
    )
    .expect("deserialize");
    assert_eq!(r2.total, 0);
    assert_eq!(r2.cost, None);
    assert!(r2.recorded);

    let p3 = TempProfile::new("log-only");
    {
        let conn = create_v11_db(&p3);
        insert_bucket(
            &conn,
            day_start_q + 1,
            "log",
            "claude-code",
            "claude-opus-4-6",
            0,
            4,
            5_000,
            1_000,
            0,
            0,
            0,
            0,
            0.0,
            0,
        );
    }
    let r3: ClientToday = serde_json::from_value(
        today_for_bounds(p3.path(), &json!({}), from_ms, to_ms).expect("log-only ok"),
    )
    .expect("deserialize");
    assert_eq!(r3.total, 0);
    assert_eq!(r3.cost, None);
    assert!(!r3.recorded);
    assert_eq!(r3.logs[0].agent_id, "claude-code");
    assert_eq!(r3.logs[0].rows, 4);
    assert_eq!(r3.logs[0].first, Some((day_start_q + 1) * QUARTER_MS));
}

#[test]
fn corrupt_outdated_newer_and_invalid_dbs_return_explicit_errors() {
    let day_start_q: i64 = 1_997_280;
    let from_ms = day_start_q * QUARTER_MS;
    let to_ms = (day_start_q + 96) * QUARTER_MS;

    let p_corrupt = TempProfile::new("corrupt");
    fs::create_dir_all(p_corrupt.state_dir()).unwrap();
    fs::write(p_corrupt.db_path(), b"not a sqlite database at all").unwrap();
    assert_eq!(
        today_for_bounds(p_corrupt.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );

    let p_zero = TempProfile::new("zero");
    fs::create_dir_all(p_zero.state_dir()).unwrap();
    fs::write(p_zero.db_path(), b"").unwrap();
    assert_eq!(
        today_for_bounds(p_zero.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );

    let p_old = TempProfile::new("v10");
    {
        let conn = create_v11_db(&p_old);
        conn.execute_batch("PRAGMA user_version = 10;").unwrap();
    }
    assert_eq!(
        today_for_bounds(p_old.path(), &json!({}), from_ms, to_ms),
        Err("unsupported_version")
    );

    let p_new = TempProfile::new("v12");
    {
        let conn = create_v11_db(&p_new);
        conn.execute_batch("PRAGMA user_version = 12;").unwrap();
    }
    assert_eq!(
        today_for_bounds(p_new.path(), &json!({}), from_ms, to_ms),
        Err("unsupported_version")
    );

    let p_missing_tbl = TempProfile::new("missing-tbl");
    fs::create_dir_all(p_missing_tbl.state_dir()).unwrap();
    {
        let conn = Connection::open(p_missing_tbl.db_path()).unwrap();
        conn.execute_batch("CREATE TABLE usage (key TEXT PRIMARY KEY); PRAGMA user_version = 11;")
            .unwrap();
    }
    assert_eq!(
        today_for_bounds(p_missing_tbl.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );

    let p_bad_row = TempProfile::new("bad-row");
    {
        let conn = create_v11_db(&p_bad_row);
        insert_bucket(
            &conn,
            day_start_q + 1,
            "kettu",
            "codex",
            "gpt-5",
            2,
            1,
            10,
            10,
            0,
            0,
            0,
            0,
            0.0,
            0,
        );
    }
    assert_eq!(
        today_for_bounds(p_bad_row.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );

    let p_bad_cw = TempProfile::new("bad-cw");
    {
        let conn = create_v11_db(&p_bad_cw);
        insert_bucket(
            &conn,
            day_start_q + 1,
            "kettu",
            "claude-code",
            "claude-opus-4-6",
            0,
            1,
            10,
            10,
            0,
            0,
            50,
            100,
            0.0,
            0,
        );
    }
    assert_eq!(
        today_for_bounds(p_bad_cw.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );

    let p_orphan_wal = TempProfile::new("orphan-wal");
    fs::create_dir_all(p_orphan_wal.state_dir()).unwrap();
    fs::write(p_orphan_wal.state_dir().join("usage.db-wal"), b"wal").unwrap();
    assert_eq!(
        today_for_bounds(p_orphan_wal.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );

    let p_unrecovered = TempProfile::new("unrecovered-wal");
    {
        let _conn = create_v11_db(&p_unrecovered);
    }
    fs::write(p_unrecovered.state_dir().join("usage.db-wal"), b"pending").unwrap();
    let _ = fs::remove_file(p_unrecovered.state_dir().join("usage.db-shm"));
    assert_eq!(
        today_for_bounds(p_unrecovered.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );

    let p_journal = TempProfile::new("hot-journal");
    {
        let _conn = create_v11_db(&p_journal);
    }
    fs::write(p_journal.state_dir().join("usage.db-journal"), b"journal").unwrap();
    assert_eq!(
        today_for_bounds(p_journal.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );

    let p_state_file = TempProfile::new("state-file");
    fs::write(p_state_file.state_dir(), b"file").unwrap();
    assert_eq!(
        today_for_bounds(p_state_file.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );

    let p_db_dir = TempProfile::new("db-dir");
    fs::create_dir_all(p_db_dir.db_path()).unwrap();
    assert_eq!(
        today_for_bounds(p_db_dir.path(), &json!({}), from_ms, to_ms),
        Err("request_failed")
    );
}

#[test]
fn local_day_bounds_handle_timezones_and_dst_transitions() {
    let plus8 = UtcOffset::from_hms(8, 0, 0).unwrap();
    let now_utc = Date::from_calendar_date(2026, Month::December, 30)
        .unwrap()
        .with_hms(12, 0, 0)
        .unwrap()
        .assume_utc();
    let (from, to) = local_day_bounds_with(now_utc, |_| Ok(plus8)).unwrap();
    assert_eq!((to - from) / QUARTER_MS, 96);
    let expected_from = Date::from_calendar_date(2026, Month::December, 29)
        .unwrap()
        .with_hms(16, 0, 0)
        .unwrap()
        .assume_utc()
        .unix_timestamp_nanos()
        / 1_000_000;
    assert_eq!(from, expected_from as i64);

    let nepal = UtcOffset::from_hms(5, 45, 0).unwrap();
    let (n_from, n_to) = local_day_bounds_with(now_utc, |_| Ok(nepal)).unwrap();
    assert_eq!(n_from % QUARTER_MS, 0);
    assert_eq!((n_to - n_from) / QUARTER_MS, 96);

    let nzdt = UtcOffset::from_hms(13, 0, 0).unwrap();
    let nzst = UtcOffset::from_hms(12, 0, 0).unwrap();
    let transition_utc = Date::from_calendar_date(2026, Month::April, 4)
        .unwrap()
        .with_hms(14, 0, 0)
        .unwrap()
        .assume_utc();
    let midday_utc = Date::from_calendar_date(2026, Month::April, 5)
        .unwrap()
        .with_hms(0, 0, 0)
        .unwrap()
        .assume_utc();
    let (nz_from, nz_to) = local_day_bounds_with(midday_utc, |dt| {
        Ok(if dt < transition_utc { nzdt } else { nzst })
    })
    .unwrap();
    assert_eq!((nz_to - nz_from) / QUARTER_MS, 100);
    let expected_nz_from = Date::from_calendar_date(2026, Month::April, 4)
        .unwrap()
        .with_hms(11, 0, 0)
        .unwrap()
        .assume_utc()
        .unix_timestamp_nanos()
        / 1_000_000;
    assert_eq!(nz_from, expected_nz_from as i64);

    assert_eq!(
        local_day_bounds_with(now_utc, |_| Err("request_failed")),
        Err("request_failed")
    );
}

#[test]
fn rejects_symlink_db() {
    let target = TempProfile::new("sym-target");
    {
        let _conn = create_v11_db(&target);
    }
    let linked = TempProfile::new("sym-link");
    fs::create_dir_all(linked.state_dir()).unwrap();

    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(target.db_path(), linked.db_path()).is_ok();
    #[cfg(windows)]
    let created = std::os::windows::fs::symlink_file(target.db_path(), linked.db_path()).is_ok();
    #[cfg(not(any(unix, windows)))]
    let created = false;

    if created {
        assert_eq!(
            today(linked.path(), &json!({})),
            Err("operation_restricted")
        );
        assert_eq!(
            service(linked.path(), &json!({}), &json!({ "action": "status" })),
            Err("operation_restricted")
        );
    }
}

#[test]
fn seeded_real_today_uses_local_timezone_and_preserves_db_readonly() {
    let Ok((from_ms, to_ms)) = local_day_bounds_now() else {
        return;
    };
    let from_q = from_ms.div_euclid(QUARTER_MS);
    let to_q = to_ms.div_euclid(QUARTER_MS);
    let profile = TempProfile::new("real-today");
    {
        let conn = create_v11_db(&profile);
        insert_bucket(
            &conn,
            from_q,
            "kettu",
            "codex",
            "custom-reported",
            1,
            1,
            1_234,
            566,
            0,
            0,
            0,
            0,
            0.15,
            0,
        );
        insert_bucket(
            &conn,
            from_q - 1,
            "kettu",
            "codex",
            "custom-reported",
            1,
            1,
            9_000,
            1_000,
            0,
            0,
            0,
            0,
            5.0,
            0,
        );
        insert_bucket(
            &conn,
            to_q,
            "kettu",
            "codex",
            "custom-reported",
            1,
            1,
            9_000,
            1_000,
            0,
            0,
            0,
            0,
            5.0,
            0,
        );
    }

    let before = fs::read(profile.db_path()).expect("read seeded db bytes");
    let raw = today(profile.path(), &json!({})).expect("real today should succeed");
    let parsed: ClientToday = serde_json::from_value(raw).expect("deserialize");
    assert_eq!(parsed.total, 1_800);
    assert_eq!(parsed.unpriced, 0);
    assert!((parsed.cost.expect("cost") - 0.15).abs() < 1e-12);
    assert!(parsed.recorded);
    assert!(!parsed.scanning);

    let after = fs::read(profile.db_path()).expect("re-read db bytes");
    assert_eq!(before, after, "read-only query must not mutate usage.db");
    assert!(!profile.state_dir().join("usage.db-shm").exists());
}

#[test]
fn model_normalization_and_pricing_match_host_rules() {
    assert_eq!(
        normalize_model("anthropic/claude-opus-4-6-20260101[1m]"),
        "claude-opus-4-6"
    );
    assert_eq!(
        normalize_model("google/gemini-4-helium-high (thinking)"),
        "gemini-helium-high"
    );
    assert_eq!(normalize_model("openai/gpt-5/high"), "gpt-5");
    assert!(price_for("claude-opus-4-6").unwrap().is_some());
    assert!(price_for("claude-opus-4.6-high").unwrap().is_some());
    assert!(price_for("gemini-4-helium:thinking").unwrap().is_some());
    assert!(price_for("").unwrap().is_none());
    assert!(
        price_for("definitely-not-a-real-model-9999")
            .unwrap()
            .is_none()
    );
}

// ---------------------------------------------------------------------------
// `service()` validation & delegation tests
// ---------------------------------------------------------------------------

#[test]
fn service_strictly_validates_requests_and_delegates_live_network_or_sync_actions() {
    let profile = TempProfile::new("svc-validate");
    let now = 1_798_675_200_000i64; // 2026-12-31T00:00:00Z

    let bad_cases: &[(Value, &str)] = &[
        (json!(null), "invalid_request"),
        (json!([]), "invalid_request"),
        (json!({}), "invalid_request"),
        (json!({ "action": "clearRecord" }), "unsupported_op"),
        (json!({ "action": "reimport" }), "unsupported_op"),
        (
            json!({ "action": "status", "extra": 1 }),
            "unexpected_field",
        ),
        (
            json!({ "action": "limits", "extra": 1 }),
            "unexpected_field",
        ),
        (
            json!({ "action": "limits", "refresh": "yes" }),
            "invalid_request",
        ),
        (
            json!({ "action": "limits", "agentId": "fake-agent" }),
            "invalid_request",
        ),
        (
            json!({ "action": "externalQuotas", "extra": 1 }),
            "unexpected_field",
        ),
        (
            json!({ "action": "refreshExternalQuotas", "extra": 1 }),
            "unexpected_field",
        ),
        (
            json!({ "action": "refreshExternalQuotas", "sourceKey": "bad key!" }),
            "invalid_request",
        ),
        (
            json!({ "action": "refreshExternalQuotas", "force": "yes" }),
            "invalid_request",
        ),
        (json!({ "action": "load" }), "invalid_request"),
        (
            json!({ "action": "load", "range": "14" }),
            "invalid_request",
        ),
        (
            json!({ "action": "load", "range": "7", "scope": "all" }),
            "invalid_request",
        ),
        (
            json!({ "action": "load", "range": "7", "extra": true }),
            "unexpected_field",
        ),
        (
            json!({ "action": "load", "range": "7", "from": 0, "to": 0 }),
            "unexpected_field",
        ),
        (
            json!({ "action": "load", "range": "custom" }),
            "invalid_request",
        ),
        (
            json!({ "action": "load", "range": "custom", "from": now, "to": now - 2 * DAY_MS }),
            "invalid_request",
        ),
        (
            json!({ "action": "load", "range": "custom", "from": now, "to": now + 5 * DAY_MS }),
            "invalid_request",
        ),
        (
            json!({ "action": "load", "range": "7", "model": "bad\u{0000}model" }),
            "invalid_request",
        ),
        (
            json!({ "action": "load", "range": "7", "model": "a".repeat(513) }),
            "invalid_request",
        ),
        (
            json!({ "action": "load", "range": "7", "firstDay": 7 }),
            "invalid_request",
        ),
        (
            json!({ "action": "load", "range": "7", "project": "/unregistered/folder" }),
            "project_unavailable",
        ),
        (
            json!({
                "action": "saveQuotaPrefs",
                "quotaSort": "invalid",
                "cardOrder": [],
                "ringSources": [],
                "collapsedSources": []
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "saveQuotaPrefs",
                "quotaSort": "custom",
                "cardOrder": ["codex"],
                "ringSources": ["../evil-source"],
                "collapsedSources": []
            }),
            "invalid_request",
        ),
        (
            json!({
                "action": "saveQuotaPrefs",
                "quotaSort": "risk",
                "cardOrder": [],
                "ringSources": [],
                "collapsedSources": [],
                "extra": 1
            }),
            "unexpected_field",
        ),
    ];

    for (payload, expected_err) in bad_cases {
        assert_eq!(
            service_with(profile.path(), &json!({}), payload, now, &utc_offset),
            Err(*expected_err),
            "payload={payload}"
        );
    }

    // Targeted refresh for missing providers or unsupported/unregistered agents returns domain errors.
    assert_eq!(
        service_with(
            profile.path(),
            &json!({}),
            &json!({ "action": "refreshExternalQuotas", "sourceKey": "provider:relay-1", "force": true }),
            now,
            &utc_offset
        ),
        Err("not_found")
    );
    assert_eq!(
        service_with(
            profile.path(),
            &json!({ "version": 1, "agents": { "claude-code": { "enabled": true } } }),
            &json!({ "action": "limits", "refresh": true, "agentId": "claude-code" }),
            now,
            &utc_offset
        ),
        Err("unsupported_op")
    );
    assert_eq!(
        service_with(
            profile.path(),
            &json!({ "version": 1, "agents": {} }),
            &json!({ "action": "limits", "refresh": true, "agentId": "codex" }),
            now,
            &utc_offset
        ),
        Err("not_found")
    );
    let empty_refresh = service_with(
        profile.path(),
        &json!({ "version": 1, "agents": {} }),
        &json!({ "action": "limits", "refresh": true }),
        now,
        &utc_offset,
    )
    .expect("empty limits refresh");
    assert_eq!(empty_refresh["action"], "limits");
    assert_eq!(empty_refresh["limits"], json!([]));

    // `sync` with `fromComputer: false` is a local no-op returning `action: "sync"` with no DB created.
    let sync_off = service_with(
        profile.path(),
        &json!({ "version": 1, "usage": { "fromComputer": false } }),
        &json!({ "action": "sync", "range": "7" }),
        now,
        &utc_offset,
    )
    .expect("sync with fromComputer=false should succeed locally");
    assert_eq!(sync_off["action"], "sync");
    assert!(!profile.state_dir().exists());
}

// ---------------------------------------------------------------------------
// Quota preferences persistence & sanitization
// ---------------------------------------------------------------------------

#[test]
fn quota_prefs_round_trip_dedup_overwrite_and_security() {
    let profile = TempProfile::new("prefs");
    let now = 1_798_675_200_000i64;

    let saved = service_with(
        profile.path(),
        &json!({}),
        &json!({
            "action": "saveQuotaPrefs",
            "quotaSort": "custom",
            "cardOrder": ["antigravity", "codex", "codex", " claude-code "],
            "ringSources": ["provider:relay-1", "provider:relay-1"],
            "collapsedSources": ["provider:quota-ext"]
        }),
        now,
        &utc_offset,
    )
    .expect("saveQuotaPrefs should succeed");

    assert_eq!(saved["action"], "saveQuotaPrefs");
    assert_eq!(
        saved["quotaPrefs"],
        json!({
            "quotaSort": "custom",
            "cardOrder": ["antigravity", "codex", "claude-code"],
            "ringSources": ["provider:relay-1"],
            "collapsedSources": ["provider:quota-ext"]
        })
    );

    let raw_file: Value = serde_json::from_str(
        &fs::read_to_string(profile.path().join(USAGE_QUOTA_PREFS_FILE)).expect("read prefs file"),
    )
    .expect("valid json");
    assert_eq!(raw_file["version"], 1);
    assert_eq!(raw_file["quotaSort"], "custom");

    // Load hydrates saved quota preferences.
    let loaded = service_with(
        profile.path(),
        &json!({}),
        &json!({ "action": "load", "range": "7" }),
        now,
        &utc_offset,
    )
    .expect("load should succeed");
    assert_eq!(loaded["quotaPrefs"], saved["quotaPrefs"]);

    // Overwrite existing file atomically.
    let updated = service_with(
        profile.path(),
        &json!({}),
        &json!({
            "action": "saveQuotaPrefs",
            "quotaSort": "reset",
            "cardOrder": [],
            "ringSources": [],
            "collapsedSources": []
        }),
        now,
        &utc_offset,
    )
    .expect("overwrite prefs should succeed");
    assert_eq!(updated["quotaPrefs"]["quotaSort"], "reset");

    // Corrupt/wrong-version prefs file falls back leniently on read.
    fs::write(
        profile.path().join(USAGE_QUOTA_PREFS_FILE),
        r#"{"version": 2, "quotaSort": "custom"}"#,
    )
    .unwrap();
    let loaded_fallback = service_with(
        profile.path(),
        &json!({}),
        &json!({ "action": "load", "range": "7" }),
        now,
        &utc_offset,
    )
    .expect("load with wrong prefs version should use defaults");
    assert_eq!(loaded_fallback["quotaPrefs"]["quotaSort"], "risk");
    assert_eq!(loaded_fallback["quotaPrefs"]["cardOrder"], json!([]));

    // Directory in place of prefs file refuses write with operation_restricted.
    fs::remove_file(profile.path().join(USAGE_QUOTA_PREFS_FILE)).unwrap();
    fs::create_dir(profile.path().join(USAGE_QUOTA_PREFS_FILE)).unwrap();
    assert_eq!(
        service_with(
            profile.path(),
            &json!({}),
            &json!({
                "action": "saveQuotaPrefs",
                "quotaSort": "risk",
                "cardOrder": [],
                "ringSources": [],
                "collapsedSources": []
            }),
            now,
            &utc_offset,
        ),
        Err("operation_restricted")
    );
}

// ---------------------------------------------------------------------------
// `status` & `load` across all ranges, filters, scopes, worktrees & scratch
// ---------------------------------------------------------------------------

#[test]
fn status_and_load_all_ranges_filters_worktrees_scratch_and_cached_limits() {
    let profile = TempProfile::new("full-load");
    // 2026-12-31T14:22:00Z
    let today_start = Date::from_calendar_date(2026, Month::December, 31)
        .unwrap()
        .midnight()
        .assume_utc()
        .unix_timestamp_nanos()
        / 1_000_000;
    let today_ms = today_start as i64;
    let now = today_ms + 14 * HOUR_MS + 22 * 60_000;
    let today_q = today_ms.div_euclid(QUARTER_MS);

    let proj_main = if cfg!(windows) {
        "C:\\repos\\alpha"
    } else {
        "/repos/alpha"
    };
    let wt_path = if cfg!(windows) {
        "C:\\worktrees\\alpha-feat"
    } else {
        "/worktrees/alpha-feat"
    };
    let proj_beta = if cfg!(windows) {
        "C:\\repos\\beta"
    } else {
        "/repos/beta"
    };
    let scratch_dir = profile
        .path()
        .join("scratch")
        .join("scratch-2026-12-31-abcdef");
    let scratch_str = scratch_dir.to_string_lossy().to_string();

    profile.write_state(
        "projects.json",
        &json!({
            "version": 1,
            "projects": [
                { "path": proj_main, "name": "alpha", "addedAt": 1000, "lastOpenedAt": 2000 },
                { "path": proj_beta, "name": "beta", "addedAt": 1000, "lastOpenedAt": 2000 }
            ]
        }),
    );
    profile.write_state(
        "sessions.json",
        &json!({
            "version": 1,
            "sessions": [
                {
                    "id": "s1",
                    "projectPath": proj_main,
                    "worktree": { "path": wt_path }
                }
            ]
        }),
    );
    profile.write_state(
        "agents.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "account": { "kind": "account", "label": "ChatGPT Plus", "tier": "Plus", "email": "secret@example.com" },
                    "limits": [
                        {
                            "window": "seven_day",
                            "label": "Weekly",
                            "usedPercent": 34,
                            "resetsAt": now + 3 * DAY_MS,
                            "state": "ok",
                            "observedAt": now - 60_000
                        },
                        {
                            "window": "five_hour",
                            "label": "5-hour",
                            "usedPercent": 19,
                            "resetsAt": now + 2 * HOUR_MS,
                            "state": "ok",
                            "observedAt": now - 60_000
                        }
                    ]
                },
                "antigravity": {
                    "account": { "kind": "account", "label": "AI Ultra", "email": "secret@example.com" },
                    "limits": [
                        {
                            "window": "five_hour_gemini_models",
                            "label": "5-hour \u{00b7} Gemini Models",
                            "usedPercent": 7,
                            "resetsAt": now + HOUR_MS,
                            "state": "ok",
                            "observedAt": now - 60_000
                        },
                        {
                            "window": "seven_day_gemini_models",
                            "label": "Weekly \u{00b7} Gemini Models",
                            "usedPercent": 65,
                            "resetsAt": now + DAY_MS,
                            "state": "ok",
                            "observedAt": now - 60_000
                        },
                        {
                            "window": "five_hour_claude_and_gpt_models",
                            "label": "5-hour \u{00b7} Claude and GPT Models",
                            "usedPercent": 0,
                            "resetsAt": now + HOUR_MS,
                            "state": "ok",
                            "observedAt": now - 60_000
                        },
                        {
                            "window": "seven_day_claude_and_gpt_models",
                            "label": "Weekly \u{00b7} Claude and GPT Models",
                            "usedPercent": 52,
                            "resetsAt": now + DAY_MS,
                            "state": "ok",
                            "observedAt": now - 60_000
                        }
                    ]
                },
                "claude-code": {
                    "account": { "kind": "api_key", "label": "API Key" },
                    "init": { "version": "1.0.0", "capabilities": { "reports": false } }
                },
                "deepseek": {
                    "balances": [{ "label": "Top-up", "amount": 12.5, "currency": "CNY" }]
                }
            }
        }),
    );

    {
        let conn = create_v11_db(&profile);
        // 400 days ago (for `all` range verification!)
        let old_q = today_q - 400 * 96 + 4;
        insert_bucket_full(
            &conn,
            old_q,
            "kettu",
            "claude-code",
            "claude-opus-4-6",
            proj_main,
            0,
            2,
            1_000,
            500,
            0,
            2_000,
            0,
            0,
            1,
            0.0,
            1,
            0,
        );
        // Yesterday same time (10:00Z, before 14:22Z) and after same time (20:00Z).
        insert_bucket_full(
            &conn,
            today_q - 96 + 40, // yesterday 10:00Z
            "log",
            "codex",
            "gpt-5",
            proj_main,
            0,
            3,
            3_000,
            600,
            0,
            0,
            0,
            0,
            0,
            0.0,
            0,
            0,
        );
        insert_bucket_full(
            &conn,
            today_q - 96 + 80, // yesterday 20:00Z (after sameTime!)
            "log",
            "codex",
            "gpt-5",
            proj_main,
            0,
            1,
            9_000,
            900,
            0,
            0,
            0,
            0,
            0,
            0.0,
            0,
            0,
        );
        // Today: worktree row maps to proj_main, scratch row clears path, alias model groups!
        insert_bucket_full(
            &conn,
            today_q + 36, // today 09:00Z
            "log",
            "codex",
            "gpt-5",
            wt_path,
            0,
            4,
            4_000,
            800,
            0,
            1_000,
            0,
            0,
            0,
            0.0,
            0,
            1,
        );
        insert_bucket_full(
            &conn,
            today_q + 44, // today 11:00Z
            "kettu",
            "antigravity",
            "gemini-4-helium-high",
            &scratch_str,
            0,
            2,
            2_000,
            400,
            0,
            500,
            0,
            0,
            1,
            0.0,
            2,
            0,
        );
        insert_bucket_full(
            &conn,
            today_q + 48, // today 12:00Z
            "kettu",
            "antigravity",
            "gemini-helium-high",
            "",
            0,
            1,
            1_000,
            200,
            0,
            0,
            0,
            0,
            1,
            0.0,
            1,
            0,
        );
        // fake-agent must be completely stripped from every wire field!
        insert_bucket_full(
            &conn,
            today_q + 4,
            "kettu",
            "fake-agent",
            "fake-model",
            proj_main,
            0,
            9,
            99_999,
            99_999,
            0,
            0,
            0,
            0,
            9,
            0.0,
            9,
            0,
        );
    }

    let raw_settings = json!({
        "version": 1,
        "usage": { "fromComputer": true },
        "detected": ["claude-code", "codex", "antigravity", "deepseek"],
        "agentOrder": ["codex", "antigravity", "claude-code"]
    });

    // 1. Status
    let status_val = service_with(
        profile.path(),
        &raw_settings,
        &json!({ "action": "status" }),
        now,
        &utc_offset,
    )
    .expect("status ok");
    assert_eq!(status_val["action"], "status");
    let st: ClientUsageStatus = serde_json::from_value(status_val["status"].clone()).unwrap();
    assert!(st.from_computer);
    assert!(st.scanning.is_none());
    assert!(!st.unavailable);
    assert_eq!(st.found_agents, vec!["codex"]);
    assert_eq!(st.record_since, Some((today_q - 400 * 96 + 4) * QUARTER_MS));
    assert_eq!(st.log_earliest, Some((today_q - 96 + 40) * QUARTER_MS));
    assert!(!st.has_log_error);

    // 2. Load range = "1" (Today)
    let today_val = service_with(
        profile.path(),
        &raw_settings,
        &json!({ "action": "load", "range": "1", "scope": "computer" }),
        now,
        &utc_offset,
    )
    .expect("load 1 ok");
    for action in ["limits", "externalQuotas"] {
        let cached = service_with(
            profile.path(),
            &raw_settings,
            &json!({"action":action}),
            now,
            &utc_offset,
        )
        .unwrap();
        assert_eq!(cached["action"], action);
        for key in ["limits", "agentNames", "quotaPrefs", "externalQuotas"] {
            assert_eq!(
                cached[key], today_val[key],
                "{action} must match load for {key}"
            );
        }
        assert!(!cached.to_string().contains("secret@example.com"));
    }
    let today_json = today_val.to_string();
    assert!(!today_json.contains("secret@example.com"));
    assert!(!today_json.contains("fake-agent"));
    let snap1: ClientUsageSnapshot =
        serde_json::from_value(today_val).expect("deserialize UsageSnapshot");
    assert_eq!(snap1.action, "load");
    assert_eq!(snap1.generated_at, now);
    assert_eq!(snap1.scope, "computer");
    assert_eq!(snap1.range, "1");
    assert_eq!(snap1.compare_kind, "sameTime");
    assert_eq!(snap1.compare_from, today_ms - DAY_MS);
    assert!(snap1.compare_to > snap1.compare_from && snap1.compare_to <= today_ms);
    assert_eq!(snap1.today, today_ms);
    assert_eq!(snap1.range_from, today_ms);
    assert_eq!(snap1.range_to, today_ms + DAY_MS);
    assert_eq!(snap1.clock_from, snap1.range_to - 30 * DAY_MS);
    assert_eq!(snap1.clock_to, snap1.range_to);
    assert!(!snap1.summary.prices_as_of.is_empty());
    assert!(snap1.status.from_computer);
    assert!(snap1.status.latest_synced_at.is_none());
    assert_eq!(snap1.quota_prefs.quota_sort, "risk");
    assert!(snap1.recent_days.is_none(), "unfiltered omits recentDays");
    assert!(
        snap1
            .summary
            .clock
            .iter()
            .any(|h| h.agent_id == "codex" && h.hour == 9)
    );
    let hs = snap1.hour_starts.as_ref().expect("today has hourStarts");
    assert_eq!(hs.len(), 25);
    assert!(snap1.hours_summary.is_some());
    let same_time = snap1
        .same_time_summary
        .as_ref()
        .expect("today has sameTimeSummary");
    // Yesterday 10:00Z (3000 input) included; yesterday 20:00Z (9000 input) excluded!
    assert_eq!(same_time.days.len(), 1);
    assert_eq!(same_time.days[0].day, 0);
    assert_eq!(same_time.days[0].parts.input, 3_000.0);

    // Canonical alias merging: gemini-4-helium-high + gemini-helium-high -> single model row!
    let agy_model = snap1
        .summary
        .models
        .iter()
        .find(|m| m.agent_id == "antigravity" && m.model == "gemini-helium-high")
        .expect("merged helium model");
    assert_eq!(agy_model.parts.input, 3_000.0);
    assert_eq!(agy_model.parts.turns, 3); // model_turns: 2 + 1 = 3!
    assert!(agy_model.parts.cache_saved > 0.0);

    // Worktree mapped to proj_main, scratch path cleared to null + scratch=true.
    let wt_proj = snap1
        .summary
        .projects
        .iter()
        .find(|p| p.agent_id == "codex" && p.project.as_deref() == Some(proj_main))
        .expect("worktree mapped to alpha");
    assert_eq!(wt_proj.name.as_deref(), Some("alpha"));
    assert_eq!(wt_proj.parts.unknown_requests, 1);
    let scratch_proj = snap1
        .summary
        .projects
        .iter()
        .find(|p| p.agent_id == "antigravity" && p.scratch)
        .expect("scratch row");
    assert_eq!(scratch_proj.project, None);
    assert_eq!(scratch_proj.name, None);
    assert_eq!(scratch_proj.parts.input, 2_000.0);

    // Agent order respected, unreportedAgents includes claude-code (api_key + reports: false).
    assert_eq!(
        snap1.summary.agents,
        vec!["codex", "antigravity", "claude-code"]
    );
    assert_eq!(snap1.unreported_agents, vec!["claude-code"]);
    assert_eq!(
        snap1.agent_names.get("antigravity").map(String::as_str),
        Some("Google Antigravity")
    );

    // Persisted cached limits projected cleanly with pools & sorting (externalQuotas empty).
    assert_eq!(snap1.external_quotas["groups"], json!([]));
    assert_eq!(snap1.limits.len(), 3); // codex, antigravity, deepseek (balance-only)
    assert_eq!(snap1.limits[0]["id"], "codex");
    assert_eq!(snap1.limits[0]["tier"], "ChatGPT Plus");
    assert_eq!(snap1.limits[0]["limits"][0]["window"], "five_hour");
    assert_eq!(snap1.limits[0]["limits"][1]["window"], "seven_day");
    assert_eq!(snap1.limits[1]["id"], "antigravity");
    assert_eq!(snap1.limits[1]["limits"][0]["pool"], "Gemini");
    assert_eq!(snap1.limits[1]["limits"][1]["pool"], "Claude & GPT");

    // 3. Load range = "all" (single-pass resolution back 400 days!)
    let all_val = service_with(
        profile.path(),
        &raw_settings,
        &json!({ "action": "load", "range": "all", "scope": "computer" }),
        now,
        &utc_offset,
    )
    .expect("load all ok");
    let snap_all: ClientUsageSnapshot = serde_json::from_value(all_val).unwrap();
    assert_eq!(snap_all.compare_kind, "since");
    assert_eq!(snap_all.range_from, today_ms - 400 * DAY_MS);
    assert_eq!(snap_all.range_to, today_ms + DAY_MS);
    assert_eq!(snap_all.starts.len(), 402); // 401 days + end boundary
    assert!(snap_all.hour_starts.is_none());
    assert!(snap_all.hours_summary.is_none());
    assert!(snap_all.same_time_summary.is_none());
    assert_eq!(
        snap_all.summary.first,
        Some((today_q - 400 * 96 + 4) * QUARTER_MS)
    );

    // 4. Load filtered (model alias + recentDays + model_turns on days!)
    let flt_val = service_with(
        profile.path(),
        &raw_settings,
        &json!({
            "action": "load",
            "range": "7",
            "scope": "computer",
            "model": "gemini-helium-high"
        }),
        now,
        &utc_offset,
    )
    .expect("filtered load ok");
    let snap_flt: ClientUsageSnapshot = serde_json::from_value(flt_val).unwrap();
    assert_eq!(snap_flt.compare_kind, "before");
    let flt_day = snap_flt
        .summary
        .days
        .iter()
        .find(|d| d.agent_id == "antigravity")
        .expect("filtered day");
    // Model-filtered days use model_turns (2 + 1 = 3), not turns (1 + 1 = 2)!
    assert_eq!(flt_day.parts.turns, 3);
    // Unfiltered recentDays still contains codex log rows from scope=computer!
    let recent = snap_flt
        .recent_days
        .as_ref()
        .expect("filtered has recentDays");
    assert!(recent.iter().any(|d| d.agent_id == "codex"));

    // 5. Project drill-down: registered empty project succeeds with 0 rows; "" selects scratch+none.
    let beta_val = service_with(
        profile.path(),
        &raw_settings,
        &json!({ "action": "load", "range": "30", "project": proj_beta }),
        now,
        &utc_offset,
    )
    .expect("registered project without rows succeeds");
    let snap_beta: ClientUsageSnapshot = serde_json::from_value(beta_val).unwrap();
    assert!(snap_beta.summary.days.is_empty());

    let noproj_val = service_with(
        profile.path(),
        &raw_settings,
        &json!({ "action": "load", "range": "7", "project": "" }),
        now,
        &utc_offset,
    )
    .expect("empty project filter succeeds");
    let snap_noproj: ClientUsageSnapshot = serde_json::from_value(noproj_val).unwrap();
    let total_noproj_in: f64 = snap_noproj
        .summary
        .projects
        .iter()
        .map(|p| p.parts.input)
        .sum();
    assert_eq!(total_noproj_in, 3_000.0); // 2000 scratch + 1000 no-project

    // 6. Custom single-day range produces hourStarts + hoursSummary + compareKind=before.
    let single_custom = service_with(
        profile.path(),
        &raw_settings,
        &json!({
            "action": "load",
            "range": "custom",
            "from": today_ms - DAY_MS,
            "to": today_ms - DAY_MS
        }),
        now,
        &utc_offset,
    )
    .expect("single custom day ok");
    let snap_sc: ClientUsageSnapshot = serde_json::from_value(single_custom).unwrap();
    assert_eq!(snap_sc.compare_kind, "before");
    assert_eq!(snap_sc.hour_starts.as_ref().map(Vec::len), Some(25));
    assert!(snap_sc.hours_summary.is_some());
    assert!(snap_sc.same_time_summary.is_none());

    // 7. Custom > 365 days uses compareKind = "since".
    let long_custom = service_with(
        profile.path(),
        &raw_settings,
        &json!({
            "action": "load",
            "range": "custom",
            "from": today_ms - 400 * DAY_MS,
            "to": today_ms
        }),
        now,
        &utc_offset,
    )
    .expect("long custom ok");
    let snap_lc: ClientUsageSnapshot = serde_json::from_value(long_custom).unwrap();
    assert_eq!(snap_lc.compare_kind, "since");
    assert!(snap_lc.hour_starts.is_none());
}

#[test]
fn all_range_clamps_ancient_first_and_handles_disabled_log_agents() {
    let profile = TempProfile::new("ancient-all");
    let today_ms = Date::from_calendar_date(2026, Month::December, 31)
        .unwrap()
        .midnight()
        .assume_utc()
        .unix_timestamp_nanos() as i64
        / 1_000_000;
    let now = today_ms + 3 * HOUR_MS;

    {
        let conn = create_v11_db(&profile);
        // Timestamp in 1970 (more than 50 years ago -> must clamp to MAX_USAGE_DAYS!).
        insert_bucket_full(
            &conn,
            10,
            "kettu",
            "claude-code",
            "claude-opus-4-6",
            "",
            0,
            1,
            500,
            100,
            0,
            0,
            0,
            0,
            1,
            0.0,
            1,
            0,
        );
        // Today: claude-code has both log and kettu rows, but log scanning is disabled for it.
        let today_q = today_ms.div_euclid(QUARTER_MS);
        insert_bucket_full(
            &conn,
            today_q + 2,
            "log",
            "claude-code",
            "claude-opus-4-6",
            "",
            0,
            5,
            99_000,
            1_000,
            0,
            0,
            0,
            0,
            0,
            0.0,
            0,
            0,
        );
        insert_bucket_full(
            &conn,
            today_q + 2,
            "kettu",
            "claude-code",
            "claude-opus-4-6",
            "",
            0,
            1,
            1_200,
            300,
            0,
            0,
            0,
            0,
            1,
            0.0,
            1,
            0,
        );
    }

    let raw = json!({
        "version": 1,
        "usage": {
            "fromComputer": true,
            "disabledLogAgents": ["claude-code"]
        }
    });
    let res = service_with(
        profile.path(),
        &raw,
        &json!({ "action": "load", "range": "all", "scope": "computer" }),
        now,
        &utc_offset,
    )
    .expect("clamped all ok");
    let snap: ClientUsageSnapshot = serde_json::from_value(res).unwrap();
    // Clamped to MAX_USAGE_DAYS boundaries (MAX_USAGE_DAYS + 1 timestamps).
    assert_eq!(snap.starts.len(), MAX_USAGE_DAYS + 1);
    assert_eq!(
        snap.summary.sources.get("claude-code").map(String::as_str),
        Some("kettu")
    );
    // Counted kettu row (1200), NOT disabled log row (99000)!
    let today_row = snap
        .summary
        .days
        .iter()
        .find(|d| d.agent_id == "claude-code" && d.day == MAX_USAGE_DAYS - 1)
        .expect("today bucket");
    assert_eq!(today_row.parts.input, 1_200.0);
}

#[test]
fn dst_transitions_produce_exact_hour_starts_day_starts_and_clock_zones() {
    // Pacific/Auckland fall-back on 2026-04-05 (25h day: +13 -> +12 at 2026-04-04T14:00Z).
    let nzdt = UtcOffset::from_hms(13, 0, 0).unwrap();
    let nzst = UtcOffset::from_hms(12, 0, 0).unwrap();
    let fall_back_utc = Date::from_calendar_date(2026, Month::April, 4)
        .unwrap()
        .with_hms(14, 0, 0)
        .unwrap()
        .assume_utc();
    let nz_tz = |dt: time::OffsetDateTime| Ok(if dt < fall_back_utc { nzdt } else { nzst });

    let day_from = Date::from_calendar_date(2026, Month::April, 4)
        .unwrap()
        .with_hms(11, 0, 0)
        .unwrap()
        .assume_utc()
        .unix_timestamp_nanos() as i64
        / 1_000_000;
    let day_to = day_from + 25 * HOUR_MS;

    let hours = hour_starts_with(
        super::time_ranges::DayRange {
            from: day_from,
            to: day_to,
        },
        &nz_tz,
    )
    .unwrap();
    assert_eq!(hours.len(), 26, "fall-back day must have 25 hourly buckets");
    assert_eq!(hours[0], day_from);
    assert_eq!(*hours.last().unwrap(), day_to);

    // 20-day span crossing fall-back must not lose the 25-hour day under chunking!
    let span_from = day_from - 10 * DAY_MS;
    let span_to = day_to + 10 * DAY_MS;
    let days = day_starts_with(
        super::time_ranges::DayRange {
            from: span_from,
            to: span_to,
        },
        &nz_tz,
    )
    .unwrap();
    assert_eq!(days.len(), 22); // 21 days + end
    assert_eq!(days[11] - days[10], 25 * HOUR_MS);

    let zones = clock_zones_with(span_from, span_to, &nz_tz).unwrap();
    assert_eq!(zones.len(), 2);
    assert_eq!(zones[0].offset_minutes, 13 * 60);
    assert_eq!(zones[1].offset_minutes, 12 * 60);
    assert_eq!(
        zones[1].from,
        (fall_back_utc.unix_timestamp_nanos() / 1_000_000) as i64
    );

    // Spring-forward (23h day: +12 -> +13 at 2026-09-26T14:00Z).
    let spring_utc = Date::from_calendar_date(2026, Month::September, 26)
        .unwrap()
        .with_hms(14, 0, 0)
        .unwrap()
        .assume_utc();
    let nz_spring = |dt: time::OffsetDateTime| Ok(if dt < spring_utc { nzst } else { nzdt });
    let s_from = Date::from_calendar_date(2026, Month::September, 26)
        .unwrap()
        .with_hms(12, 0, 0)
        .unwrap()
        .assume_utc()
        .unix_timestamp_nanos() as i64
        / 1_000_000;
    let s_to = s_from + 23 * HOUR_MS;
    let s_hours = hour_starts_with(
        super::time_ranges::DayRange {
            from: s_from,
            to: s_to,
        },
        &nz_spring,
    )
    .unwrap();
    assert_eq!(
        s_hours.len(),
        24,
        "spring-forward day must have 23 hourly buckets"
    );
    assert_eq!(*s_hours.last().unwrap(), s_to);
}

#[test]
fn official_disabled_hides_cached_limits_and_corrupt_providers_delegates() {
    let profile = TempProfile::new("official-disabled");
    let now = 1_798_675_200_000i64;

    profile.write_state(
        "agents.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": {
                    "limits": [{
                        "window": "five_hour",
                        "label": "5-hour",
                        "usedPercent": 40,
                        "resetsAt": now + HOUR_MS,
                        "state": "ok",
                        "observedAt": now - 10_000
                    }]
                }
            }
        }),
    );
    profile.write_state(
        "agent-providers.json",
        &json!({
            "version": 1,
            "agents": {
                "codex": { "officialDisabled": true, "bindings": [] }
            }
        }),
    );

    let res = service_with(
        profile.path(),
        &json!({}),
        &json!({ "action": "load", "range": "7" }),
        now,
        &utc_offset,
    )
    .expect("load ok with officialDisabled");
    let snap: ClientUsageSnapshot = serde_json::from_value(res).unwrap();
    assert!(snap.limits.is_empty());

    // Corrupt agent-providers.json fails closed -> request_failed.
    fs::write(
        profile.state_dir().join("agent-providers.json"),
        b"{corrupt",
    )
    .unwrap();
    assert_eq!(
        service_with(
            profile.path(),
            &json!({}),
            &json!({ "action": "load", "range": "7" }),
            now,
            &utc_offset,
        ),
        Err("request_failed")
    );
}

// ---------------------------------------------------------------------------
// Heavy-usage multi-year `all` stress, performance & exactness test
// ---------------------------------------------------------------------------

#[test]
fn empty_profile_all_load_and_from_computer_false_isolation() {
    let profile = TempProfile::new("empty-all");
    let today_ms = Date::from_calendar_date(2026, Month::December, 31)
        .unwrap()
        .midnight()
        .assume_utc()
        .unix_timestamp_nanos() as i64
        / 1_000_000;
    let now = today_ms + 4 * HOUR_MS;

    // Missing usage.db returns empty snapshot for `all` without creating state/.
    let empty_all = service_with(
        profile.path(),
        &json!({}),
        &json!({ "action": "load", "range": "all" }),
        now,
        &utc_offset,
    )
    .expect("empty all ok");
    let snap_empty: ClientUsageSnapshot = serde_json::from_value(empty_all).unwrap();
    assert_eq!(snap_empty.summary.first, None);
    assert_eq!(snap_empty.range_from, today_ms);
    assert_eq!(snap_empty.range_to, today_ms + DAY_MS);
    assert!(snap_empty.summary.days.is_empty());
    assert!(!profile.state_dir().exists());

    // When fromComputer=false, log rows are excluded from summary even under scope="computer",
    // while status still reports foundAgents & logEarliest from stored log rows, and reported=1
    // rows still compute cacheSaved from the embedded catalog.
    let today_q = today_ms.div_euclid(QUARTER_MS);
    {
        let conn = create_v11_db(&profile);
        insert_bucket_full(
            &conn,
            today_q + 4,
            "log",
            "codex",
            "gpt-5",
            "",
            0,
            5,
            50_000,
            5_000,
            0,
            0,
            0,
            0,
            0,
            0.0,
            0,
            0,
        );
        insert_bucket_full(
            &conn,
            today_q + 8,
            "kettu",
            "claude-code",
            "claude-opus-4-6",
            "",
            1,
            2,
            1_000,
            500,
            0,
            10_000,
            0,
            0,
            1,
            0.25,
            1,
            0,
        );
    }

    let raw = json!({ "version": 1, "usage": { "fromComputer": false } });
    let res = service_with(
        profile.path(),
        &raw,
        &json!({ "action": "load", "range": "7", "scope": "computer" }),
        now,
        &utc_offset,
    )
    .expect("fromComputer=false load ok");
    let snap: ClientUsageSnapshot = serde_json::from_value(res).unwrap();
    assert!(!snap.status.from_computer);
    assert_eq!(snap.status.found_agents, vec!["codex"]);
    assert_eq!(snap.status.log_earliest, Some((today_q + 4) * QUARTER_MS));
    assert_eq!(snap.summary.models.len(), 1);
    assert_eq!(snap.summary.models[0].agent_id, "claude-code");
    assert!((snap.summary.models[0].parts.cost.unwrap() - 0.25).abs() < 1e-12);
    // claude-opus-4-6: input=5e-6, cacheRead=5e-7 -> saved = 10_000 * 4.5e-6 = 0.045
    assert!((snap.summary.models[0].parts.cache_saved - 0.045).abs() < 1e-12);
}

#[test]
fn heavy_usage_multi_year_all_load_is_fast_exact_and_readonly() {
    let profile = TempProfile::new("heavy-all");
    // 2026-12-31T00:00:00+08:00 = 2026-12-30T16:00:00Z
    let local_today_ms = Date::from_calendar_date(2026, Month::December, 30)
        .unwrap()
        .with_hms(16, 0, 0)
        .unwrap()
        .assume_utc()
        .unix_timestamp_nanos() as i64
        / 1_000_000;
    let now = local_today_ms + 23 * HOUR_MS; // 2026-12-31T23:00:00+08:00
    let today_q = local_today_ms.div_euclid(QUARTER_MS);

    // Seed 1,200 days (~3.3 years) × 4 agents × 24 quarter-hours/day = 115,200 bucket rows!
    const DAYS: i64 = 1_200;
    const SLOTS_PER_DAY: i64 = 24;
    let agents = [
        ("codex", "log", "gpt-5"),
        ("claude-code", "log", "claude-opus-4-6"),
        ("antigravity", "kettu", "gemini-4-helium-high"),
        ("opencode", "kettu", "unknown-local-model"),
    ];
    let projects = [
        "/repos/service-a",
        "/repos/service-b",
        "/repos/service-c",
        "",
    ];

    {
        let mut conn = create_v11_db(&profile);
        let tx = conn.transaction().expect("begin tx");
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO buckets (
                        quarter, source, agent_id, model, project, reported, rows,
                        input, output, reasoning, cache_read, cache_write, cache_write_1h,
                        turns, cost, model_turns, unknown_requests
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
                )
                .unwrap();

            for d in 0..DAYS {
                let day_base_q = today_q - (DAYS - 1 - d) * 96;
                for slot in 0..SLOTS_PER_DAY {
                    let q = day_base_q + slot * 4;
                    let proj = projects[((d + slot) as usize) % projects.len()];
                    for &(agent, source, model) in &agents {
                        let reported = i64::from(agent == "opencode" && slot % 2 == 0);
                        let cost = if reported == 1 { 0.01 } else { 0.0 };
                        let turns = i64::from(source == "kettu");
                        stmt.execute(params![
                            q, source, agent, model, proj, reported, 2i64,   // rows
                            100i64, // input
                            50i64,  // output
                            10i64,  // reasoning
                            200i64, // cache_read
                            40i64,  // cache_write
                            10i64,  // cache_write_1h
                            turns,  // turns
                            cost,   // cost
                            turns,  // model_turns
                            0i64,   // unknown_requests
                        ])
                        .unwrap();
                    }
                }
            }
        }
        tx.commit().expect("commit 115,200 rows");
    }

    let raw = json!({
        "version": 1,
        "usage": { "fromComputer": true }
    });
    let before = fs::read(profile.db_path()).expect("db bytes before");

    let start = Instant::now();
    let res = service_with(
        profile.path(),
        &raw,
        &json!({ "action": "load", "range": "all", "scope": "computer" }),
        now,
        &fixed_offset(8, 0),
    )
    .expect("heavy all-time load should succeed");
    let elapsed = start.elapsed();

    let snap: ClientUsageSnapshot = serde_json::from_value(res).expect("deserialize heavy snap");
    assert_eq!(snap.compare_kind, "since");
    assert_eq!(snap.summary.agents.len(), 4);
    assert_eq!(snap.summary.models.len(), 4);

    // Exact aggregate verification across all 115,200 rows!
    let total_rows = (DAYS * SLOTS_PER_DAY * agents.len() as i64) as u64;
    let sum_input: f64 = snap.summary.models.iter().map(|m| m.parts.input).sum();
    let sum_output: f64 = snap.summary.models.iter().map(|m| m.parts.output).sum();
    let sum_reasoning: f64 = snap.summary.models.iter().map(|m| m.parts.reasoning).sum();
    let sum_cache_read: f64 = snap.summary.models.iter().map(|m| m.parts.cache_read).sum();
    let sum_cache_write: f64 = snap
        .summary
        .models
        .iter()
        .map(|m| m.parts.cache_write)
        .sum();
    let sum_requests: u64 = snap.summary.models.iter().map(|m| m.parts.requests).sum();

    assert_eq!(sum_input, (total_rows * 100) as f64);
    assert_eq!(sum_output, (total_rows * 50) as f64);
    assert_eq!(sum_reasoning, (total_rows * 10) as f64);
    assert_eq!(sum_cache_read, (total_rows * 200) as f64);
    assert_eq!(sum_cache_write, (total_rows * 40) as f64);
    assert_eq!(sum_requests, total_rows * 2);

    // Clock hour totals must match overall model totals (every row falls inside `all`),
    // and all 24 local hours (0..24) must be populated under UTC+08:00.
    let clock_input: f64 = snap.summary.clock.iter().map(|h| h.parts.input).sum();
    assert_eq!(clock_input, sum_input);
    assert_eq!(snap.summary.clock.len(), 24 * agents.len());

    // Day totals must match overall model totals.
    let day_input: f64 = snap.summary.days.iter().map(|d| d.parts.input).sum();
    assert_eq!(day_input, sum_input);

    // Project totals must match overall model totals.
    let proj_input: f64 = snap.summary.projects.iter().map(|p| p.parts.input).sum();
    assert_eq!(proj_input, sum_input);

    // Unpriced tokens: half of opencode rows are unreported (`reported == 0`) on unknown model.
    let opencode_model = snap
        .summary
        .models
        .iter()
        .find(|m| m.agent_id == "opencode")
        .unwrap();
    let unpriced_buckets = (DAYS * (SLOTS_PER_DAY / 2)) as u64;
    assert_eq!(
        opencode_model.parts.unpriced_tokens,
        (unpriced_buckets * 400) as f64
    );
    let reported_cost = (DAYS * (SLOTS_PER_DAY / 2)) as f64 * 0.01;
    assert!(
        (opencode_model.parts.cost.unwrap() - reported_cost).abs() < 1e-6,
        "opencode reported cost mismatch"
    );

    // Performance sanity bound even in debug/unoptimized test builds.
    assert!(
        elapsed.as_secs() < 10,
        "115,200-row all-time load took too long: {elapsed:?}"
    );

    // Read-only guarantee: DB bytes unchanged and no SHM file created.
    let after = fs::read(profile.db_path()).expect("db bytes after");
    assert_eq!(before, after);
    assert!(!profile.state_dir().join("usage.db-shm").exists());
}

// ---------------------------------------------------------------------------
// Local transactional store, external log scanning, import & settings actions
// ---------------------------------------------------------------------------

fn test_scan_env(home: &Path, extra_vars: &[(&str, &str)]) -> ScanEnv {
    let is_windows = cfg!(windows);
    let mut vars = std::collections::HashMap::new();
    let home_str = home.to_string_lossy().into_owned();
    if is_windows {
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
            "XDG_DATA_HOME".to_owned(),
            home.join(".local")
                .join("share")
                .to_string_lossy()
                .into_owned(),
        );
    }
    for &(k, v) in extra_vars {
        if is_windows {
            vars.insert(k.to_ascii_uppercase(), v.to_owned());
        } else {
            vars.insert(k.to_owned(), v.to_owned());
        }
    }
    ScanEnv {
        home: home_str,
        is_windows,
        is_macos: cfg!(target_os = "macos"),
        vars,
    }
}

#[test]
fn usage_store_v11_dedup_buckets_hidden_mirror_and_preflight_delegation() {
    let profile = TempProfile::new("store-rw");
    let now = 1_798_675_200_000i64; // 2026-12-31T00:00:00Z

    // Outdated schema v10 fails closed BEFORE any mutation.
    {
        fs::create_dir_all(profile.state_dir()).unwrap();
        let conn = Connection::open(profile.db_path()).unwrap();
        conn.execute_batch("CREATE TABLE usage(k TEXT); PRAGMA user_version = 10;")
            .unwrap();
    }
    let v10_bytes = fs::read(profile.db_path()).unwrap();
    assert_eq!(
        UsageStore::open(profile.path(), true).err(),
        Some("unsupported_version")
    );
    assert_eq!(fs::read(profile.db_path()).unwrap(), v10_bytes);

    // Fresh profile creates v11 schema transactionally.
    let fresh = TempProfile::new("store-fresh");
    let mut store = UsageStore::open(fresh.path(), true)
        .expect("open v11")
        .expect("created store");

    let row1 = UsageRowInput {
        key: "claude:msg-1".to_owned(),
        source: "log".to_owned(),
        agent_id: "claude-code".to_owned(),
        session_id: Some("sess-1".to_owned()),
        project: Some("/repo/app".to_owned()),
        model: "claude-sonnet-4-6".to_owned(),
        at: now - 3_600_000,
        input: 100,
        output: 20,
        reasoning: None,
        cache_read: 50,
        cache_write: 10,
        cache_write_1h: 0,
        turn: 0,
        model_turn: None,
        cost: None,
        copied: false,
        usage_unknown: false,
    };
    let cursor1 = FileCursorInput {
        id: "/tmp/s1.jsonl".to_owned(),
        agent_id: "claude-code".to_owned(),
        size: 128,
        mtime_ns: 1_000_000,
        offset: 96,
        tail: Some(0x1234_5678),
        state: Some(r#"{"line":3}"#.to_owned()),
    };
    assert_eq!(
        store
            .write_batch(std::slice::from_ref(&row1), Some(&cursor1), None, now)
            .unwrap(),
        1
    );
    let saved = store.cursor(&cursor1.id).unwrap().expect("saved cursor");
    assert_eq!(saved.agent_id, cursor1.agent_id);
    assert_eq!(saved.size, cursor1.size);
    assert_eq!(saved.mtime_ns, cursor1.mtime_ns);
    assert_eq!(saved.offset, cursor1.offset);
    assert_eq!(saved.tail, cursor1.tail);
    assert_eq!(saved.state, cursor1.state);

    // Stale duplicate with lower output must be ignored by `keeps_newer`.
    let mut stale = row1.clone();
    stale.output = 10;
    assert_eq!(store.write_batch(&[stale], None, None, now).unwrap(), 0);

    // Richer duplicate with higher output updates row & buckets atomically.
    let mut richer = row1.clone();
    richer.output = 80;
    richer.cache_write_1h = 10;
    assert_eq!(store.write_batch(&[richer], None, None, now).unwrap(), 1);

    // Hidden kettu turn (`ob:sess-1:suggest-1`) is mirrored into `hidden-gap:` when logs exist.
    let hidden_kettu = UsageRowInput {
        key: "ob:sess-1:suggest-1".to_owned(),
        source: "kettu".to_owned(),
        agent_id: "claude-code".to_owned(),
        session_id: Some("sess-1".to_owned()),
        project: Some("/repo/app".to_owned()),
        model: "claude-haiku-4-5".to_owned(),
        at: now - 1_800_000,
        input: 40,
        output: 15,
        reasoning: None,
        cache_read: 0,
        cache_write: 0,
        cache_write_1h: 0,
        turn: 1,
        model_turn: Some(1),
        cost: None,
        copied: false,
        usage_unknown: false,
    };
    store.write_batch(&[hidden_kettu], None, None, now).unwrap();
    assert_eq!(store.settle_hidden("claude-code").unwrap(), 1);
    store.checkpoint_passive();
    drop(store);

    // Verify buckets reflect richer output (80) + mirrored hidden-gap (15).
    let snap: ClientUsageSnapshot = serde_json::from_value(
        service_with(
            fresh.path(),
            &json!({ "version": 1, "usage": { "fromComputer": true } }),
            &json!({ "action": "load", "range": "7", "scope": "computer" }),
            now,
            &utc_offset,
        )
        .expect("load after store writes"),
    )
    .unwrap();
    let total_out: f64 = snap.summary.models.iter().map(|m| m.parts.output).sum();
    assert_eq!(total_out, 95.0);

    // Clearing kettu record removes `source='kettu'` and its `hidden-gap:` mirror while keeping log rows.
    let cleared = clear_record(
        fresh.path(),
        &json!({ "action": "clearRecord", "confirm": true }),
    )
    .expect("clearRecord ok");
    assert_eq!(cleared, json!({ "cleared": true }));
    let snap_after: ClientUsageSnapshot = serde_json::from_value(
        service_with(
            fresh.path(),
            &json!({ "version": 1, "usage": { "fromComputer": true } }),
            &json!({ "action": "load", "range": "7", "scope": "computer" }),
            now,
            &utc_offset,
        )
        .expect("load after clearRecord"),
    )
    .unwrap();
    let total_out_after: f64 = snap_after
        .summary
        .models
        .iter()
        .map(|m| m.parts.output)
        .sum();
    assert_eq!(total_out_after, 80.0);
    assert!(snap_after.status.record_since.is_none());
}

#[test]
fn local_sync_imports_claude_codex_forks_and_resumes_incrementally() {
    let profile = TempProfile::new("sync-claude-codex");
    let home_dir = TempProfile::new("home-claude-codex");
    let now = 1_798_675_200_000i64; // 2026-12-31T00:00:00Z

    // 1. Seed Claude Code project log (.jsonl) + compressed (.jsonl.zst)
    let claude_proj = home_dir
        .path()
        .join(".claude")
        .join("projects")
        .join("proj-a");
    fs::create_dir_all(&claude_proj).unwrap();
    let claude_file = claude_proj.join("sess-c1.jsonl");
    let c_line1 = r#"{"type":"assistant","timestamp":"2026-12-30T10:00:00.000Z","sessionId":"sess-c1","cwd":"/repo/c","message":{"id":"m1","model":"claude-sonnet-4-6-20260101","stop_reason":"end_turn","usage":{"input_tokens":500,"output_tokens":120,"cache_read_input_tokens":200,"cache_creation_input_tokens":100,"cache_creation":{"ephemeral_1h_input_tokens":100}}}}"#;
    fs::write(&claude_file, format!("{c_line1}\n")).unwrap();

    let claude_zst = claude_proj.join("sess-c2.jsonl.zst");
    let c_zst_line = r#"{"type":"assistant","timestamp":"2026-12-30T11:00:00.000Z","sessionId":"sess-c2","cwd":"/repo/c","message":{"id":"m2","model":"claude-opus-4-6","stop_reason":"end_turn","usage":{"input_tokens":300,"output_tokens":50,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#;
    let encoded_zst = zstd::stream::encode_all(format!("{c_zst_line}\n").as_bytes(), 0).unwrap();
    fs::write(&claude_zst, encoded_zst).unwrap();

    // 2. Seed Codex parent rollout + forked child rollout replaying parent's event
    let codex_sessions = home_dir
        .path()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("12")
        .join("30");
    fs::create_dir_all(&codex_sessions).unwrap();
    let parent_id = "11111111-1111-1111-1111-111111111111";
    let child_id = "22222222-2222-2222-2222-222222222222";
    let parent_path = codex_sessions.join(format!("rollout-2026-12-30T09-00-00-{parent_id}.jsonl"));
    let parent_content = format!(
        "{}\n{}\n{}\n{}\n",
        format!(
            r#"{{"timestamp":"2026-12-30T09:00:00.000Z","type":"session_meta","payload":{{"id":"{parent_id}","cwd":"/repo/x"}}}}"#
        ),
        r#"{"timestamp":"2026-12-30T09:00:01.000Z","type":"turn_context","payload":{"model":"openai/gpt-5.4-2026-03-05"}}"#,
        r#"{"timestamp":"2026-12-30T09:00:02.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"a"},"info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100}}}}"#,
        // Rate-limit duplicate on lane b must be deduplicated.
        r#"{"timestamp":"2026-12-30T09:00:03.000Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"b"},"info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100}}}}"#,
    );
    fs::write(&parent_path, parent_content).unwrap();

    let child_path = codex_sessions.join(format!("rollout-2026-12-30T09-05-00-{child_id}.jsonl"));
    let child_content = format!(
        "{}\n{}\n{}\n{}\n",
        format!(
            r#"{{"timestamp":"2026-12-30T09:05:00.000Z","type":"session_meta","payload":{{"id":"{child_id}","forked_from_id":"{parent_id}","cwd":"/repo/x"}}}}"#
        ),
        r#"{"timestamp":"2026-12-30T09:05:01.000Z","type":"turn_context","payload":{"model":"gpt-5.4"}}"#,
        // Replayed parent event -> must NOT be double counted!
        r#"{"timestamp":"2026-12-30T09:05:02.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100}}}}"#,
        // New child event -> delta input=400 (cached 100 => fresh 300), output=50!
        r#"{"timestamp":"2026-12-30T09:05:03.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1400,"cached_input_tokens":300,"output_tokens":150},"last_token_usage":{"input_tokens":400,"cached_input_tokens":100,"output_tokens":50}}}}"#,
    );
    fs::write(&child_path, child_content).unwrap();

    let env = test_scan_env(home_dir.path(), &[]);
    let settings = json!({
        "version": 1,
        "usage": { "fromComputer": true }
    });

    let res = service_with_env(
        profile.path(),
        &settings,
        &json!({ "action": "sync", "range": "7", "scope": "computer" }),
        now,
        &utc_offset,
        Some(&env),
    )
    .expect("local sync should succeed");
    let snap: ClientUsageSnapshot = serde_json::from_value(res).unwrap();
    assert_eq!(snap.action, "sync");
    assert_eq!(snap.status.latest_synced_at, Some(now));
    assert!(!snap.status.has_log_error);
    assert!(snap.status.found_agents.contains(&"claude-code".to_owned()));
    assert!(snap.status.found_agents.contains(&"codex".to_owned()));

    let claude_in: f64 = snap
        .summary
        .models
        .iter()
        .filter(|m| m.agent_id == "claude-code")
        .map(|m| m.parts.input)
        .sum();
    let claude_out: f64 = snap
        .summary
        .models
        .iter()
        .filter(|m| m.agent_id == "claude-code")
        .map(|m| m.parts.output)
        .sum();
    assert_eq!(claude_in, 800.0);
    assert_eq!(claude_out, 170.0);

    // Codex total: parent (fresh 800, cache 200, out 100) + child new event (fresh 300, cache 100, out 50)
    let codex_row = snap
        .summary
        .models
        .iter()
        .find(|m| m.agent_id == "codex")
        .expect("codex model row");
    assert_eq!(codex_row.model, "gpt-5.4");
    assert_eq!(codex_row.parts.input, 1100.0);
    assert_eq!(codex_row.parts.cache_read, 300.0);
    assert_eq!(codex_row.parts.output, 150.0);

    // Append a new message to Claude log and re-sync -> incremental resume adds only m3!
    let c_line2 = r#"{"type":"assistant","timestamp":"2026-12-30T12:00:00.000Z","sessionId":"sess-c1","cwd":"/repo/c","message":{"id":"m3","model":"claude-sonnet-4-6","stop_reason":"end_turn","usage":{"input_tokens":200,"output_tokens":30,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#;
    fs::write(&claude_file, format!("{c_line1}\n{c_line2}\n")).unwrap();

    let res2 = service_with_env(
        profile.path(),
        &settings,
        &json!({ "action": "sync", "range": "7", "scope": "computer" }),
        now + 1000,
        &utc_offset,
        Some(&env),
    )
    .expect("incremental sync should succeed");
    let snap2: ClientUsageSnapshot = serde_json::from_value(res2).unwrap();
    let claude_in2: f64 = snap2
        .summary
        .models
        .iter()
        .filter(|m| m.agent_id == "claude-code")
        .map(|m| m.parts.input)
        .sum();
    assert_eq!(claude_in2, 1000.0);
}

#[test]
fn local_sync_imports_sqlite_and_other_jsonl_readers_with_pi_omp_split() {
    let profile = TempProfile::new("sync-all-readers");
    let home_dir = TempProfile::new("home-all-readers");
    let now = 1_798_675_200_000i64; // 2026-12-31T00:00:00Z
    let msg_ts = now - 7_200_000; // 2026-12-30T22:00:00Z

    let data_base = home_dir.path().join(".local").join("share");

    // 1. OpenCode SQLite (Layout 2, with skip_copied pre-session message filtered out)
    let oc_dir = data_base.join("opencode");
    fs::create_dir_all(&oc_dir).unwrap();
    {
        let conn = Connection::open(oc_dir.join("opencode.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, directory TEXT, time_created INTEGER, time_updated INTEGER);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session_v2 VALUES ('oc1', '/repo/oc', ?1, ?2)",
            params![msg_ts, msg_ts + 5000],
        )
        .unwrap();
        // Copied message from before session creation -> must be skipped!
        conn.execute(
            "INSERT INTO session_message VALUES ('m-old', 'oc1', 'assistant', ?1, ?1, ?2)",
            params![
                msg_ts - 10_000,
                json!({
                    "role": "assistant",
                    "modelID": "gpt-5",
                    "time": { "created": msg_ts - 10_000, "completed": msg_ts - 9000 },
                    "tokens": { "input": 9999, "output": 999, "reasoning": 0, "cache": { "read": 0, "write": 0 } }
                })
                .to_string()
            ],
        )
        .unwrap();
        // Real message -> counted!
        conn.execute(
            "INSERT INTO session_message VALUES ('m-new', 'oc1', 'assistant', ?1, ?1, ?2)",
            params![
                msg_ts + 1000,
                json!({
                    "role": "assistant",
                    "modelID": "gpt-5",
                    "time": { "created": msg_ts + 1000, "completed": msg_ts + 2000 },
                    "tokens": { "input": 111, "output": 22, "reasoning": 5, "cache": { "read": 33, "write": 0 } }
                })
                .to_string()
            ],
        )
        .unwrap();
    }

    // 2. ZCode SQLite (`model_usage` with OpenAI-style cache-inclusive input)
    let zc_dir = home_dir.path().join(".zcode").join("cli").join("db");
    fs::create_dir_all(&zc_dir).unwrap();
    {
        let conn = Connection::open(zc_dir.join("db.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT, time_updated INTEGER);
             CREATE TABLE model_usage (
               id TEXT PRIMARY KEY, session_id TEXT, model_id TEXT, status TEXT,
               started_at INTEGER, completed_at INTEGER,
               input_tokens INTEGER, output_tokens INTEGER,
               cache_read_input_tokens INTEGER, cache_creation_input_tokens INTEGER,
               provider_total_tokens INTEGER, computed_total_tokens INTEGER
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session VALUES ('zs1', '/repo/zc', ?1)",
            params![msg_ts],
        )
        .unwrap();
        // input_tokens=500 includes cache_read=200 (since 500+50 == 550 reported total) => fresh=300
        conn.execute(
            "INSERT INTO model_usage VALUES ('zu1', 'zs1', 'glm-5', 'completed', ?1, ?1, 500, 50, 200, 0, 550, 550)",
            params![msg_ts],
        )
        .unwrap();
    }

    // 3. Devin SQLite (`sessions.db`)
    let devin_dir = if cfg!(windows) {
        home_dir
            .path()
            .join("AppData")
            .join("Roaming")
            .join("devin")
            .join("cli")
    } else {
        data_base.join("devin").join("cli")
    };
    fs::create_dir_all(&devin_dir).unwrap();
    {
        let conn = Connection::open(devin_dir.join("sessions.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, working_directory TEXT, model TEXT, last_activity_at INTEGER);
             CREATE TABLE message_nodes (row_id INTEGER PRIMARY KEY, session_id TEXT, created_at INTEGER, chat_message TEXT);",
        )
        .unwrap();
        let sec = msg_ts / 1000;
        conn.execute(
            "INSERT INTO sessions VALUES ('ds1', '/repo/dv', 'swe-2-flash-medium', ?1)",
            params![sec],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message_nodes VALUES (1, 'ds1', ?1, ?2)",
            params![
                sec,
                json!({
                    "message_id": "dm1",
                    "metadata": {
                        "request_id": "dr1",
                        "generation_model": "swe-2-flash-medium",
                        "created_at": "2026-12-30T22:00:00.000Z",
                        "metrics": { "input_tokens": 250, "output_tokens": 45, "cache_read_tokens": 100, "cache_creation_tokens": 0 }
                    }
                })
                .to_string()
            ],
        )
        .unwrap();
    }

    // 4. Shared Pi + Oh My Pi folder split via `{"type":"title"}` slot
    let shared_pi_dir = home_dir.path().join("shared-pi-sessions");
    fs::create_dir_all(&shared_pi_dir).unwrap();
    fs::write(
        shared_pi_dir.join("2026_pi1.jsonl"),
        concat!(
            r#"{"type":"session","id":"pi1","cwd":"/repo/pi"}"#,
            "\n",
            r#"{"type":"message","id":"pm1","timestamp":"2026-12-30T22:00:00.000Z","message":{"role":"assistant","model":"claude-sonnet-4-6","usage":{"input":140,"output":30,"cacheRead":0,"cacheWrite":0}}}"#,
            "\n"
        ),
    )
    .unwrap();
    fs::write(
        shared_pi_dir.join("2026_omp1.jsonl"),
        concat!(
            r#"{"type":"title","title":"Oh My Pi Session"}"#,
            "\n",
            r#"{"type":"session","id":"omp1","cwd":"/repo/omp"}"#,
            "\n",
            r#"{"type":"message","id":"om1","timestamp":"2026-12-30T22:00:00.000Z","message":{"role":"assistant","model":"claude-sonnet-4-6","usage":{"input":260,"output":60,"cacheRead":0,"cacheWrite":0}}}"#,
            "\n"
        ),
    )
    .unwrap();

    // 5. Gemini CLI (.jsonl with $rewindTo + .project_root)
    let gemini_hash = home_dir.path().join(".gemini").join("tmp").join("hash1");
    let gemini_chats = gemini_hash.join("chats");
    fs::create_dir_all(&gemini_chats).unwrap();
    fs::write(gemini_hash.join(".project_root"), "/repo/gem\n").unwrap();
    fs::write(
        gemini_chats.join("session-g1.jsonl"),
        concat!(
            r#"{"sessionId":"g1"}"#,
            "\n",
            r#"{"id":"gm1","type":"gemini","model":"gemini-2.5-pro","timestamp":"2026-12-30T22:00:00.000Z","tokens":{"input":500,"cached":150,"output":80,"thoughts":20}}"#,
            "\n",
            r#"{"id":"gm2","type":"gemini","model":"gemini-2.5-pro","timestamp":"2026-12-30T22:01:00.000Z","tokens":{"input":900,"cached":0,"output":90,"thoughts":0}}"#,
            "\n",
            r#"{"$rewindTo":"gm2"}"#,
            "\n"
        ),
    )
    .unwrap();

    // 6. Copilot (`events.jsonl`)
    let copilot_sess = home_dir
        .path()
        .join(".copilot")
        .join("session-state")
        .join("cp1");
    fs::create_dir_all(&copilot_sess).unwrap();
    fs::write(
        copilot_sess.join("events.jsonl"),
        concat!(
            r#"{"type":"session.start","data":{"selectedModel":"gpt-5","cwd":"/repo/cp"}}"#,
            "\n",
            r#"{"id":"ev1","type":"session.usage_record","timestamp":"2026-12-30T22:00:00.000Z","data":{"usage":{"inputTokens":400,"cacheReadTokens":100,"outputTokens":75}}}"#,
            "\n"
        ),
    )
    .unwrap();

    // 7. CodeBuddy (`projects/p1/cb1.jsonl`)
    let cb_proj = home_dir
        .path()
        .join(".codebuddy")
        .join("projects")
        .join("p1");
    fs::create_dir_all(&cb_proj).unwrap();
    fs::write(
        cb_proj.join("cb1.jsonl"),
        concat!(
            r#"{"type":"message","role":"assistant","sessionId":"cb1","cwd":"/repo/cb","timestamp":"2026-12-30T22:00:00.000Z","providerData":{"stepSeq":1,"requestModelId":"custom-myprov:deepseek-chat","rawUsage":{"prompt_tokens":320,"prompt_cache_hit_tokens":120,"completion_tokens":40}}}"#,
            "\n"
        ),
    )
    .unwrap();

    // 8. Qoder (`settings.json` anthropic protocol + `projects/p1/q1.jsonl`)
    let qoder_cfg = home_dir.path().join(".qoder");
    let qoder_proj = qoder_cfg.join("projects").join("p1");
    fs::create_dir_all(&qoder_proj).unwrap();
    fs::write(
        qoder_cfg.join("settings.json"),
        json!({ "customProviders": { "anth": { "protocol": "anthropic" } } }).to_string(),
    )
    .unwrap();
    fs::write(
        qoder_proj.join("q1.jsonl"),
        concat!(
            r#"{"type":"assistant","sessionId":"q1","cwd":"/repo/q","timestamp":"2026-12-30T22:00:00.000Z","customProviderId":"anth","message":{"id":"qm1","model":"anth/claude-sonnet-4-6","stop_reason":"end_turn","usage":{"input_tokens":180,"output_tokens":35,"cache_read_input_tokens":50}}}"#,
            "\n"
        ),
    )
    .unwrap();

    // 9. Grok (`updates.jsonl` with `turn_completed` and `costUsdTicks`)
    let grok_sess = home_dir.path().join(".grok").join("sessions").join("gk1");
    fs::create_dir_all(&grok_sess).unwrap();
    fs::write(
        grok_sess.join("updates.jsonl"),
        concat!(
            r#"{"method":"_x.ai/session/update","timestamp":"2026-12-30T22:00:00.000Z","params":{"sessionId":"gk1","update":{"sessionUpdate":"turn_completed","prompt_id":"p1","usage":{"modelUsage":{"grok-4":{"inputTokens":600,"cachedReadTokens":100,"outputTokens":90,"costUsdTicks":250000000}}}}}}"#,
            "\n"
        ),
    )
    .unwrap();

    // 10. Mistral Vibe (`unified/vb1/meta.json`)
    let vibe_sess = home_dir
        .path()
        .join(".vibe")
        .join("logs")
        .join("session")
        .join("unified")
        .join("vb1");
    fs::create_dir_all(&vibe_sess).unwrap();
    fs::write(
        vibe_sess.join("meta.json"),
        json!({
            "session_id": "vb1",
            "start_time": "2026-12-30T22:00:00.000Z",
            "config": { "model_name": "devstral-2" },
            "environment": { "working_directory": "/repo/vb" },
            "token_usage": { "input_tokens": 700, "cached_input_tokens": 200, "output_tokens": 85 }
        })
        .to_string(),
    )
    .unwrap();

    let shared_pi_str = shared_pi_dir.to_string_lossy().into_owned();
    let env = test_scan_env(
        home_dir.path(),
        &[("PI_CODING_AGENT_SESSION_DIR", &shared_pi_str)],
    );
    let settings = json!({
        "version": 1,
        "usage": { "fromComputer": true }
    });

    let res = service_with_env(
        profile.path(),
        &settings,
        &json!({ "action": "sync", "range": "7", "scope": "computer" }),
        now,
        &utc_offset,
        Some(&env),
    )
    .expect("sync across all supported local readers");
    let snap: ClientUsageSnapshot = serde_json::from_value(res).unwrap();

    let by_agent = |id: &str| -> &ClientModelUsage {
        snap.summary
            .models
            .iter()
            .find(|m| m.agent_id == id)
            .unwrap_or_else(|| panic!("missing model row for {id}"))
    };

    assert_eq!(by_agent("opencode").parts.input, 111.0);
    assert_eq!(by_agent("opencode").parts.reasoning, 5.0);
    assert_eq!(by_agent("zcode").parts.input, 300.0);
    assert_eq!(by_agent("zcode").parts.cache_read, 200.0);
    assert_eq!(by_agent("devin").model, "swe-2-flash");
    assert_eq!(by_agent("devin").parts.input, 250.0);
    assert_eq!(by_agent("pi").parts.input, 140.0);
    assert_eq!(by_agent("omp").parts.input, 260.0);
    assert_eq!(by_agent("gemini").parts.input, 350.0);
    assert_eq!(by_agent("gemini").parts.reasoning, 20.0);
    assert_eq!(by_agent("copilot").parts.input, 300.0);
    assert_eq!(by_agent("codebuddy").model, "deepseek-chat");
    assert_eq!(by_agent("codebuddy").parts.input, 200.0);
    assert_eq!(by_agent("qoder").model, "claude-sonnet-4-6");
    assert_eq!(by_agent("qoder").parts.input, 180.0);
    assert_eq!(by_agent("grok").parts.input, 500.0);
    assert!((by_agent("grok").parts.cost.unwrap() - 0.025).abs() < 1e-12);
    assert_eq!(by_agent("mistral-vibe").parts.input, 500.0);
    assert_eq!(by_agent("mistral-vibe").parts.cache_read, 200.0);
}

#[test]
fn local_sync_delegates_before_mutation_when_unsupported_logs_exist() {
    let profile = TempProfile::new("sync-unsupported");
    let home_dir = TempProfile::new("home-unsupported");
    let now = 1_798_675_200_000i64;

    // Seed Claude Code (supported) alongside two genuinely unsupported inputs:
    // 1. An unsupported compressed file format (`.jsonl.gz`) explicitly configured for Claude Code.
    // 2. An unsupported harness (`cursor`) with real files on disk via `customLogPaths`.
    let claude_proj = home_dir.path().join(".claude").join("projects").join("p1");
    fs::create_dir_all(&claude_proj).unwrap();
    fs::write(
        claude_proj.join("s1.jsonl"),
        r#"{"type":"assistant","timestamp":"2026-12-30T22:00:00.000Z","sessionId":"s1","message":{"id":"m1","model":"claude-sonnet-4-6","stop_reason":"end_turn","usage":{"input_tokens":100,"output_tokens":20}}}"#,
    )
    .unwrap();
    let gz_log = home_dir.path().join("archived-session.jsonl.gz");
    fs::write(&gz_log, b"\x1f\x8b\x08\x00unsupported-gzip-stream").unwrap();
    let cursor_dir = home_dir.path().join("cursor-logs");
    fs::create_dir_all(&cursor_dir).unwrap();
    fs::write(cursor_dir.join("state.vscdb"), b"opaque-cursor-store").unwrap();

    let env = test_scan_env(home_dir.path(), &[]);

    // Unsupported custom file format on a supported harness fails BEFORE creating usage.db.
    let settings_unsupported_file = json!({
        "version": 1,
        "usage": {
            "fromComputer": true,
            "customLogPaths": {
                "claude-code": [gz_log.to_string_lossy()]
            }
        }
    });
    assert_eq!(
        sync_with(profile.path(), &settings_unsupported_file, &env, now),
        Err("unsupported_op")
    );
    assert!(!profile.db_path().exists());

    // Unsupported harness with logs on disk fails BEFORE creating usage.db.
    let settings_unsupported_harness = json!({
        "version": 1,
        "usage": {
            "fromComputer": true,
            "customLogPaths": {
                "cursor": [cursor_dir.to_string_lossy()]
            }
        }
    });
    assert_eq!(
        sync_with(profile.path(), &settings_unsupported_harness, &env, now),
        Err("unsupported_op")
    );
    assert!(!profile.db_path().exists());

    // Once the unsupported harness is disabled in settings, local sync handles Claude cleanly!
    let settings_disabled = json!({
        "version": 1,
        "usage": {
            "fromComputer": true,
            "disabledLogAgents": ["cursor"],
            "customLogPaths": {
                "cursor": [cursor_dir.to_string_lossy()]
            }
        }
    });
    assert_eq!(
        sync_with(profile.path(), &settings_disabled, &env, now),
        Ok(json!({ "synced": true }))
    );
    assert!(profile.db_path().exists());
}

fn test_pb_varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let low = (n & 0x7f) as u8;
        n >>= 7;
        if n > 0 {
            out.push(low | 0x80);
        } else {
            out.push(low);
            break;
        }
    }
    out
}

fn test_pb_int(field: u32, value: u64) -> Vec<u8> {
    let mut out = test_pb_varint(u64::from(field << 3));
    out.extend(test_pb_varint(value));
    out
}

fn test_pb_bytes(field: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = test_pb_varint(u64::from((field << 3) | 2));
    out.extend(test_pb_varint(payload.len() as u64));
    out.extend_from_slice(payload);
    out
}

fn write_test_agy_conv_db(
    path: &Path,
    sid: &str,
    model: &str,
    input: u64,
    output: u64,
    at_sec: u64,
) {
    let _ = fs::remove_file(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB);
         CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
    )
    .unwrap();
    let mut usage = Vec::new();
    usage.extend(test_pb_int(2, input));
    usage.extend(test_pb_int(3, output));
    usage.extend(test_pb_bytes(7, b"req-0"));

    let mut chat = Vec::new();
    chat.extend(test_pb_bytes(4, &usage));
    chat.extend(test_pb_bytes(19, model.as_bytes()));
    let gen_blob = test_pb_bytes(1, &chat);

    let mut step = Vec::new();
    step.extend(test_pb_bytes(1, &test_pb_int(1, at_sec)));
    step.extend(test_pb_bytes(7, &test_pb_int(1, at_sec)));
    step.extend(test_pb_bytes(9, &usage));
    let mut meta = Vec::new();
    meta.extend(test_pb_int(2, 0));
    meta.extend(test_pb_int(3, 0));
    meta.extend(test_pb_bytes(4, sid.as_bytes()));
    step.extend(test_pb_bytes(20, &meta));

    conn.execute("INSERT INTO gen_metadata VALUES (0, ?1)", params![gen_blob])
        .unwrap();
    conn.execute("INSERT INTO steps VALUES (0, 15, 0, ?1)", params![step])
        .unwrap();
}

#[test]
fn settings_actions_reimport_clear_record_and_cached_opencode_providers() {
    let profile = TempProfile::new("settings-actions");
    let home_dir = TempProfile::new("home-reimport");
    let now = 1_798_675_200_000i64;

    // 1. Validation checks on clearRecord, reimport, and settings_action dispatcher.
    assert_eq!(
        clear_record(profile.path(), &json!({ "action": "clearRecord" })),
        Err("invalid_request")
    );
    assert_eq!(
        clear_record(
            profile.path(),
            &json!({ "action": "clearRecord", "confirm": true, "extra": 1 })
        ),
        Err("invalid_request")
    );
    // Missing DB is a safe no-op that creates nothing.
    assert_eq!(
        clear_record(
            profile.path(),
            &json!({ "action": "clearRecord", "confirm": true })
        ),
        Ok(json!({ "cleared": true }))
    );
    assert!(!profile.state_dir().exists());

    assert_eq!(
        settings_action(
            profile.path(),
            &json!({}),
            &json!({ "action": "unknownOp" })
        ),
        Err("unsupported_op")
    );

    // 2. Seed Copilot log, sync, then modify log and reimport.
    let cp_sess = home_dir
        .path()
        .join(".copilot")
        .join("session-state")
        .join("cp1");
    fs::create_dir_all(&cp_sess).unwrap();
    let cp_file = cp_sess.join("events.jsonl");
    fs::write(
        &cp_file,
        "{\"type\":\"session.start\",\"data\":{\"selectedModel\":\"gpt-5\"}}\n\
         {\"id\":\"ev1\",\"type\":\"session.usage_record\",\"timestamp\":\"2026-12-30T22:00:00.000Z\",\"data\":{\"usage\":{\"inputTokens\":100,\"outputTokens\":20}}}\n",
    )
    .unwrap();

    let env = test_scan_env(home_dir.path(), &[]);
    let settings = json!({
        "version": 1,
        "usage": { "fromComputer": true }
    });
    assert_eq!(
        sync_with(profile.path(), &settings, &env, now),
        Ok(json!({ "synced": true }))
    );

    // Reimport on supported agents with no logs on disk returns invalid_request (matching live-settings.ts).
    assert_eq!(
        reimport_with(
            profile.path(),
            &settings,
            &json!({ "action": "reimport", "agentId": "antigravity", "confirm": true }),
            &env,
            now
        ),
        Err("invalid_request")
    );
    assert_eq!(
        reimport_with(
            profile.path(),
            &settings,
            &json!({ "action": "reimport", "agentId": "codex", "confirm": true }),
            &env,
            now
        ),
        Err("invalid_request")
    );

    // Positive Antigravity reimport: seed conversation SQLite DB, sync, replace with smaller
    // totals & different model, then reimport -> old rows purged & replaced cleanly!
    let agy_sid = "12345678-1234-4123-8123-1234567890ab";
    let agy_db = home_dir
        .path()
        .join(".gemini")
        .join("antigravity-cli")
        .join("conversations")
        .join(format!("{agy_sid}.db"));
    let agy_at_sec = ((now - 3_600_000) / 1000) as u64;
    write_test_agy_conv_db(&agy_db, agy_sid, "gemini-4-neon", 180, 18, agy_at_sec);
    assert_eq!(
        sync_with(profile.path(), &settings, &env, now + 1000),
        Ok(json!({ "synced": true }))
    );
    let snap_agy1: ClientUsageSnapshot = serde_json::from_value(
        service_with(
            profile.path(),
            &settings,
            &json!({ "action": "load", "range": "7", "scope": "computer" }),
            now + 1000,
            &utc_offset,
        )
        .unwrap(),
    )
    .unwrap();
    let agy_before = snap_agy1
        .summary
        .models
        .iter()
        .find(|m| m.agent_id == "antigravity")
        .expect("initial antigravity row");
    assert_eq!(agy_before.model, "gemini-4-neon");
    assert_eq!(agy_before.parts.input, 180.0);
    assert_eq!(agy_before.parts.output, 18.0);

    // Reimport with an unsupported custom file format configured fails BEFORE mutation.
    let bad_agy_custom = home_dir.path().join("opaque.pb");
    fs::write(&bad_agy_custom, b"opaque-protobuf").unwrap();
    let settings_bad_agy = json!({
        "version": 1,
        "usage": {
            "fromComputer": true,
            "customLogPaths": { "antigravity": [bad_agy_custom.to_string_lossy()] }
        }
    });
    assert_eq!(
        reimport_with(
            profile.path(),
            &settings_bad_agy,
            &json!({ "action": "reimport", "agentId": "antigravity", "confirm": true }),
            &env,
            now + 1500
        ),
        Err("unsupported_op")
    );

    write_test_agy_conv_db(&agy_db, agy_sid, "claude-sonnet-4-6", 45, 5, agy_at_sec);
    assert_eq!(
        reimport_with(
            profile.path(),
            &settings,
            &json!({ "action": "reimport", "agentId": "antigravity", "confirm": true }),
            &env,
            now + 2000
        ),
        Ok(json!({ "reimported": true }))
    );
    let snap_agy2: ClientUsageSnapshot = serde_json::from_value(
        service_with(
            profile.path(),
            &settings,
            &json!({ "action": "load", "range": "7", "scope": "computer" }),
            now + 2000,
            &utc_offset,
        )
        .unwrap(),
    )
    .unwrap();
    let agy_after = snap_agy2
        .summary
        .models
        .iter()
        .find(|m| m.agent_id == "antigravity")
        .expect("reimported antigravity row");
    assert_eq!(agy_after.model, "claude-sonnet-4-6");
    assert_eq!(agy_after.parts.input, 45.0);
    assert_eq!(agy_after.parts.output, 5.0);

    // Overwrite Copilot log with smaller/different record and reimport -> old rows purged & replaced!
    fs::write(
        &cp_file,
        "{\"type\":\"session.start\",\"data\":{\"selectedModel\":\"gpt-5\"}}\n\
         {\"id\":\"ev2\",\"type\":\"session.usage_record\",\"timestamp\":\"2026-12-30T22:05:00.000Z\",\"data\":{\"usage\":{\"inputTokens\":55,\"outputTokens\":11}}}\n",
    )
    .unwrap();
    assert_eq!(
        reimport_with(
            profile.path(),
            &settings,
            &json!({ "action": "reimport", "agentId": "copilot", "confirm": true }),
            &env,
            now + 5000
        ),
        Ok(json!({ "reimported": true }))
    );
    let snap: ClientUsageSnapshot = serde_json::from_value(
        service_with(
            profile.path(),
            &settings,
            &json!({ "action": "load", "range": "7", "scope": "computer" }),
            now + 5000,
            &utc_offset,
        )
        .unwrap(),
    )
    .unwrap();
    let cp_row = snap
        .summary
        .models
        .iter()
        .find(|m| m.agent_id == "copilot")
        .expect("reimported copilot row");
    assert_eq!(cp_row.parts.input, 55.0);
    assert_eq!(cp_row.parts.output, 11.0);

    // 3. Cached OpenCode provider plan cards projected from `state/agents.json`.
    profile.write_state(
        "agents.json",
        &json!({
            "version": 1,
            "agents": {
                "opencode": {
                    "providers": [
                        {
                            "id": "anthropic",
                            "name": "Anthropic",
                            "usage": {
                                "limits": [
                                    {
                                        "window": "five_hour",
                                        "label": "5-hour",
                                        "state": "ok",
                                        "usedPercent": 42.5,
                                        "resetsAt": now + 3_600_000,
                                        "observedAt": now - 60_000
                                    }
                                ],
                                "balances": [
                                    { "label": "Credit", "amount": 12.5, "currency": "USD" }
                                ]
                            }
                        }
                    ]
                }
            }
        }),
    );
    let oc_settings = json!({
        "version": 1,
        "agents": {
            "opencode": { "enabled": true, "name": "OpenCode" }
        }
    });
    let limits_res = service_with(
        profile.path(),
        &oc_settings,
        &json!({ "action": "limits" }),
        now,
        &utc_offset,
    )
    .expect("cached opencode provider limits");
    let cards = limits_res["limits"].as_array().expect("limits array");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["id"], "opencode:anthropic");
    assert_eq!(cards[0]["name"], "Anthropic");
    assert_eq!(cards[0]["agentName"], "OpenCode");
    assert_eq!(cards[0]["limits"][0]["usedPercent"], 42.5);
    assert_eq!(cards[0]["balances"][0]["amount"], 12.5);
}
