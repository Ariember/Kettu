//! Direct read-only desktop service handler for `settings` action `today`.
//!
//! Serves sidebar and settings today-usage data directly from `<profile>/state/usage.db`
//! when `usage.fromComputer` is off (the desktop default). Any condition that requires
//! external log scanning, database creation/migration/recovery, or cannot be verified
//! safely returns `Err("needs_host")` so the caller delegates to the Node.js host.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{Date, OffsetDateTime, UtcOffset};

const NEEDS_HOST: &str = "needs_host";
const SCHEMA_VERSION: i64 = 11;
const QUARTER_MS: i64 = 900_000;

// Shared pricing catalog from the agent host; parsed lazily only when an unreported
// today bucket needs catalog lookup.
const PRICES_JSON: &str = include_str!("../../../../../src/agent-host/usage/prices.json");

// Mirrors `LOG_READERS` in `src/agent-host/usage/readers/index.ts`.
// The boolean indicates whether the reader supports `forAgent` per-instance readers.
const LOG_READERS: &[(&str, bool)] = &[
    ("claude-code", true),
    ("codex", true),
    ("opencode", true),
    ("pi", true),
    ("omp", true),
    ("antigravity", false),
    ("gemini", true),
    ("copilot", true),
    ("codebuddy", true),
    ("deepseek", true),
    ("kimi", true),
    ("minimax", true),
    ("grok", true),
    ("qoder", true),
    ("qoder-cn", true),
    ("zcode", true),
    ("cline", true),
    ("qwen", true),
    ("kilo", true),
    ("goose", true),
    ("hermes", true),
    ("mistral-vibe", true),
    ("devin", true),
];

const REQUIRED_BUCKET_COLUMNS: &[&str] = &[
    "quarter",
    "source",
    "agent_id",
    "model",
    "project",
    "reported",
    "rows",
    "input",
    "output",
    "reasoning",
    "cache_read",
    "cache_write",
    "cache_write_1h",
    "turns",
    "cost",
    "model_turns",
    "unknown_requests",
];

// Longest-first variant suffixes matching `usage_stats/pricing.rs` and `usage_records/common.rs`.
const VARIANT_SUFFIXES: &[&str] = &[
    "extra-high",
    "persistent",
    "thinking",
    "minimal",
    "medium",
    "tiered",
    "x-high",
    "xhigh",
    "high",
    "none",
    "low",
    "max",
    "off",
];

const EFFORTS: &[&str] = &[
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "x-high",
    "extra-high",
    "max",
    "persistent",
    "none",
    "off",
];

const PAREN_TAGS: &[&str] = &[
    "extra-high",
    "x-high",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "persistent",
    "thinking",
    "tiered",
    "none",
    "off",
];

#[derive(Debug, Clone, Deserialize)]
struct PriceEntry {
    input: f64,
    output: f64,
    #[serde(rename = "cacheRead")]
    cache_read: f64,
    #[serde(rename = "cacheWrite")]
    cache_write: f64,
    #[serde(rename = "cacheWrite1h", default)]
    cache_write_1h: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct PriceCatalog {
    models: HashMap<String, PriceEntry>,
}

static PRICE_CATALOG: OnceLock<Result<PriceCatalog, &'static str>> = OnceLock::new();

fn price_catalog() -> Result<&'static PriceCatalog, &'static str> {
    match PRICE_CATALOG
        .get_or_init(|| serde_json::from_str::<PriceCatalog>(PRICES_JSON).map_err(|_| NEEDS_HOST))
    {
        Ok(catalog) => Ok(catalog),
        Err(err) => Err(*err),
    }
}

#[derive(Debug, Clone)]
struct AddedAgentEntry {
    id: String,
    shared_config: bool,
}

#[derive(Debug, Clone)]
struct ReaderSlot {
    agent_id: String,
    shared_with: Option<String>,
}

#[derive(Debug, Clone)]
struct ParsedSettings {
    readers: Vec<ReaderSlot>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LogStatusOut {
    agent_id: String,
    rows: u64,
    failed: bool,
    found: Option<bool>,
    first: Option<i64>,
    synced_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shared_with: Option<String>,
}

#[derive(Debug, Serialize)]
struct TodayOut {
    total: u64,
    cost: Option<f64>,
    unpriced: u64,
    scanning: bool,
    recorded: bool,
    logs: Vec<LogStatusOut>,
}

#[derive(Debug, Default)]
struct LogStat {
    rows: u64,
    first: i64,
}

#[derive(Debug, Default)]
struct UsageStatsSummary {
    recorded: bool,
    logs: HashMap<String, LogStat>,
}

#[derive(Debug, Default)]
struct DayTotals {
    total: u64,
    cost: Option<f64>,
    unpriced: u64,
}

/// Returns the service DATA value for desktop `settings` action `today`.
///
/// Accepts raw profile `settings.json` JSON or `{}`. Returns `Err("needs_host")`
/// whenever `usage.fromComputer` is enabled, settings or database state are invalid,
/// schema migration or recovery is required, a symlink/reparse point is encountered,
/// or local timezone offsets cannot be determined.
pub fn today(profile: &Path, settings: &Value) -> Result<Value, &'static str> {
    let parsed = parse_settings(settings)?;
    let Some(db_path) = locate_usage_db(profile)? else {
        return serialize_today(&parsed, DayTotals::default(), UsageStatsSummary::default());
    };
    let (from_ms, to_ms) = local_day_bounds_now()?;
    read_today_from_db(&db_path, &parsed, from_ms, to_ms)
}

#[cfg(test)]
fn today_for_bounds(
    profile: &Path,
    settings: &Value,
    from_ms: i64,
    to_ms: i64,
) -> Result<Value, &'static str> {
    let parsed = parse_settings(settings)?;
    let Some(db_path) = locate_usage_db(profile)? else {
        return serialize_today(&parsed, DayTotals::default(), UsageStatsSummary::default());
    };
    read_today_from_db(&db_path, &parsed, from_ms, to_ms)
}

