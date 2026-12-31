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

use super::prefs::USAGE_QUOTA_PREFS_FILE;
use super::pricing::{normalize_model, price_for};
use super::query::service_with;
use super::time_ranges::{
    DAY_MS, HOUR_MS, MAX_USAGE_DAYS, clock_zones_with, day_starts_with, hour_starts_with,
    local_day_bounds_with,
};
use super::{
    LOG_READERS, NEEDS_HOST, QUARTER_MS, local_day_bounds_now, service, today, today_for_bounds,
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
    assert_eq!(today(profile.path(), &json!(null)), Err(NEEDS_HOST));
    assert_eq!(today(profile.path(), &json!([])), Err(NEEDS_HOST));
    assert_eq!(
        today(profile.path(), &json!({ "version": 2 })),
        Err(NEEDS_HOST)
    );
    assert_eq!(
        today(profile.path(), &json!({ "version": "1" })),
        Err(NEEDS_HOST)
    );
    assert_eq!(
        today(profile.path(), &json!({ "usage": null })),
        Err(NEEDS_HOST)
    );
    assert_eq!(
        today(
            profile.path(),
            &json!({ "usage": { "fromComputer": "false" } })
        ),
        Err(NEEDS_HOST)
    );
    assert_eq!(
        today(profile.path(), &json!({ "addedAgents": "bad" })),
        Err(NEEDS_HOST)
    );
    assert_eq!(
        today(
            profile.path(),
            &json!({ "addedAgents": [{ "id": "BAD_ID", "name": "x", "configDir": "y", "created": true }] })
        ),
        Err(NEEDS_HOST)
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
fn corrupt_outdated_newer_and_invalid_dbs_delegate_to_host() {
    let day_start_q: i64 = 1_997_280;
    let from_ms = day_start_q * QUARTER_MS;
    let to_ms = (day_start_q + 96) * QUARTER_MS;

    let p_corrupt = TempProfile::new("corrupt");
    fs::create_dir_all(p_corrupt.state_dir()).unwrap();
    fs::write(p_corrupt.db_path(), b"not a sqlite database at all").unwrap();
    assert_eq!(
        today_for_bounds(p_corrupt.path(), &json!({}), from_ms, to_ms),
        Err(NEEDS_HOST)
    );

    let p_zero = TempProfile::new("zero");
    fs::create_dir_all(p_zero.state_dir()).unwrap();
    fs::write(p_zero.db_path(), b"").unwrap();
    assert_eq!(
        today_for_bounds(p_zero.path(), &json!({}), from_ms, to_ms),
        Err(NEEDS_HOST)
    );

    let p_old = TempProfile::new("v10");
    {
        let conn = create_v11_db(&p_old);
        conn.execute_batch("PRAGMA user_version = 10;").unwrap();
    }
    assert_eq!(
        today_for_bounds(p_old.path(), &json!({}), from_ms, to_ms),
        Err(NEEDS_HOST)
    );

    let p_new = TempProfile::new("v12");
    {
        let conn = create_v11_db(&p_new);
        conn.execute_batch("PRAGMA user_version = 12;").unwrap();
    }
    assert_eq!(
        today_for_bounds(p_new.path(), &json!({}), from_ms, to_ms),
        Err(NEEDS_HOST)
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
        Err(NEEDS_HOST)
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
        Err(NEEDS_HOST)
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
        Err(NEEDS_HOST)
    );

    let p_orphan_wal = TempProfile::new("orphan-wal");
    fs::create_dir_all(p_orphan_wal.state_dir()).unwrap();
    fs::write(p_orphan_wal.state_dir().join("usage.db-wal"), b"wal").unwrap();
    assert_eq!(
        today_for_bounds(p_orphan_wal.path(), &json!({}), from_ms, to_ms),
        Err(NEEDS_HOST)
    );

    let p_unrecovered = TempProfile::new("unrecovered-wal");
    {
        let _conn = create_v11_db(&p_unrecovered);
    }
    fs::write(p_unrecovered.state_dir().join("usage.db-wal"), b"pending").unwrap();
    let _ = fs::remove_file(p_unrecovered.state_dir().join("usage.db-shm"));
    assert_eq!(
        today_for_bounds(p_unrecovered.path(), &json!({}), from_ms, to_ms),
        Err(NEEDS_HOST)
    );

    let p_journal = TempProfile::new("hot-journal");
    {
        let _conn = create_v11_db(&p_journal);
    }
    fs::write(p_journal.state_dir().join("usage.db-journal"), b"journal").unwrap();
    assert_eq!(
        today_for_bounds(p_journal.path(), &json!({}), from_ms, to_ms),
        Err(NEEDS_HOST)
    );

    let p_state_file = TempProfile::new("state-file");
    fs::write(p_state_file.state_dir(), b"file").unwrap();
    assert_eq!(
        today_for_bounds(p_state_file.path(), &json!({}), from_ms, to_ms),
        Err(NEEDS_HOST)
    );

    let p_db_dir = TempProfile::new("db-dir");
    fs::create_dir_all(p_db_dir.db_path()).unwrap();
    assert_eq!(
        today_for_bounds(p_db_dir.path(), &json!({}), from_ms, to_ms),
        Err(NEEDS_HOST)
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
        local_day_bounds_with(now_utc, |_| Err(NEEDS_HOST)),
        Err(NEEDS_HOST)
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
        assert_eq!(today(linked.path(), &json!({})), Err(NEEDS_HOST));
        assert_eq!(
            service(linked.path(), &json!({}), &json!({ "action": "status" })),
            Err(NEEDS_HOST)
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

    // Valid live network / scan actions must delegate to host and never fabricate results.
    let delegate_cases = [
        json!({ "action": "sync", "range": "7" }),
        json!({ "action": "limits", "refresh": true }),
        json!({ "action": "limits", "refresh": true, "agentId": "codex" }),
        json!({ "action": "refreshExternalQuotas", "sourceKey": "provider:relay-1", "force": true }),
    ];
    for payload in &delegate_cases {
        assert_eq!(
            service_with(profile.path(), &json!({}), payload, now, &utc_offset),
            Err(NEEDS_HOST),
            "live action must delegate: {payload}"
        );
    }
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

    // Corrupt agent-providers.json fails closed -> NEEDS_HOST.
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
        Err(NEEDS_HOST)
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