fn read_today_from_db(
    db_path: &Path,
    parsed: &ParsedSettings,
    from_ms: i64,
    to_ms: i64,
) -> Result<Value, &'static str> {
    if to_ms <= from_ms {
        return Err(NEEDS_HOST);
    }
    let from_quarter = from_ms.div_euclid(QUARTER_MS);
    let to_quarter = to_ms.div_euclid(QUARTER_MS);
    if to_quarter <= from_quarter {
        return Err(NEEDS_HOST);
    }
    let conn = open_readonly_db(db_path)?;
    let stats = query_stats(&conn)?;
    let totals = query_today_totals(&conn, from_quarter, to_quarter)?;
    serialize_today(parsed, totals, stats)
}

fn serialize_today(
    parsed: &ParsedSettings,
    totals: DayTotals,
    stats: UsageStatsSummary,
) -> Result<Value, &'static str> {
    if let Some(cost) = totals.cost
        && (!cost.is_finite() || cost < 0.0)
    {
        return Err(NEEDS_HOST);
    }
    let logs = parsed
        .readers
        .iter()
        .map(|slot| {
            let (rows, first) = if slot.shared_with.is_some() {
                (0, None)
            } else if let Some(stat) = stats.logs.get(&slot.agent_id) {
                (stat.rows, Some(stat.first))
            } else {
                (0, None)
            };
            LogStatusOut {
                agent_id: slot.agent_id.clone(),
                rows,
                failed: false,
                found: None,
                first,
                synced_at: None,
                shared_with: slot.shared_with.clone(),
            }
        })
        .collect();
    let out = TodayOut {
        total: totals.total,
        cost: totals.cost,
        unpriced: totals.unpriced,
        scanning: false,
        recorded: stats.recorded,
        logs,
    };
    serde_json::to_value(out).map_err(|_| NEEDS_HOST)
}

fn parse_settings(settings: &Value) -> Result<ParsedSettings, &'static str> {
    let Some(root) = settings.as_object() else {
        return Err(NEEDS_HOST);
    };
    if let Some(version) = root.get("version")
        && version.as_u64() != Some(1)
    {
        return Err(NEEDS_HOST);
    }

    // Desktop defaults `usage.fromComputer` to false (`live-settings.ts`).
    let mut from_computer = false;
    if let Some(usage_val) = root.get("usage") {
        let Some(usage_obj) = usage_val.as_object() else {
            return Err(NEEDS_HOST);
        };
        if let Some(fc_val) = usage_obj.get("fromComputer") {
            let Some(fc) = fc_val.as_bool() else {
                return Err(NEEDS_HOST);
            };
            from_computer = fc;
        }
    }
    if from_computer {
        // External CLI log scanning, deduplication, and live scan progress require the host.
        return Err(NEEDS_HOST);
    }

    let mut added_agents = Vec::new();
    if let Some(added_val) = root.get("addedAgents") {
        let Some(items) = added_val.as_array() else {
            return Err(NEEDS_HOST);
        };
        for item in items {
            let Some(obj) = item.as_object() else {
                return Err(NEEDS_HOST);
            };
            let Some(id) = obj.get("id").and_then(Value::as_str) else {
                return Err(NEEDS_HOST);
            };
            if !is_valid_agent_id(id) {
                return Err(NEEDS_HOST);
            }
            if !obj.get("name").is_some_and(Value::is_string)
                || !obj.get("configDir").is_some_and(Value::is_string)
                || !obj.get("created").is_some_and(Value::is_boolean)
            {
                return Err(NEEDS_HOST);
            }
            let shared_config = match obj.get("sharedConfig") {
                None => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err(NEEDS_HOST),
            };
            added_agents.push(AddedAgentEntry {
                id: id.to_owned(),
                shared_config,
            });
        }
    }

    Ok(ParsedSettings {
        readers: build_active_readers(&added_agents),
    })
}

fn harness_of(agent_id: &str) -> &str {
    agent_id.split('~').next().unwrap_or(agent_id)
}

fn is_valid_agent_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 105 {
        return false;
    }
    let mut parts = id.split('~');
    let Some(harness) = parts.next() else {
        return false;
    };
    if !is_valid_harness_segment(harness) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(slug) => parts.next().is_none() && is_valid_slug_segment(slug),
    }
}

fn is_valid_harness_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_valid_slug_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 40
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn build_active_readers(added_agents: &[AddedAgentEntry]) -> Vec<ReaderSlot> {
    let mut slots = Vec::with_capacity(LOG_READERS.len() + added_agents.len());
    let mut seen: HashSet<&str> = HashSet::with_capacity(LOG_READERS.len() + added_agents.len());
    for &(base_id, has_for_agent) in LOG_READERS {
        if seen.insert(base_id) {
            slots.push(ReaderSlot {
                agent_id: base_id.to_owned(),
                shared_with: None,
            });
        }
        if !has_for_agent {
            continue;
        }
        for added in added_agents {
            let id = added.id.as_str();
            if id == base_id || harness_of(id) != base_id || !seen.insert(id) {
                continue;
            }
            slots.push(ReaderSlot {
                agent_id: added.id.clone(),
                shared_with: if added.shared_config {
                    Some(base_id.to_owned())
                } else {
                    None
                },
            });
        }
    }
    slots
}

// ---------------------------------------------------------------------------
// Filesystem validation (no creation, no mutation, no symlink/reparse traversal)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

enum SidecarState {
    Missing,
    File(u64),
}

fn inspect_sidecar(path: &Path) -> Result<SidecarState, &'static str> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(SidecarState::Missing),
        Err(_) => Err(NEEDS_HOST),
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(NEEDS_HOST);
            }
            Ok(SidecarState::File(meta.len()))
        }
    }
}

fn locate_usage_db(profile: &Path) -> Result<Option<PathBuf>, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err(NEEDS_HOST);
    }
    match fs::symlink_metadata(profile) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(NEEDS_HOST),
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
        }
    }

    let state_dir = profile.join("state");
    match fs::symlink_metadata(&state_dir) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(NEEDS_HOST),
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
        }
    }

    let db_path = state_dir.join("usage.db");
    let wal_path = state_dir.join("usage.db-wal");
    let shm_path = state_dir.join("usage.db-shm");
    let journal_path = state_dir.join("usage.db-journal");

    let wal = inspect_sidecar(&wal_path)?;
    let shm = inspect_sidecar(&shm_path)?;
    let journal = inspect_sidecar(&journal_path)?;

    match fs::symlink_metadata(&db_path) {
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if !matches!(wal, SidecarState::Missing)
                || !matches!(shm, SidecarState::Missing)
                || !matches!(journal, SidecarState::Missing)
            {
                return Err(NEEDS_HOST);
            }
            Ok(None)
        }
        Err(_) => Err(NEEDS_HOST),
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() == 0 {
                return Err(NEEDS_HOST);
            }
            // Non-empty WAL without SHM or non-empty rollback journal requires write recovery.
            if let SidecarState::File(wal_len) = wal
                && wal_len > 0
                && matches!(shm, SidecarState::Missing)
            {
                return Err(NEEDS_HOST);
            }
            if let SidecarState::File(journal_len) = journal
                && journal_len > 0
            {
                return Err(NEEDS_HOST);
            }
            Ok(Some(db_path))
        }
    }
}

// ---------------------------------------------------------------------------
// Local timezone day boundaries
// ---------------------------------------------------------------------------

fn local_day_bounds_now() -> Result<(i64, i64), &'static str> {
    local_day_bounds_with(OffsetDateTime::now_utc(), |dt| {
        UtcOffset::local_offset_at(dt).map_err(|_| NEEDS_HOST)
    })
}

fn local_day_bounds_with<F>(
    now_utc: OffsetDateTime,
    offset_at: F,
) -> Result<(i64, i64), &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let now_offset = offset_at(now_utc)?;
    let local_date = now_utc.to_offset(now_offset).date();
    let next_date = local_date.next_day().ok_or(NEEDS_HOST)?;
    let from_ms = local_midnight_ms_with(local_date, &offset_at)?;
    let to_ms = local_midnight_ms_with(next_date, &offset_at)?;
    if to_ms <= from_ms {
        return Err(NEEDS_HOST);
    }
    Ok((from_ms, to_ms))
}

fn local_midnight_ms_with<F>(date: Date, offset_at: &F) -> Result<i64, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let naive = date.midnight();
    let guess_offset = offset_at(naive.assume_utc())?;
    let guess_instant = naive.assume_offset(guess_offset);
    let refined_offset = offset_at(guess_instant)?;
    let refined_instant = naive.assume_offset(refined_offset);
    let final_offset = offset_at(refined_instant)?;
    let final_instant = naive.assume_offset(final_offset);
    let ms = final_instant.unix_timestamp_nanos() / 1_000_000;
    i64::try_from(ms).map_err(|_| NEEDS_HOST)
}

// ---------------------------------------------------------------------------
// Read-only SQLite access and strict column validation
// ---------------------------------------------------------------------------

fn open_readonly_db(db_path: &Path) -> Result<Connection, &'static str> {
    let conn = super::read_database(db_path)?;
    conn.execute_batch("PRAGMA busy_timeout = 250; PRAGMA query_only = ON;")
        .map_err(|_| NEEDS_HOST)?;

    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| NEEDS_HOST)?;
    if version != SCHEMA_VERSION {
        return Err(NEEDS_HOST);
    }

    if !has_real_table(&conn, "usage")? || !has_real_table(&conn, "buckets")? {
        return Err(NEEDS_HOST);
    }
    verify_buckets_schema(&conn)?;
    Ok(conn)
}

fn has_real_table(conn: &Connection, name: &str) -> Result<bool, &'static str> {
    let mut stmt = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")
        .map_err(|_| NEEDS_HOST)?;
    let mut rows = stmt.query(params![name]).map_err(|_| NEEDS_HOST)?;
    Ok(rows.next().map_err(|_| NEEDS_HOST)?.is_some())
}

fn verify_buckets_schema(conn: &Connection) -> Result<(), &'static str> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(buckets)")
        .map_err(|_| NEEDS_HOST)?;
    let mut rows = stmt.query([]).map_err(|_| NEEDS_HOST)?;
    let mut cols: HashSet<String> = HashSet::new();
    while let Some(row) = rows.next().map_err(|_| NEEDS_HOST)? {
        let name = read_strict_text(row, 1)?;
        cols.insert(name.to_owned());
    }
    for &required in REQUIRED_BUCKET_COLUMNS {
        if !cols.contains(required) {
            return Err(NEEDS_HOST);
        }
    }
    Ok(())
}

fn read_strict_text<'a>(row: &'a rusqlite::Row<'_>, idx: usize) -> Result<&'a str, &'static str> {
    match row.get_ref(idx).map_err(|_| NEEDS_HOST)? {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).map_err(|_| NEEDS_HOST),
        _ => Err(NEEDS_HOST),
    }
}

fn read_strict_i64(row: &rusqlite::Row<'_>, idx: usize) -> Result<i64, &'static str> {
    match row.get_ref(idx).map_err(|_| NEEDS_HOST)? {
        ValueRef::Integer(v) => Ok(v),
        _ => Err(NEEDS_HOST),
    }
}

fn read_strict_non_neg_u64(row: &rusqlite::Row<'_>, idx: usize) -> Result<u64, &'static str> {
    let v = read_strict_i64(row, idx)?;
    u64::try_from(v).map_err(|_| NEEDS_HOST)
}

fn read_strict_non_neg_f64(row: &rusqlite::Row<'_>, idx: usize) -> Result<f64, &'static str> {
    let v = match row.get_ref(idx).map_err(|_| NEEDS_HOST)? {
        ValueRef::Real(f) => f,
        ValueRef::Integer(i) => i as f64,
        _ => return Err(NEEDS_HOST),
    };
    if v.is_finite() && v >= 0.0 {
        Ok(v)
    } else {
        Err(NEEDS_HOST)
    }
}

fn query_stats(conn: &Connection) -> Result<UsageStatsSummary, &'static str> {
    let mut stmt = conn
        .prepare(
            "SELECT agent_id, source, SUM(rows + unknown_requests), MIN(quarter), \
                    MIN(rows), MIN(unknown_requests) \
             FROM buckets GROUP BY agent_id, source",
        )
        .map_err(|_| NEEDS_HOST)?;
    let mut rows = stmt.query([]).map_err(|_| NEEDS_HOST)?;
    let mut summary = UsageStatsSummary::default();
    while let Some(row) = rows.next().map_err(|_| NEEDS_HOST)? {
        let agent_id = read_strict_text(row, 0)?;
        let source = read_strict_text(row, 1)?;
        let count = read_strict_non_neg_u64(row, 2)?;
        let first_quarter = read_strict_i64(row, 3)?;
        let _min_rows = read_strict_non_neg_u64(row, 4)?;
        let _min_unknown = read_strict_non_neg_u64(row, 5)?;
        let first_ms = first_quarter.checked_mul(QUARTER_MS).ok_or(NEEDS_HOST)?;
        match source {
            "kettu" => {
                summary.recorded = true;
            }
            "log" => {
                summary.logs.insert(
                    agent_id.to_owned(),
                    LogStat {
                        rows: count,
                        first: first_ms,
                    },
                );
            }
            _ => return Err(NEEDS_HOST),
        }
    }
    Ok(summary)
}

fn query_today_totals(
    conn: &Connection,
    from_quarter: i64,
    to_quarter: i64,
) -> Result<DayTotals, &'static str> {
    let mut stmt = conn
        .prepare(
            "SELECT model, reported, rows, input, output, reasoning, \
                    cache_read, cache_write, cache_write_1h, cost \
             FROM buckets \
             WHERE quarter >= ?1 AND quarter < ?2 AND source = 'kettu'",
        )
        .map_err(|_| NEEDS_HOST)?;
    let mut rows = stmt
        .query(params![from_quarter, to_quarter])
        .map_err(|_| NEEDS_HOST)?;

    let mut totals = DayTotals::default();
    let mut price_cache: HashMap<String, Option<&'static PriceEntry>> = HashMap::new();

    while let Some(row) = rows.next().map_err(|_| NEEDS_HOST)? {
        let model = read_strict_text(row, 0)?;
        let reported = read_strict_i64(row, 1)?;
        if reported != 0 && reported != 1 {
            return Err(NEEDS_HOST);
        }
        let row_count = read_strict_non_neg_u64(row, 2)?;
        let input = read_strict_non_neg_u64(row, 3)?;
        let output = read_strict_non_neg_u64(row, 4)?;
        let reasoning = read_strict_non_neg_u64(row, 5)?;
        let cache_read = read_strict_non_neg_u64(row, 6)?;
        let cache_write = read_strict_non_neg_u64(row, 7)?;
        let cache_write_1h = read_strict_non_neg_u64(row, 8)?;
        if cache_write_1h > cache_write {
            return Err(NEEDS_HOST);
        }
        let row_cost = read_strict_non_neg_f64(row, 9)?;

        let row_tokens = input
            .checked_add(output)
            .and_then(|v| v.checked_add(reasoning))
            .and_then(|v| v.checked_add(cache_read))
            .and_then(|v| v.checked_add(cache_write))
            .ok_or(NEEDS_HOST)?;
        totals.total = totals.total.checked_add(row_tokens).ok_or(NEEDS_HOST)?;

        if reported == 1 {
            totals.cost = Some(totals.cost.unwrap_or(0.0) + row_cost);
            continue;
        }

        // Only parse and query the embedded pricing catalog when needed.
        if row_count == 0 && row_tokens == 0 {
            continue;
        }
        let price = if let Some(&cached) = price_cache.get(model) {
            cached
        } else {
            let resolved = price_for(model)?;
            price_cache.insert(model.to_owned(), resolved);
            resolved
        };

        if let Some(entry) = price {
            if row_count > 0 {
                let write_5m = cache_write - cache_write_1h;
                let hour_price = entry.cache_write_1h.unwrap_or(entry.cache_write);
                let est = (input as f64) * entry.input
                    + ((output + reasoning) as f64) * entry.output
                    + (cache_read as f64) * entry.cache_read
                    + (write_5m as f64) * entry.cache_write
                    + (cache_write_1h as f64) * hour_price;
                if !est.is_finite() || est < 0.0 {
                    return Err(NEEDS_HOST);
                }
                totals.cost = Some(totals.cost.unwrap_or(0.0) + est);
            }
        } else {
            totals.unpriced = totals.unpriced.checked_add(row_tokens).ok_or(NEEDS_HOST)?;
        }
    }

    if let Some(c) = totals.cost
        && (!c.is_finite() || c < 0.0)
    {
        return Err(NEEDS_HOST);
    }
    Ok(totals)
}

// ---------------------------------------------------------------------------
// Model normalization and pricing lookup (exact parity with usage_stats/pricing.rs)
// ---------------------------------------------------------------------------

fn strip_one_trailing_tag(s: &str) -> Option<&str> {
    if let Some(before_close) = s.strip_suffix(']') {
        let open = before_close.rfind('[')?;
        if !before_close[open + 1..].contains(']') {
            return Some(before_close[..open].trim_end());
        }
        return None;
    }
    if let Some(before_close) = s.strip_suffix(')') {
        let open = before_close.rfind('(')?;
        let inner = &before_close[open + 1..];
        if PAREN_TAGS.contains(&inner) {
            return Some(before_close[..open].trim_end());
        }
    }
    None
}

fn strip_compact_date_suffix(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 9 && b[b.len() - 9] == b'-' && b[b.len() - 8..].iter().all(u8::is_ascii_digit) {
        &s[..b.len() - 9]
    } else {
        s
    }
}

fn strip_dashed_date_suffix(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 11
        && b[b.len() - 11] == b'-'
        && b[b.len() - 10..b.len() - 6].iter().all(u8::is_ascii_digit)
        && b[b.len() - 6] == b'-'
        && b[b.len() - 5..b.len() - 3].iter().all(u8::is_ascii_digit)
        && b[b.len() - 3] == b'-'
        && b[b.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        &s[..b.len() - 11]
    } else {
        s
    }
}

fn canonical_model(model: &str) -> String {
    let Some(rest) = model.strip_prefix("gemini-4-helium") else {
        return model.to_owned();
    };
    let mut rem = rest;
    while !rem.is_empty() {
        let Some(after_sep) = rem.strip_prefix('-').or_else(|| rem.strip_prefix(':')) else {
            return model.to_owned();
        };
        let Some(matched) = VARIANT_SUFFIXES.iter().copied().find(|suffix| {
            after_sep.strip_prefix(suffix).is_some_and(|tail| {
                tail.is_empty() || tail.starts_with('-') || tail.starts_with(':')
            })
        }) else {
            return model.to_owned();
        };
        rem = &after_sep[matched.len()..];
    }
    format!("gemini-helium{rest}")
}

fn normalize_model(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    let mut current = lower.as_str();
    for _ in 0..3 {
        let Some(next) = strip_one_trailing_tag(current) else {
            break;
        };
        let next = next.trim();
        if next.len() == current.len() {
            break;
        }
        current = next;
    }
    let mut parts: Vec<&str> = current.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() > 1
        && let Some(last) = parts.last()
        && EFFORTS.contains(last)
    {
        parts.pop();
    }
    let model = parts.last().copied().unwrap_or("");
    let after_compact = strip_compact_date_suffix(model);
    canonical_model(strip_dashed_date_suffix(after_compact))
}

fn swap_digit_sep(input: &str, from: u8, to: u8) -> Option<String> {
    let bytes = input.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    let mut changed = false;
    let mut out = bytes.to_vec();
    for i in 1..bytes.len() - 1 {
        if bytes[i] == from && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            out[i] = to;
            changed = true;
        }
    }
    if changed {
        String::from_utf8(out).ok()
    } else {
        None
    }
}

fn lookup_price(catalog: &'static PriceCatalog, candidate: &str) -> Option<&'static PriceEntry> {
    if candidate.is_empty() {
        return None;
    }
    if let Some(exact) = catalog.models.get(candidate) {
        return Some(exact);
    }
    if let Some(dotted) = swap_digit_sep(candidate, b'-', b'.')
        && let Some(price) = catalog.models.get(&dotted)
    {
        return Some(price);
    }
    if let Some(dashed) = swap_digit_sep(candidate, b'.', b'-')
        && let Some(price) = catalog.models.get(&dashed)
    {
        return Some(price);
    }
    None
}

fn strip_one_trailing_variant(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    for suffix in VARIANT_SUFFIXES {
        let sb = suffix.as_bytes();
        if bytes.len() > sb.len() && bytes[bytes.len() - sb.len()..] == *sb {
            let sep = bytes[bytes.len() - sb.len() - 1];
            if sep == b'-' || sep == b':' {
                return Some(&s[..bytes.len() - sb.len() - 1]);
            }
        }
    }
    let without_dashed = strip_dashed_date_suffix(s);
    if without_dashed.len() != s.len() {
        return Some(without_dashed);
    }
    let without_compact = strip_compact_date_suffix(s);
    if without_compact.len() != s.len() {
        return Some(without_compact);
    }
    if bytes.len() >= 2
        && bytes[bytes.len() - 2] == b'-'
        && bytes[bytes.len() - 1].is_ascii_lowercase()
    {
        return Some(&s[..bytes.len() - 2]);
    }
    None
}

fn price_for(model: &str) -> Result<Option<&'static PriceEntry>, &'static str> {
    if model.is_empty() {
        return Ok(None);
    }
    let catalog = price_catalog()?;
    if let Some(exact) = catalog.models.get(model) {
        return Ok(Some(exact));
    }
    let normalized = normalize_model(model);
    if normalized.is_empty() {
        return Ok(None);
    }
    if let Some(direct) = lookup_price(catalog, &normalized) {
        return Ok(Some(direct));
    }
    let mut base = normalized.as_str();
    for _ in 0..4 {
        let Some(next) = strip_one_trailing_variant(base) else {
            break;
        };
        if next.len() == base.len() {
            break;
        }
        base = next;
        if let Some(matched) = lookup_price(catalog, base) {
            return Ok(Some(matched));
        }
    }
    let preview = format!("{base}-preview");
    Ok(lookup_price(catalog, &preview))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use time::Month;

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
        conn.execute(
            "INSERT INTO buckets (
                quarter, source, agent_id, model, project, reported, rows,
                input, output, reasoning, cache_read, cache_write, cache_write_1h,
                turns, cost, model_turns, unknown_requests
            ) VALUES (?1, ?2, ?3, ?4, '', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?13, ?15)",
            params![
                quarter,
                source,
                agent_id,
                model,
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
                unknown_requests,
            ],
        )
        .expect("insert bucket");
    }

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

        // Missing profile directory itself also yields empty without creating directories.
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
    fn delegates_when_from_computer_enabled_or_settings_invalid() {
        let profile = TempProfile::new("settings");
        assert_eq!(
            today(
                profile.path(),
                &json!({ "version": 1, "usage": { "fromComputer": true } })
            ),
            Err(NEEDS_HOST)
        );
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

            // 1. Priced via embedded catalog with date suffix + cache_write_1h split.
            // claude-opus-4-6: input=5e-6, output=25e-6, cacheRead=5e-7,
            // cacheWrite=6.25e-6, cacheWrite1h=10e-6.
            insert_bucket(
                &conn,
                day_start_q + 4,
                "kettu",
                "claude-code",
                "claude-opus-4-6-20260101",
                0,
                2,
                1_000, // 0.005
                200,   // (200 + 100) * 25e-6 = 0.0075
                100,
                400, // 400 * 5e-7 = 0.0002
                300, // 200 * 6.25e-6 = 0.00125; 100 * 10e-6 = 0.001
                100,
                0.0,
                0,
            );

            // 2. Priced via canonical_model + variant strip (`gemini-4-helium-high` -> `gemini-helium`).
            // gemini-helium: input=1.5e-6, output=7.5e-6, cacheRead=7.5e-8, cacheWrite=0.
            insert_bucket(
                &conn,
                day_start_q + 8,
                "kettu",
                "antigravity",
                "gemini-4-helium-high",
                0,
                1,
                2_000, // 0.003
                400,   // 0.003
                0,
                0,
                0,
                0,
                0.0,
                0,
            );

            // 3. Reported cost overrides catalog even for an unknown model name.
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

            // 4. Unpriced model adds to both total and unpriced without nulling cost.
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

            // 5. Unknown-only gateway bucket today (rows=0, unknown_requests=3) has 0 tokens.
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

            // 6. Log rows must be ignored by totals while fromComputer=false,
            //    but reported in `logs` status with `rows + unknown_requests` and `first`.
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

            // 7. Yesterday and tomorrow Kettu rows must be excluded from today's window.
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

        // Row 1: 1000+200+100+400+300 = 2000
        // Row 2: 2000+400 = 2400
        // Row 3: 500+250 = 750
        // Row 4: 700+300 = 1000
        // Total = 6150, unpriced = 1000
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

        // 23 base readers + 1 dynamic added agent (`codex~work`); `antigravity~extra` is not separate.
        assert_eq!(parsed.logs.len(), LOG_READERS.len() + 1);
        let codex_pos = parsed
            .logs
            .iter()
            .position(|l| l.agent_id == "codex")
            .expect("codex log entry");
        let codex_log = &parsed.logs[codex_pos];
        assert_eq!(codex_log.rows, 10); // 5 + 2 + 3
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

        // Read-only access must not leave new WAL/SHM sidecars behind after clean DB close.
        assert!(!profile.state_dir().join("usage.db-shm").exists());
    }

    #[test]
    fn unknown_only_and_yesterday_and_log_only_cases() {
        let day_start_q: i64 = 1_997_280;
        let from_ms = day_start_q * QUARTER_MS;
        let to_ms = (day_start_q + 96) * QUARTER_MS;

        // 1. Only an unknown-requests bucket today (rows=0): cost must stay None, not Some(0.0).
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

        // 2. Yesterday-only Kettu row: today total is 0, cost is None, recorded is true.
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

        // 3. Log-only DB (no Kettu rows at all): recorded must be false.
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

        // Corrupt bytes.
        let p_corrupt = TempProfile::new("corrupt");
        fs::create_dir_all(p_corrupt.state_dir()).unwrap();
        fs::write(p_corrupt.db_path(), b"not a sqlite database at all").unwrap();
        assert_eq!(
            today_for_bounds(p_corrupt.path(), &json!({}), from_ms, to_ms),
            Err(NEEDS_HOST)
        );

        // Zero-byte existing DB.
        let p_zero = TempProfile::new("zero");
        fs::create_dir_all(p_zero.state_dir()).unwrap();
        fs::write(p_zero.db_path(), b"").unwrap();
        assert_eq!(
            today_for_bounds(p_zero.path(), &json!({}), from_ms, to_ms),
            Err(NEEDS_HOST)
        );

        // Schema v10 requiring migration.
        let p_old = TempProfile::new("v10");
        {
            let conn = create_v11_db(&p_old);
            conn.execute_batch("PRAGMA user_version = 10;").unwrap();
        }
        assert_eq!(
            today_for_bounds(p_old.path(), &json!({}), from_ms, to_ms),
            Err(NEEDS_HOST)
        );

        // Newer incompatible schema v12.
        let p_new = TempProfile::new("v12");
        {
            let conn = create_v11_db(&p_new);
            conn.execute_batch("PRAGMA user_version = 12;").unwrap();
        }
        assert_eq!(
            today_for_bounds(p_new.path(), &json!({}), from_ms, to_ms),
            Err(NEEDS_HOST)
        );

        // Missing buckets table despite user_version = 11.
        let p_missing_tbl = TempProfile::new("missing-tbl");
        fs::create_dir_all(p_missing_tbl.state_dir()).unwrap();
        {
            let conn = Connection::open(p_missing_tbl.db_path()).unwrap();
            conn.execute_batch(
                "CREATE TABLE usage (key TEXT PRIMARY KEY); PRAGMA user_version = 11;",
            )
            .unwrap();
        }
        assert_eq!(
            today_for_bounds(p_missing_tbl.path(), &json!({}), from_ms, to_ms),
            Err(NEEDS_HOST)
        );

        // Invalid bucket values (reported = 2, or cache_write_1h > cache_write).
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

        // Orphan WAL without DB, and non-empty WAL without SHM.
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

        // Non-empty rollback journal.
        let p_journal = TempProfile::new("hot-journal");
        {
            let _conn = create_v11_db(&p_journal);
        }
        fs::write(p_journal.state_dir().join("usage.db-journal"), b"journal").unwrap();
        assert_eq!(
            today_for_bounds(p_journal.path(), &json!({}), from_ms, to_ms),
            Err(NEEDS_HOST)
        );

        // state is a file instead of directory; usage.db is a directory instead of file.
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
        // UTC+08:00 normal 24h day.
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

        // UTC+05:45 (Nepal): still quarter-hour aligned (96 quarters).
        let nepal = UtcOffset::from_hms(5, 45, 0).unwrap();
        let (n_from, n_to) = local_day_bounds_with(now_utc, |_| Ok(nepal)).unwrap();
        assert_eq!(n_from % QUARTER_MS, 0);
        assert_eq!((n_to - n_from) / QUARTER_MS, 96);

        // Pacific/Auckland fall-back day (2026-04-05): transition at 2026-04-04T14:00:00Z
        // (+13 -> +12). Local midnight is 2026-04-04T11:00:00Z (+13), and next midnight
        // is 2026-04-05T12:00:00Z (+12), making a 25-hour (100-quarter) local day.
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

        // Indeterminate local offset must delegate rather than falling back to UTC.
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
        let created =
            std::os::windows::fs::symlink_file(target.db_path(), linked.db_path()).is_ok();
        #[cfg(not(any(unix, windows)))]
        let created = false;

        if created {
            assert_eq!(today(linked.path(), &json!({})), Err(NEEDS_HOST));
        }
    }

    #[test]
    fn seeded_real_today_uses_local_timezone_and_preserves_db_readonly() {
        let Ok((from_ms, to_ms)) = local_day_bounds_now() else {
            // Multi-threaded Unix environments may not allow safe local offset lookup.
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
            // Outside today (previous quarter and next-day start quarter).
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
}
