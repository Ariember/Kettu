//! Native SQLite usage database owned by the usage worker thread.
//! Handles schema v1..v11 migrations, corruption recovery, embedded model pricing,
//! transactional row upserts with `keeps_newer` deduplication and quarter-hour
//! bucket accounting, gap settling, bucket paging, WAL folding, time-window/clock-zone/
//! drill-down summaries, per-turn usage lookups, and bounded incremental freelist reclamation.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use napi::bindgen_prelude::{AsyncTask, Env, Error, Result, Task};
use napi_derive::napi;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::file_io::platform::{move_file_new, os_error_code};
use crate::usage_records::NativeSessionTotals;
use crate::usage_records::common::{canonical_model, normalize_model};
use crate::usage_stats::attribution::NativeAgentTokenParts;
use crate::usage_stats::pricing::{
    KeepsNewerFields, NativeTurnUsage, TurnCostRow, build_turn_usage_core, harness_of,
    is_agy_placeholder_model, keeps_newer_core, parse_turn_entry_id_str, price_catalog, price_for,
    resolve_static_agy_placeholder,
};

mod unknown;

pub(crate) const SCHEMA_VERSION: i64 = 11;
pub(crate) const QUARTER_MS: i64 = 900_000;
const GAP_PREFIX: &str = "claude-gap:";
const HIDDEN_PREFIX: &str = "hidden-gap:";
const WAL_FOLD_BYTES: u64 = 8 * 1024 * 1024;
const WAL_CLOSE_WAIT_MS: i64 = 250;

const SQLITE_CORRUPT: i32 = 11;
const SQLITE_NOTADB: i32 = 26;
const AUTO_VACUUM_INCREMENTAL: i64 = 2;
const INCREMENTAL_VACUUM_PAGES: i64 = 500;
const WRITE_RECLAIM_ROW_INTERVAL: usize = 500;
const WRITE_RECLAIM_MIN_FREELIST: i64 = 64;

const GAP_SCHEMA_SQL: &str = "
  CREATE INDEX IF NOT EXISTS usage_claude_session ON usage (session_id) WHERE source = 'log' AND key >= 'claude' AND key < 'claudf';
  CREATE INDEX IF NOT EXISTS usage_kettu_session ON usage (session_id) WHERE source = 'kettu';
  CREATE TABLE IF NOT EXISTS totals (
    session_id TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    agent_id   TEXT NOT NULL,
    project    TEXT,
    at         INTEGER NOT NULL,
    until      INTEGER,
    start      INTEGER,
    base       INTEGER NOT NULL,
    models     TEXT NOT NULL,
    PRIMARY KEY (session_id, seq)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE IF NOT EXISTS kin (
    session_id TEXT NOT NULL,
    other      TEXT NOT NULL,
    PRIMARY KEY (session_id, other)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE IF NOT EXISTS unsettled (
    session_id TEXT PRIMARY KEY,
    agent_id   TEXT NOT NULL
  ) STRICT, WITHOUT ROWID;
";

const SCHEMA_SQL: &str = "
  CREATE TABLE usage (
    key         TEXT PRIMARY KEY,
    source      TEXT NOT NULL,
    agent_id    TEXT NOT NULL,
    session_id  TEXT,
    project     TEXT,
    model       TEXT NOT NULL,
    at          INTEGER NOT NULL,
    input       INTEGER NOT NULL,
    output      INTEGER NOT NULL,
    reasoning   INTEGER,
    cache_read  INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    turn        INTEGER NOT NULL,
    cost        REAL,
    model_turn  INTEGER NOT NULL DEFAULT 0,
    usage_unknown INTEGER NOT NULL DEFAULT 0
  ) STRICT, WITHOUT ROWID;
  CREATE INDEX usage_by_agent ON usage (source, agent_id);
  CREATE TABLE buckets (
    quarter     INTEGER NOT NULL,
    source      TEXT NOT NULL,
    agent_id    TEXT NOT NULL,
    model       TEXT NOT NULL,
    project     TEXT NOT NULL,
    reported    INTEGER NOT NULL DEFAULT 0,
    rows        INTEGER NOT NULL,
    input       INTEGER NOT NULL,
    output      INTEGER NOT NULL,
    reasoning   INTEGER NOT NULL,
    cache_read  INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    turns       INTEGER NOT NULL,
    cost        REAL NOT NULL DEFAULT 0,
    model_turns INTEGER NOT NULL DEFAULT 0,
    unknown_requests INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (quarter, source, agent_id, model, project, reported)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE cursors (
    id        TEXT PRIMARY KEY,
    agent_id  TEXT NOT NULL,
    size      INTEGER NOT NULL,
    mtime_ns  INTEGER NOT NULL,
    offset    INTEGER NOT NULL,
    tail      INTEGER,
    state     TEXT,
    seen_at   INTEGER NOT NULL
  ) STRICT;
  CREATE INDEX cursors_by_agent ON cursors (agent_id);
  CREATE INDEX IF NOT EXISTS usage_claude_session ON usage (session_id) WHERE source = 'log' AND key >= 'claude' AND key < 'claudf';
  CREATE INDEX IF NOT EXISTS usage_kettu_session ON usage (session_id) WHERE source = 'kettu';
  CREATE TABLE IF NOT EXISTS totals (
    session_id TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    agent_id   TEXT NOT NULL,
    project    TEXT,
    at         INTEGER NOT NULL,
    until      INTEGER,
    start      INTEGER,
    base       INTEGER NOT NULL,
    models     TEXT NOT NULL,
    PRIMARY KEY (session_id, seq)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE IF NOT EXISTS kin (
    session_id TEXT NOT NULL,
    other      TEXT NOT NULL,
    PRIMARY KEY (session_id, other)
  ) STRICT, WITHOUT ROWID;
  CREATE TABLE IF NOT EXISTS unsettled (
    session_id TEXT PRIMARY KEY,
    agent_id   TEXT NOT NULL
  ) STRICT, WITHOUT ROWID;
";

const UPGRADE_1_SQL: &str = "
  ALTER TABLE usage ADD COLUMN cache_write_1h INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE usage ADD COLUMN turn INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE buckets ADD COLUMN cache_write_1h INTEGER NOT NULL DEFAULT 0;
  ALTER TABLE buckets ADD COLUMN turns INTEGER NOT NULL DEFAULT 0;
  DELETE FROM usage WHERE source = 'log' AND agent_id = 'claude-code';
  DELETE FROM buckets WHERE source = 'log' AND agent_id = 'claude-code';
  DELETE FROM cursors WHERE agent_id = 'claude-code';
  UPDATE usage SET turn = 1 WHERE key IN (
    SELECT MIN(key) FROM usage WHERE source = 'kettu'
    GROUP BY substr(key, 1, length(key) - length(model))
  );
  DELETE FROM buckets WHERE source = 'kettu';
  INSERT INTO buckets (quarter, source, agent_id, model, project, rows, input, output, reasoning,
    cache_read, cache_write, cache_write_1h, turns)
  SELECT CAST(at / 900000 AS INTEGER), source, agent_id, model, COALESCE(project, ''),
    COUNT(*), SUM(input), SUM(output), COALESCE(SUM(reasoning), 0), SUM(cache_read),
    SUM(cache_write), SUM(cache_write_1h), SUM(turn)
  FROM usage WHERE source = 'kettu'
  GROUP BY CAST(at / 900000 AS INTEGER), source, agent_id, model, COALESCE(project, '');
";

const UPGRADE_2_SQL: &str = "
  UPDATE usage SET input = input - cache_read - cache_write
  WHERE source = 'kettu'
    AND substr(agent_id, 1, instr(agent_id || '~', '~') - 1)
      IN ('pi', 'deepseek', 'cline', 'gemini', 'mistral-vibe', 'qoder', 'qoder-cn')
    AND cache_read + cache_write > 0 AND input >= cache_read + cache_write;
  DELETE FROM buckets WHERE source = 'kettu';
  INSERT INTO buckets (quarter, source, agent_id, model, project, rows, input, output, reasoning,
    cache_read, cache_write, cache_write_1h, turns)
  SELECT CAST(at / 900000 AS INTEGER), source, agent_id, model, COALESCE(project, ''),
    COUNT(*), SUM(input), SUM(output), COALESCE(SUM(reasoning), 0), SUM(cache_read),
    SUM(cache_write), SUM(cache_write_1h), SUM(turn)
  FROM usage WHERE source = 'kettu'
  GROUP BY CAST(at / 900000 AS INTEGER), source, agent_id, model, COALESCE(project, '');
";

const UPGRADE_3_SQL: &str = "
  ALTER TABLE usage ADD COLUMN cost REAL;
  CREATE TABLE buckets_v4 (
    quarter     INTEGER NOT NULL,
    source      TEXT NOT NULL,
    agent_id    TEXT NOT NULL,
    model       TEXT NOT NULL,
    project     TEXT NOT NULL,
    reported    INTEGER NOT NULL DEFAULT 0,
    rows        INTEGER NOT NULL,
    input       INTEGER NOT NULL,
    output      INTEGER NOT NULL,
    reasoning   INTEGER NOT NULL,
    cache_read  INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    turns       INTEGER NOT NULL,
    cost        REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (quarter, source, agent_id, model, project, reported)
  ) STRICT, WITHOUT ROWID;
  INSERT INTO buckets_v4 (quarter, source, agent_id, model, project, reported, rows, input, output,
    reasoning, cache_read, cache_write, cache_write_1h, turns, cost)
  SELECT quarter, source, agent_id, model, project, 0, rows, input, output,
    reasoning, cache_read, cache_write, cache_write_1h, turns, 0
  FROM buckets;
  DROP TABLE buckets;
  ALTER TABLE buckets_v4 RENAME TO buckets;
";

const REBUILD_AGENT_LOG_BUCKETS_SQL: &str = "
  INSERT INTO buckets (quarter, source, agent_id, model, project, reported, rows, input,
    output, reasoning, cache_read, cache_write, cache_write_1h, turns, cost)
  SELECT
    CASE WHEN at >= 0 THEN CAST(at / 900000 AS INTEGER)
         ELSE CAST((at - 899999) / 900000 AS INTEGER) END,
    source,
    agent_id,
    model,
    COALESCE(project, ''),
    CASE WHEN cost IS NULL THEN 0 ELSE 1 END,
    COUNT(*),
    SUM(input),
    SUM(output),
    COALESCE(SUM(reasoning), 0),
    SUM(cache_read),
    SUM(cache_write),
    SUM(cache_write_1h),
    SUM(turn),
    COALESCE(SUM(cost), 0)
  FROM usage
  WHERE source = 'log' AND agent_id = ?
  GROUP BY
    CASE WHEN at >= 0 THEN CAST(at / 900000 AS INTEGER)
         ELSE CAST((at - 899999) / 900000 AS INTEGER) END,
    source,
    agent_id,
    model,
    COALESCE(project, ''),
    CASE WHEN cost IS NULL THEN 0 ELSE 1 END
";

const UPGRADE_8_SQL: &str = "
  DROP TABLE IF EXISTS gateway_requests;
  DELETE FROM cursors WHERE agent_id = 'gateway' OR id LIKE 'gateway:%';
  CREATE TABLE usage_v8 (
    key         TEXT PRIMARY KEY,
    source      TEXT NOT NULL,
    agent_id    TEXT NOT NULL,
    session_id  TEXT,
    project     TEXT,
    model       TEXT NOT NULL,
    at          INTEGER NOT NULL,
    input       INTEGER NOT NULL,
    output      INTEGER NOT NULL,
    reasoning   INTEGER,
    cache_read  INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    turn        INTEGER NOT NULL,
    cost        REAL
  ) STRICT, WITHOUT ROWID;
  INSERT INTO usage_v8 (key, source, agent_id, session_id, project, model, at, input, output,
    reasoning, cache_read, cache_write, cache_write_1h, turn, cost)
  SELECT key, source, agent_id, session_id, project, model, at, input, output,
    reasoning, cache_read, cache_write, cache_write_1h, turn, cost
  FROM usage
  WHERE source IN ('kettu', 'log');
  DROP TABLE usage;
  ALTER TABLE usage_v8 RENAME TO usage;
  CREATE INDEX usage_by_agent ON usage (source, agent_id);
  CREATE TABLE buckets_v8 (
    quarter     INTEGER NOT NULL,
    source      TEXT NOT NULL,
    agent_id    TEXT NOT NULL,
    model       TEXT NOT NULL,
    project     TEXT NOT NULL,
    reported    INTEGER NOT NULL DEFAULT 0,
    rows        INTEGER NOT NULL,
    input       INTEGER NOT NULL,
    output      INTEGER NOT NULL,
    reasoning   INTEGER NOT NULL,
    cache_read  INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    turns       INTEGER NOT NULL,
    cost        REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (quarter, source, agent_id, model, project, reported)
  ) STRICT, WITHOUT ROWID;
  INSERT INTO buckets_v8 (quarter, source, agent_id, model, project, reported, rows, input,
    output, reasoning, cache_read, cache_write, cache_write_1h, turns, cost)
  SELECT
    CASE WHEN at >= 0 THEN CAST(at / 900000 AS INTEGER)
         ELSE CAST((at - 899999) / 900000 AS INTEGER) END,
    source,
    agent_id,
    model,
    COALESCE(project, ''),
    CASE WHEN cost IS NULL THEN 0 ELSE 1 END,
    COUNT(*),
    SUM(input),
    SUM(output),
    COALESCE(SUM(reasoning), 0),
    SUM(cache_read),
    SUM(cache_write),
    SUM(cache_write_1h),
    SUM(turn),
    COALESCE(SUM(cost), 0)
  FROM usage
  GROUP BY
    CASE WHEN at >= 0 THEN CAST(at / 900000 AS INTEGER)
         ELSE CAST((at - 899999) / 900000 AS INTEGER) END,
    source,
    agent_id,
    model,
    COALESCE(project, ''),
    CASE WHEN cost IS NULL THEN 0 ELSE 1 END;
  DROP TABLE buckets;
  ALTER TABLE buckets_v8 RENAME TO buckets;
";

const PRICE_JOIN_SQL: &str = "
  LEFT JOIN temp.prices AS p ON p.model = b.model
  LEFT JOIN temp.prices AS pd ON p.model IS NULL
    AND pd.model = CASE
      WHEN b.model GLOB '*-[0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9]'
      THEN substr(b.model, 1, length(b.model) - 9)
    END
";

const SUMS_SQL: &str = "
  SUM(b.rows) AS requests,
  SUM(b.turns) AS turns,
  SUM(b.input) AS input,
  SUM(b.output) AS output,
  SUM(b.reasoning) AS reasoning,
  SUM(b.cache_read) AS cache_read,
  SUM(b.cache_write) AS cache_write,
  SUM(CASE WHEN b.reported = 1 THEN b.cost
    WHEN COALESCE(p.model, pd.model) IS NOT NULL AND b.rows > 0 THEN
      b.input * COALESCE(p.input, pd.input)
      + (b.output + b.reasoning) * COALESCE(p.output, pd.output)
      + b.cache_read * COALESCE(p.cache_read, pd.cache_read)
      + (b.cache_write - b.cache_write_1h) * COALESCE(p.cache_write, pd.cache_write)
      + b.cache_write_1h * COALESCE(p.cache_write_1h, pd.cache_write_1h, COALESCE(p.cache_write, pd.cache_write))
    ELSE NULL END) AS cost,
  SUM(CASE WHEN b.reported = 1 OR COALESCE(p.model, pd.model) IS NOT NULL THEN 0
    ELSE b.input + b.output + b.reasoning + b.cache_read + b.cache_write END) AS unpriced_tokens,
  SUM(CASE WHEN COALESCE(p.model, pd.model) IS NOT NULL
    THEN b.cache_read * (COALESCE(p.input, pd.input) - COALESCE(p.cache_read, pd.cache_read))
    ELSE 0 END) AS cache_saved,
  SUM(b.model_turns) AS model_turns,
  SUM(b.unknown_requests) AS unknown_requests
";

const FILTER_WHERE_SQL: &str = "
  WHERE b.quarter >= ? AND b.quarter < ?
    AND (? IS NULL OR b.model IN (SELECT value FROM json_each(?)))
    AND (? IS NULL OR b.project IN (SELECT value FROM json_each(?)))
";

const CLOCK_HOUR_SQL: &str = "((((b.quarter + CAST(? AS INTEGER)) % 96) + 96) % 96) / 4";

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

fn quarter_of(at_ms: f64) -> i64 {
    (at_ms / (QUARTER_MS as f64)).floor() as i64
}

fn sanitize_row_cost(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v >= 0.0)
}

fn is_corrupt_sqlite(err: &rusqlite::Error) -> bool {
    match err {
        rusqlite::Error::SqliteFailure(ffi_err, _) => {
            let primary = ffi_err.extended_code & 0xff;
            primary == SQLITE_CORRUPT || primary == SQLITE_NOTADB
        }
        _ => false,
    }
}

fn sqlite_error_reason(err: &rusqlite::Error) -> String {
    match err {
        rusqlite::Error::SqliteFailure(ffi_err, _) => ffi_err.to_string(),
        rusqlite::Error::SqlInputError { error, .. } => error.to_string(),
        _ => "SQLite operation failed".to_string(),
    }
}

/// Formats epoch milliseconds into `YYYY-MM-DDTHH-MM-SS-fffZ` matching
/// `new Date(now).toISOString().replace(/[:.]/g, '-')`.
fn format_corrupt_stamp(now_ms: i64) -> String {
    let secs = now_ms.div_euclid(1000);
    let ms = now_ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400);
    let hour = sec_of_day / 3600;
    let minute = (sec_of_day % 3600) / 60;
    let second = sec_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}T{hour:02}-{minute:02}-{second:02}-{ms:03}Z")
}

fn has_table(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?")?;
    let mut rows = stmt.query(params![name])?;
    Ok(rows.next()?.is_some())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if let Ok(name) = row.get::<_, String>(1)
            && name == column
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn pragma_i64(conn: &Connection, pragma: &str) -> rusqlite::Result<i64> {
    conn.query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0))
}

fn read_f64(row: &rusqlite::Row<'_>, idx: usize) -> f64 {
    match row.get_ref(idx) {
        Ok(ValueRef::Integer(i)) => i as f64,
        Ok(ValueRef::Real(f)) => f,
        _ => 0.0,
    }
}

fn read_opt_f64(row: &rusqlite::Row<'_>, idx: usize) -> Option<f64> {
    match row.get_ref(idx) {
        Ok(ValueRef::Integer(i)) => Some(i as f64),
        Ok(ValueRef::Real(f)) => Some(f),
        _ => None,
    }
}

fn read_str(row: &rusqlite::Row<'_>, idx: usize) -> String {
    match row.get_ref(idx) {
        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => String::new(),
    }
}

fn read_opt_str(row: &rusqlite::Row<'_>, idx: usize) -> Option<String> {
    match row.get_ref(idx) {
        Ok(ValueRef::Text(b)) => Some(String::from_utf8_lossy(b).into_owned()),
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct Parts {
    requests: f64,
    unknown_requests: f64,
    turns: f64,
    input: f64,
    output: f64,
    reasoning: f64,
    cache_read: f64,
    cache_write: f64,
    cost: Option<f64>,
    unpriced_tokens: f64,
    cache_saved: f64,
}

impl Parts {
    fn from_row(row: &rusqlite::Row<'_>, offset: usize, by_model: bool) -> Self {
        Self {
            requests: read_f64(row, offset),
            unknown_requests: read_f64(row, offset + 11),
            turns: read_f64(row, offset + if by_model { 10 } else { 1 }),
            input: read_f64(row, offset + 2),
            output: read_f64(row, offset + 3),
            reasoning: read_f64(row, offset + 4),
            cache_read: read_f64(row, offset + 5),
            cache_write: read_f64(row, offset + 6),
            cost: read_opt_f64(row, offset + 7),
            unpriced_tokens: read_f64(row, offset + 8),
            cache_saved: read_f64(row, offset + 9),
        }
    }

    fn add(&mut self, other: &Parts) {
        self.requests += other.requests;
        self.unknown_requests += other.unknown_requests;
        self.turns += other.turns;
        self.input += other.input;
        self.output += other.output;
        self.reasoning += other.reasoning;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.unpriced_tokens += other.unpriced_tokens;
        self.cache_saved += other.cache_saved;
        if let Some(c) = other.cost {
            self.cost = Some(self.cost.unwrap_or(0.0) + c);
        }
    }
}

#[derive(Debug, Clone)]
struct StoredUsageRow {
    key: String,
    source: String,
    agent_id: String,
    session_id: Option<String>,
    project: Option<String>,
    model: String,
    at: i64,
    input: i64,
    output: i64,
    reasoning: Option<i64>,
    cache_read: i64,
    cache_write: i64,
    cache_write_1h: i64,
    turn: i64,
    model_turn: i64,
    usage_unknown: bool,
    cost: Option<f64>,
}

const SELECT_USAGE_COLS: &str = "key, source, agent_id, session_id, project, model, at, input, \
    output, reasoning, cache_read, cache_write, cache_write_1h, turn, cost, model_turn, usage_unknown";

impl StoredUsageRow {
    fn from_row(r: &rusqlite::Row<'_>) -> Self {
        Self {
            key: read_str(r, 0),
            source: read_str(r, 1),
            agent_id: read_str(r, 2),
            session_id: read_opt_str(r, 3),
            project: read_opt_str(r, 4),
            model: read_str(r, 5),
            at: r.get::<_, i64>(6).unwrap_or(0),
            input: r.get::<_, i64>(7).unwrap_or(0),
            output: r.get::<_, i64>(8).unwrap_or(0),
            reasoning: r.get::<_, Option<i64>>(9).unwrap_or(None),
            cache_read: r.get::<_, i64>(10).unwrap_or(0),
            cache_write: r.get::<_, i64>(11).unwrap_or(0),
            cache_write_1h: r.get::<_, i64>(12).unwrap_or(0),
            turn: r.get::<_, i64>(13).unwrap_or(0),
            cost: read_opt_f64(r, 14),
            model_turn: r.get::<_, i64>(15).unwrap_or(0),
            usage_unknown: r.get::<_, bool>(16).unwrap_or(false),
        }
    }
}

fn is_hidden_key(key: &str) -> bool {
    let Some(rest) = key.strip_prefix("ob:") else {
        return false;
    };
    rest.contains(":suggest-") || rest.contains(":side-") || rest.contains(":task-")
}

fn leaves_no_log(agent_id: &str) -> bool {
    matches!(harness_of(agent_id), "claude-code" | "codex")
}

fn stored_names(known_models: &HashSet<String>, model: &str) -> Vec<String> {
    let canonical = canonical_model(model);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for name in [model.to_string(), canonical.clone()] {
        if seen.insert(name.clone()) {
            out.push(name);
        }
    }
    for name in known_models {
        if canonical_model(name) == canonical && seen.insert(name.clone()) {
            out.push(name.clone());
        }
    }
    out
}

#[derive(Debug, Clone, Copy, Default)]
struct GapParts {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    cache_write_1h: i64,
}

impl GapParts {
    fn get(&self, idx: usize) -> i64 {
        match idx {
            0 => self.input,
            1 => self.output,
            2 => self.cache_read,
            3 => self.cache_write,
            _ => self.cache_write_1h,
        }
    }

    fn set(&mut self, idx: usize, val: i64) {
        match idx {
            0 => self.input = val,
            1 => self.output = val,
            2 => self.cache_read = val,
            3 => self.cache_write = val,
            _ => self.cache_write_1h = val,
        }
    }

    fn add(&mut self, other: &GapParts) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.cache_write_1h += other.cache_write_1h;
    }

    fn is_zero(&self) -> bool {
        self.input == 0
            && self.output == 0
            && self.cache_read == 0
            && self.cache_write == 0
            && self.cache_write_1h == 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredModelTotal {
    model: String,
    input: i64,
    output: i64,
    #[serde(rename = "cacheRead")]
    cache_read: i64,
    #[serde(rename = "cacheWrite")]
    cache_write: i64,
    #[serde(rename = "cacheWrite1h")]
    cache_write_1h: i64,
}

impl StoredModelTotal {
    fn parts(&self) -> GapParts {
        GapParts {
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
            cache_write_1h: self.cache_write_1h,
        }
    }
}

struct StoredRunningTotal {
    seq: i64,
    at: i64,
    until: Option<i64>,
    start: Option<i64>,
    base: bool,
    models: Vec<StoredModelTotal>,
}

fn sum_by_model(rows: &[(String, GapParts)]) -> Vec<(String, GapParts)> {
    let mut out: Vec<(String, GapParts)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for (model, parts) in rows {
        if let Some(&idx) = index.get(model) {
            out[idx].1.add(parts);
        } else {
            let idx = out.len();
            index.insert(model.clone(), idx);
            out.push((model.clone(), *parts));
        }
    }
    out
}

fn beyond_gaps(
    total: &[(String, GapParts)],
    known: &[(String, GapParts)],
) -> Vec<(String, GapParts)> {
    let wanted = sum_by_model(total);
    let have_vec = sum_by_model(known);
    let have: HashMap<&str, GapParts> = have_vec.iter().map(|(m, p)| (m.as_str(), *p)).collect();

    let mut result: Vec<(String, GapParts)> = Vec::new();
    let mut result_idx: HashMap<String, usize> = HashMap::new();

    for part_idx in 0..5 {
        let mut left: i64 = wanted.iter().map(|(_, p)| p.get(part_idx)).sum();
        let have_sum: i64 = have_vec.iter().map(|(_, p)| p.get(part_idx)).sum();
        left -= have_sum;
        if left <= 0 {
            continue;
        }
        let more: Vec<(&str, i64)> = wanted
            .iter()
            .filter_map(|(model, sum)| {
                let over = sum.get(part_idx)
                    - have
                        .get(model.as_str())
                        .map(|p| p.get(part_idx))
                        .unwrap_or(0);
                (over > 0).then_some((model.as_str(), over))
            })
            .collect();
        let mut over: i64 = more.iter().map(|(_, o)| *o).sum();
        for (model, item_over) in more {
            // JS Math.round(x) for non-negative x is floor(x + 0.5).
            let share = (((left as f64) * (item_over as f64)) / (over as f64) + 0.5).floor() as i64;
            left -= share;
            over -= item_over;
            if share == 0 {
                continue;
            }
            let idx = if let Some(&idx) = result_idx.get(model) {
                idx
            } else {
                let idx = result.len();
                result_idx.insert(model.to_string(), idx);
                result.push((model.to_string(), GapParts::default()));
                idx
            };
            result[idx].1.set(part_idx, share);
        }
    }

    for (_, parts) in &mut result {
        parts.cache_write_1h = parts.cache_write_1h.min(parts.cache_write);
    }
    result
}

fn since_totals(
    now: &[StoredModelTotal],
    before: &[StoredModelTotal],
) -> Option<Vec<(String, GapParts)>> {
    let before_pairs: Vec<(String, GapParts)> = before
        .iter()
        .map(|m| (m.model.clone(), m.parts()))
        .collect();
    let mut sums: HashMap<String, GapParts> = sum_by_model(&before_pairs).into_iter().collect();
    let now_pairs: Vec<(String, GapParts)> =
        now.iter().map(|m| (m.model.clone(), m.parts())).collect();
    let mut result = Vec::new();
    for (model, mut parts) in sum_by_model(&now_pairs) {
        if let Some(old) = sums.remove(&model) {
            parts.input -= old.input;
            parts.output -= old.output;
            parts.cache_read -= old.cache_read;
            parts.cache_write -= old.cache_write;
            parts.cache_write_1h -= old.cache_write_1h;
        }
        if (0..5).any(|i| parts.get(i) < 0) {
            return None;
        }
        result.push((model, parts));
    }
    if !sums.is_empty() {
        return None;
    }
    Some(result)
}

fn gap_rows_of(
    parts: Vec<(String, GapParts)>,
    key_prefix: &str,
    agent_id: &str,
    session_id: &str,
    project: Option<&str>,
    at: i64,
) -> Vec<StoredUsageRow> {
    parts
        .into_iter()
        .map(|(model, p)| StoredUsageRow {
            key: format!("{key_prefix}:{model}"),
            source: "log".to_string(),
            agent_id: agent_id.to_string(),
            session_id: Some(session_id.to_string()),
            project: project.map(str::to_string),
            model,
            at,
            input: p.input,
            output: p.output,
            reasoning: None,
            cache_read: p.cache_read,
            cache_write: p.cache_write,
            cache_write_1h: p.cache_write_1h,
            turn: 0,
            model_turn: 0,
            usage_unknown: false,
            cost: None,
        })
        .collect()
}

fn compute_session_gaps(
    session_id: &str,
    messages: &[StoredUsageRow],
    turns: &[StoredUsageRow],
    session_agent_id: &str,
    session_project: Option<&str>,
    totals: &[StoredRunningTotal],
    shared: bool,
) -> Vec<StoredUsageRow> {
    let msg_agent = messages.first().map(|r| r.agent_id.as_str());
    let mut gaps: Vec<StoredUsageRow> = Vec::new();

    let mut turns_by_at: HashMap<i64, Vec<&StoredUsageRow>> = HashMap::new();
    for row in turns {
        turns_by_at.entry(row.at).or_default().push(row);
    }
    let mut sorted_turns: Vec<(i64, Vec<&StoredUsageRow>)> = turns_by_at.into_iter().collect();
    sorted_turns.sort_by_key(|(at, _)| *at);

    let mut from: Option<i64> = None;
    for (at, rows) in sorted_turns {
        let mut has_unknown = false;
        let known: Vec<(String, GapParts)> = messages
            .iter()
            .filter(|r| from.is_none_or(|f| r.at > f) && r.at <= at)
            .map(|r| {
                has_unknown |= r.usage_unknown;
                (
                    r.model.clone(),
                    GapParts {
                        input: r.input,
                        output: r.output,
                        cache_read: r.cache_read,
                        cache_write: r.cache_write,
                        cache_write_1h: r.cache_write_1h,
                    },
                )
            })
            .collect();
        let wanted: Vec<(String, GapParts)> = rows
            .iter()
            .map(|r| {
                (
                    r.model.clone(),
                    GapParts {
                        input: r.input,
                        output: r.output,
                        cache_read: r.cache_read,
                        cache_write: r.cache_write,
                        cache_write_1h: r.cache_write_1h,
                    },
                )
            })
            .collect();
        let first = rows[0];
        let diff = beyond_gaps(&wanted, &known);
        gaps.extend(
            gap_rows_of(
                diff,
                &format!("{GAP_PREFIX}turn:{session_id}:{at}"),
                msg_agent.unwrap_or(&first.agent_id),
                session_id,
                first.project.as_deref(),
                at,
            )
            .into_iter()
            .map(|mut row| {
                row.usage_unknown = unknown::gap(&row, messages, has_unknown);
                row
            }),
        );
        from = Some(at);
    }

    let mut sorted_totals: Vec<&StoredRunningTotal> = totals.iter().collect();
    sorted_totals.sort_by_key(|t| t.seq);
    let mut previous: Option<&StoredRunningTotal> = None;
    for total in sorted_totals {
        let before = previous;
        let used: Option<Vec<(String, GapParts)>> = match before {
            Some(prev) => since_totals(&total.models, &prev.models),
            None => Some(
                total
                    .models
                    .iter()
                    .map(|m| (m.model.clone(), m.parts()))
                    .collect(),
            ),
        };
        if before.is_some()
            && used
                .as_ref()
                .is_some_and(|list| list.iter().all(|(_, p)| p.is_zero()))
        {
            continue;
        }
        previous = Some(total);
        let Some(used) = used else {
            continue;
        };
        if total.base || (before.is_none() && shared) {
            continue;
        }
        let in_span = |at: i64| -> bool {
            let after_start = match before {
                Some(prev) => match prev.until {
                    Some(u) => at >= u,
                    None => false,
                },
                None => match total.start {
                    Some(s) => at >= s,
                    None => true,
                },
            };
            let before_end = match total.until {
                Some(u) => at < u,
                None => true,
            };
            after_start && before_end
        };
        let mut has_unknown = false;
        let known: Vec<(String, GapParts)> = messages
            .iter()
            .chain(gaps.iter())
            .filter(|r| in_span(r.at))
            .map(|r| {
                has_unknown |= r.usage_unknown;
                (
                    r.model.clone(),
                    GapParts {
                        input: r.input,
                        output: r.output,
                        cache_read: r.cache_read,
                        cache_write: r.cache_write,
                        cache_write_1h: r.cache_write_1h,
                    },
                )
            })
            .collect();
        let diff = beyond_gaps(&used, &known);
        gaps.extend(
            gap_rows_of(
                diff,
                &format!("{GAP_PREFIX}total:{session_id}:{}", total.seq),
                session_agent_id,
                session_id,
                session_project,
                total.at,
            )
            .into_iter()
            .map(|mut row| {
                row.usage_unknown = unknown::gap(&row, messages, has_unknown);
                row
            }),
        );
    }

    gaps
}

fn same_usage(a: &StoredUsageRow, b: &StoredUsageRow) -> bool {
    a.at == b.at
        && a.agent_id == b.agent_id
        && a.project == b.project
        && a.input == b.input
        && a.output == b.output
        && a.cache_read == b.cache_read
        && a.cache_write == b.cache_write
        && a.cache_write_1h == b.cache_write_1h
        && a.usage_unknown == b.usage_unknown
}

fn checkpoint_mode(conn: &Connection, mode: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA wal_checkpoint({mode})"))?;
    let mut rows = stmt.query([])?;
    let Some(row) = rows.next()? else {
        return Ok(false);
    };
    let busy = row.get::<_, i64>(0).unwrap_or(1);
    let log = row.get::<_, i64>(1).unwrap_or(0);
    let checkpointed = row.get::<_, i64>(2).unwrap_or(0);
    Ok(busy == 0 && checkpointed >= log)
}

fn with_busy_timeout<T, F>(conn: &Connection, ms: i64, run: F) -> rusqlite::Result<T>
where
    F: FnOnce() -> rusqlite::Result<T>,
{
    let before = pragma_i64(conn, "busy_timeout")?;
    conn.execute_batch(&format!("PRAGMA busy_timeout = {ms}"))?;
    let result = run();
    let _ = conn.execute_batch(&format!("PRAGMA busy_timeout = {before}"));
    result
}

fn create_price_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS prices (
          model TEXT PRIMARY KEY,
          input REAL NOT NULL,
          output REAL NOT NULL,
          cache_read REAL NOT NULL,
          cache_write REAL NOT NULL,
          cache_write_1h REAL
        )",
    )
}

// Sidebar reads never write usage or query other dates. Only resolve models in their range.
fn fill_range_prices(conn: &Connection, from: f64, to: f64) -> rusqlite::Result<()> {
    create_price_table(conn)?;
    let mut stmt =
        conn.prepare("SELECT DISTINCT model FROM buckets WHERE quarter >= ? AND quarter < ?")?;
    let models = stmt.query_map(params![quarter_of(from), quarter_of(to)], |row| {
        row.get::<_, String>(0)
    })?;
    let mut known = HashSet::new();
    for model in models {
        NativeUsageDb::ensure_model_price(conn, &mut known, &model?)?;
    }
    Ok(())
}

fn fill_prices(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    create_price_table(conn)?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| -> rusqlite::Result<HashSet<String>> {
        let mut known = HashSet::new();
        {
            let mut insert = conn.prepare(
                "INSERT OR REPLACE INTO temp.prices \
                 (model, input, output, cache_read, cache_write, cache_write_1h) \
                 VALUES (?, ?, ?, ?, ?, ?)",
            )?;
            for (model, price) in &price_catalog().models {
                known.insert(model.clone());
                insert.execute(params![
                    model,
                    price.input,
                    price.output,
                    price.cache_read,
                    price.cache_write,
                    price.cache_write_1h,
                ])?;
            }
            let mut distinct_stmt = conn.prepare("SELECT DISTINCT model FROM buckets")?;
            let mut rows = distinct_stmt.query([])?;
            let mut stored_models = Vec::new();
            while let Some(row) = rows.next()? {
                let model = read_str(row, 0);
                if !model.is_empty() && !known.contains(&model) {
                    stored_models.push(model);
                }
            }
            for model in stored_models {
                known.insert(model.clone());
                if let Some(resolved) = price_for(&model) {
                    insert.execute(params![
                        model,
                        resolved.input,
                        resolved.output,
                        resolved.cache_read,
                        resolved.cache_write,
                        resolved.cache_write_1h,
                    ])?;
                }
            }
        }
        Ok(known)
    })();
    match result {
        Ok(known) => {
            conn.execute_batch("COMMIT")?;
            Ok(known)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

fn upgrade_to_v5(conn: &Connection) -> rusqlite::Result<()> {
    let mut placeholder_rows: Vec<(String, String, String, String, i64)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT key, agent_id, COALESCE(session_id, ''), model, at \
             FROM usage \
             WHERE source = 'log' AND LOWER(model) LIKE 'model_placeholder_%'",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            placeholder_rows.push((
                read_str(row, 0),
                read_str(row, 1),
                read_str(row, 2),
                read_str(row, 3),
                row.get::<_, i64>(4).unwrap_or(0),
            ));
        }
    }

    let mut update_model = conn.prepare("UPDATE usage SET model = ? WHERE key = ?")?;
    let mut affected_agents: HashSet<String> = HashSet::new();
    let mut pending_neighbor: Vec<(String, String, String, i64)> = Vec::new();

    for (key, agent_id, session_id, raw_model, at) in placeholder_rows {
        if key.is_empty() || agent_id.is_empty() || !is_agy_placeholder_model(&raw_model) {
            continue;
        }
        if let Some(resolved) = resolve_static_agy_placeholder(&raw_model)
            && !is_agy_placeholder_model(resolved)
        {
            let normalized = normalize_model(Some(resolved));
            if !normalized.is_empty() && !is_agy_placeholder_model(&normalized) {
                update_model.execute(params![normalized, key])?;
                affected_agents.insert(agent_id);
                continue;
            }
        }
        if !session_id.is_empty() {
            pending_neighbor.push((key, agent_id, session_id, at));
        }
    }

    if !pending_neighbor.is_empty() {
        let mut prev_stmt = conn.prepare(
            "SELECT model FROM usage \
             WHERE source = 'log' AND agent_id = ? AND session_id = ? \
               AND model != '' AND LOWER(model) NOT LIKE 'model_placeholder_%' \
               AND at <= ? \
             ORDER BY at DESC, key DESC \
             LIMIT 1",
        )?;
        let mut next_stmt = conn.prepare(
            "SELECT model FROM usage \
             WHERE source = 'log' AND agent_id = ? AND session_id = ? \
               AND model != '' AND LOWER(model) NOT LIKE 'model_placeholder_%' \
               AND at > ? \
             ORDER BY at ASC, key ASC \
             LIMIT 1",
        )?;
        for (key, agent_id, session_id, at) in pending_neighbor {
            let matched = prev_stmt
                .query_row(params![&agent_id, &session_id, at], |r| {
                    r.get::<_, String>(0)
                })
                .ok()
                .or_else(|| {
                    next_stmt
                        .query_row(params![&agent_id, &session_id, at], |r| {
                            r.get::<_, String>(0)
                        })
                        .ok()
                });
            if let Some(model) = matched
                && !model.is_empty()
                && !is_agy_placeholder_model(&model)
            {
                update_model.execute(params![model, key])?;
                affected_agents.insert(agent_id);
            }
        }
    }

    if !affected_agents.is_empty() {
        let mut del_stmt =
            conn.prepare("DELETE FROM buckets WHERE source = 'log' AND agent_id = ?")?;
        let mut rebuild_stmt = conn.prepare(REBUILD_AGENT_LOG_BUCKETS_SQL)?;
        for agent_id in affected_agents {
            del_stmt.execute(params![&agent_id])?;
            rebuild_stmt.execute(params![&agent_id])?;
        }
    }

    conn.execute_batch(
        "DELETE FROM cursors WHERE agent_id = 'antigravity' OR agent_id LIKE 'antigravity~%'",
    )?;
    Ok(())
}

fn upgrade_to_v6(conn: &Connection) -> rusqlite::Result<()> {
    let mut misattributed: Vec<(String, String)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT LOWER(k.session_id) AS session_id, MIN(k.agent_id) AS target_agent \
             FROM usage k \
             WHERE k.source = 'kettu' \
               AND k.agent_id LIKE 'antigravity~%' \
               AND k.session_id IS NOT NULL \
               AND k.session_id != '' \
               AND EXISTS ( \
                 SELECT 1 FROM usage l \
                 WHERE l.source = 'log' AND l.agent_id = 'antigravity' \
                   AND LOWER(l.session_id) = LOWER(k.session_id) \
               ) \
             GROUP BY LOWER(k.session_id) \
             HAVING COUNT(DISTINCT k.agent_id) = 1",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let sid = read_str(row, 0);
            let target = read_str(row, 1);
            if !sid.is_empty() && !target.is_empty() {
                misattributed.push((sid, target));
            }
        }
    }

    let mut affected_agents: HashSet<String> = HashSet::new();
    if !misattributed.is_empty() {
        let mut move_stmt = conn.prepare(
            "UPDATE usage SET agent_id = ? \
             WHERE source = 'log' AND agent_id = 'antigravity' AND LOWER(session_id) = ?",
        )?;
        for (sid, target) in misattributed {
            move_stmt.execute(params![&target, &sid])?;
            affected_agents.insert("antigravity".to_string());
            affected_agents.insert(target);
        }
    }

    if !affected_agents.is_empty() {
        let mut del_stmt =
            conn.prepare("DELETE FROM buckets WHERE source = 'log' AND agent_id = ?")?;
        let mut rebuild_stmt = conn.prepare(REBUILD_AGENT_LOG_BUCKETS_SQL)?;
        for agent_id in affected_agents {
            del_stmt.execute(params![&agent_id])?;
            rebuild_stmt.execute(params![&agent_id])?;
        }
    }

    conn.execute_batch(
        "DELETE FROM cursors WHERE agent_id = 'antigravity' OR agent_id LIKE 'antigravity~%'",
    )?;
    Ok(())
}

fn upgrade_to_v8(conn: &Connection) -> rusqlite::Result<()> {
    let needs_cleanup = has_table(conn, "gateway_requests")?
        || has_column(conn, "usage", "provider")?
        || has_column(conn, "usage", "response_id")?
        || has_column(conn, "usage", "matched_gateway")?
        || has_column(conn, "buckets", "provider")?;
    if !needs_cleanup {
        return Ok(());
    }
    conn.execute_batch(UPGRADE_8_SQL)
}

fn upgrade_to_v9(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(GAP_SCHEMA_SQL)?;
    conn.execute_batch(
        "DELETE FROM cursors WHERE agent_id = 'claude-code' OR agent_id LIKE 'claude-code~%';
         INSERT OR IGNORE INTO unsettled (session_id, agent_id)
           SELECT session_id, MIN(agent_id) FROM usage
           WHERE source = 'kettu' AND session_id IS NOT NULL
             AND (agent_id = 'claude-code' OR agent_id LIKE 'claude-code~%')
           GROUP BY session_id;",
    )
}

// A recorded turn shares a key prefix across models. Keep old bucket totals when the
// originating rows were pruned or their keys no longer identify the turn.
fn upgrade_to_v10(conn: &Connection) -> rusqlite::Result<()> {
    if !has_column(conn, "usage", "model_turn")? {
        conn.execute_batch("ALTER TABLE usage ADD COLUMN model_turn INTEGER NOT NULL DEFAULT 0")?;
    }
    if !has_column(conn, "buckets", "model_turns")? {
        conn.execute_batch(
            "ALTER TABLE buckets ADD COLUMN model_turns INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    conn.execute_batch(
        "UPDATE usage SET model_turn = turn WHERE turn <> 0;
         UPDATE buckets SET model_turns = turns WHERE turns <> 0;",
    )?;
    let mut recorded = conn.prepare(
        "WITH recorded AS (
           SELECT *, substr(key, 1, length(key) - length(model)) AS turn_key FROM usage
           WHERE source = 'kettu' AND key GLOB 'ob:*'
             AND substr(key, length(key) - length(model)) = ':' || model
         )
         SELECT key, turn_key, model, agent_id, COALESCE(project, ''), at, cost IS NOT NULL
         FROM recorded
         WHERE turn_key IN (
           SELECT turn_key FROM recorded GROUP BY turn_key HAVING COUNT(*) > 1 AND SUM(turn) = 1
         )
         ORDER BY turn_key, turn DESC, key",
    )?;
    let mut mark = conn.prepare("UPDATE usage SET model_turn = 1 WHERE key = ?")?;
    let mut count = conn.prepare(
        "UPDATE buckets SET model_turns = model_turns + 1
         WHERE quarter = ? AND source = 'kettu' AND agent_id = ? AND model = ? AND project = ?
           AND reported = ?",
    )?;
    let mut rows = recorded.query([])?;
    let mut turn = String::new();
    let mut models = HashSet::new();
    while let Some(row) = rows.next()? {
        let key: String = row.get(1)?;
        if key != turn {
            models.clear();
            turn = key;
        }
        // The first row already counts. Older aliases of its model count only once.
        let model: String = row.get(2)?;
        if models.insert(canonical_model(&model)) && models.len() > 1 {
            mark.execute([row.get::<_, String>(0)?])?;
            count.execute(params![
                quarter_of(row.get::<_, f64>(5)?),
                row.get::<_, String>(3)?,
                model,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(6)?,
            ])?;
        }
    }
    Ok(())
}

fn reclaim_conn(conn: &Connection, pages: i64) -> rusqlite::Result<NativeUsageReclaimResult> {
    let auto_vacuum = pragma_i64(conn, "auto_vacuum")?;
    let before = pragma_i64(conn, "freelist_count")?;
    let after = if auto_vacuum == AUTO_VACUUM_INCREMENTAL && before > 0 {
        let count = pages.max(1);
        // SQLite yields a row for each page reclaimed. Stepping only once
        // leaves the rest of the bounded vacuum slice unprocessed.
        let mut vacuum = conn.prepare(&format!("PRAGMA incremental_vacuum({count})"))?;
        let mut rows = vacuum.query([])?;
        while rows.next()?.is_some() {}
        pragma_i64(conn, "freelist_count")?
    } else {
        before
    };
    Ok(NativeUsageReclaimResult {
        auto_vacuum: auto_vacuum as u32,
        before: before as f64,
        after: after as f64,
    })
}

struct BucketDelta<'a> {
    source: &'a str,
    agent_id: &'a str,
    model: &'a str,
    project: Option<&'a str>,
    at: i64,
    input: i64,
    output: i64,
    reasoning: Option<i64>,
    cache_read: i64,
    cache_write: i64,
    cache_write_1h: i64,
    turn: i64,
    model_turn: i64,
    usage_unknown: bool,
    cost: Option<f64>,
}

impl<'a> From<&'a StoredUsageRow> for BucketDelta<'a> {
    fn from(row: &'a StoredUsageRow) -> Self {
        Self {
            source: &row.source,
            agent_id: &row.agent_id,
            model: &row.model,
            project: row.project.as_deref(),
            at: row.at,
            input: row.input,
            output: row.output,
            reasoning: row.reasoning,
            cache_read: row.cache_read,
            cache_write: row.cache_write,
            cache_write_1h: row.cache_write_1h,
            turn: row.turn,
            model_turn: row.model_turn,
            usage_unknown: row.usage_unknown,
            cost: sanitize_row_cost(row.cost),
        }
    }
}

fn apply_bucket(conn: &Connection, delta: &BucketDelta<'_>, sign: i64) -> rusqlite::Result<()> {
    let quarter = quarter_of(delta.at as f64);
    let proj = delta.project.unwrap_or("");
    let reported = i64::from(delta.cost.is_some() && !delta.usage_unknown);
    let unknown = if delta.usage_unknown { sign } else { 0 };
    let sign = sign - unknown;
    let cost_val = match delta.cost {
        Some(c) if c != 0.0 => (sign as f64) * c,
        _ => 0.0,
    };
    let mut add_stmt = conn.prepare_cached(
        "INSERT INTO buckets (quarter, source, agent_id, model, project, reported, rows, input, output, \
           reasoning, cache_read, cache_write, cache_write_1h, turns, cost, model_turns, unknown_requests) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (quarter, source, agent_id, model, project, reported) DO UPDATE SET \
           rows = rows + excluded.rows, \
           input = input + excluded.input, \
           output = output + excluded.output, \
           reasoning = reasoning + excluded.reasoning, \
           cache_read = cache_read + excluded.cache_read, \
           cache_write = cache_write + excluded.cache_write, \
           cache_write_1h = cache_write_1h + excluded.cache_write_1h, \
           turns = turns + excluded.turns, \
           model_turns = model_turns + excluded.model_turns, \
           unknown_requests = unknown_requests + excluded.unknown_requests, \
           cost = cost + excluded.cost",
    )?;
    add_stmt.execute(params![
        quarter,
        delta.source,
        delta.agent_id,
        delta.model,
        proj,
        reported,
        sign,
        sign * delta.input,
        sign * delta.output,
        sign * delta.reasoning.unwrap_or(0),
        sign * delta.cache_read,
        sign * delta.cache_write,
        sign * delta.cache_write_1h,
        sign * delta.turn,
        cost_val,
        sign * delta.model_turn,
        unknown,
    ])?;
    if sign < 0 || unknown < 0 {
        let mut drop_stmt = conn.prepare_cached(
            "DELETE FROM buckets \
             WHERE quarter = ? AND source = ? AND agent_id = ? AND model = ? AND project = ? AND reported = ? \
               AND rows <= 0 AND unknown_requests <= 0",
        )?;
        drop_stmt.execute(params![
            quarter,
            delta.source,
            delta.agent_id,
            delta.model,
            proj,
            reported
        ])?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// N-API types
// ---------------------------------------------------------------------------

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeDbLogEntry {
    pub level: String,
    pub message: String,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeUsageRowInput {
    pub key: String,
    pub source: String,
    pub agent_id: String,
    pub session_id: Option<String>,
    pub project: Option<String>,
    pub model: String,
    pub at: f64,
    pub input: f64,
    pub output: f64,
    pub reasoning: Option<f64>,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_hour: f64,
    pub turn: u32,
    pub model_turn: Option<u32>,
    pub cost: Option<f64>,
    pub copied: Option<bool>,
    pub usage_unknown: Option<bool>,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeFileCursorInput {
    pub id: String,
    pub agent_id: String,
    pub size: f64,
    pub mtime_ns: String,
    pub offset: f64,
    pub tail: Option<u32>,
    pub state: Option<String>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeFileCursor {
    pub id: String,
    pub agent_id: String,
    pub size: f64,
    pub mtime_ns: String,
    pub offset: f64,
    pub tail: Option<u32>,
    pub state: Option<String>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeClockZone {
    pub from: f64,
    pub offset: f64,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeClockRequest {
    pub from: f64,
    pub to: f64,
    pub zones: Vec<NativeClockZone>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeDbSummaryFilter {
    pub model: Option<String>,
    pub projects: Option<Vec<String>>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeDayUsage {
    pub day: u32,
    pub agent_id: String,
    pub input: f64,
    pub output: f64,
    pub reasoning: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub requests: f64,
    pub unknown_requests: f64,
    pub turns: f64,
    pub cost: Option<f64>,
    pub unpriced_tokens: f64,
    pub cache_saved: f64,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeHourUsage {
    pub hour: u32,
    pub agent_id: String,
    pub input: f64,
    pub output: f64,
    pub reasoning: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub requests: f64,
    pub unknown_requests: f64,
    pub turns: f64,
    pub cost: Option<f64>,
    pub unpriced_tokens: f64,
    pub cache_saved: f64,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeModelUsage {
    pub agent_id: String,
    pub model: String,
    pub input: f64,
    pub output: f64,
    pub reasoning: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub requests: f64,
    pub unknown_requests: f64,
    pub turns: f64,
    pub cost: Option<f64>,
    pub unpriced_tokens: f64,
    pub cache_saved: f64,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeProjectSummaryRow {
    pub agent_id: String,
    pub project: Option<String>,
    pub input: f64,
    pub output: f64,
    pub reasoning: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub requests: f64,
    pub unknown_requests: f64,
    pub turns: f64,
    pub cost: Option<f64>,
    pub unpriced_tokens: f64,
    pub cache_saved: f64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeDbSummary {
    pub days: Vec<NativeDayUsage>,
    pub clock: Vec<NativeHourUsage>,
    pub models: Vec<NativeModelUsage>,
    pub projects: Vec<NativeProjectSummaryRow>,
    pub prices_as_of: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeSourceStats {
    pub agent_id: String,
    pub source: String,
    pub rows: f64,
    pub first: f64,
    pub last: f64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeUsageReclaimResult {
    pub auto_vacuum: u32,
    pub before: f64,
    pub after: f64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeUsagePragmas {
    pub auto_vacuum: u32,
    pub page_count: f64,
    pub freelist_count: f64,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeSummaryRequest {
    pub day_starts: Vec<f64>,
    pub from: f64,
    pub to: f64,
    pub sources: HashMap<String, String>,
    pub clock: Option<NativeClockRequest>,
    pub filter: Option<NativeDbSummaryFilter>,
    pub now_ms: f64,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeBucketQuery {
    pub from: f64,
    pub to: f64,
    pub agent_id: Option<String>,
    pub source: Option<String>,
    pub projects: Option<Vec<String>>,
    pub limit: f64,
    pub now_ms: f64,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeBucketRow {
    pub quarter: f64,
    pub source: String,
    pub agent_id: String,
    pub model: String,
    pub project: String,
    pub requests: f64,
    pub turns: f64,
    pub input: f64,
    pub output: f64,
    pub reasoning: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_hour: f64,
    pub cost: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeBucketPage {
    pub rows: Vec<NativeBucketRow>,
    pub next: Option<f64>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeSettleResult {
    pub changed: u32,
    pub more: bool,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeHarnessCursor {
    pub id: String,
    pub agent_id: String,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeUsageStatsRead {
    pub status: String,
    pub logs: Vec<NativeDbLogEntry>,
    pub rows: Vec<NativeSourceStats>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeUsageTotalsRead {
    pub status: String,
    pub logs: Vec<NativeDbLogEntry>,
    pub rows: Vec<NativeAgentTokenParts>,
}

// ---------------------------------------------------------------------------
// NativeUsageDb
// ---------------------------------------------------------------------------

#[napi]
pub struct NativeUsageDb {
    file: String,
    conn: Option<Connection>,
    known_models: HashSet<String>,
    writes_since_reclaim: usize,
    status: String,
    pending_logs: Vec<NativeDbLogEntry>,
}

/// Quarantine the SQLite file and its sidecars together. Move the main file
/// last so a failed sidecar move cannot leave an empty database in its place.
fn move_damaged_database(file: &str, stamp: &str) -> std::result::Result<String, String> {
    const SUFFIXES: [&str; 4] = ["-wal", "-shm", "-journal", ""];
    let base = format!("{file}.corrupt-{stamp}");
    let target = 'next: {
        for n in 0..=u32::MAX {
            let candidate = if n == 0 {
                base.clone()
            } else {
                format!("{base}-{n}")
            };
            let mut occupied = false;
            for suffix in SUFFIXES {
                match fs::symlink_metadata(format!("{candidate}{suffix}")) {
                    Ok(_) => {
                        occupied = true;
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(format!("could not check backup ({})", os_error_code(&e)));
                    }
                }
            }
            if !occupied {
                break 'next candidate;
            }
        }
        return Err("no free backup name".to_owned());
    };

    let mut moved = Vec::new();
    for suffix in SUFFIXES {
        let source = format!("{file}{suffix}");
        let destination = format!("{target}{suffix}");
        let result = match fs::symlink_metadata(&source) {
            Ok(meta) if meta.is_file() => {
                move_file_new(Path::new(&source), Path::new(&destination))
            }
            Ok(_) => Err(std::io::ErrorKind::InvalidInput.into()),
            Err(e) if !suffix.is_empty() && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            let mut reason = format!("could not move database files ({})", os_error_code(&e));
            for (src, dst) in moved.into_iter().rev() {
                if let Err(e) = move_file_new(Path::new(&dst), Path::new(&src)) {
                    reason.push_str(&format!(", sidecar restore failed ({})", os_error_code(&e)));
                }
            }
            return Err(reason);
        }
        moved.push((source, destination));
    }
    Ok(target)
}

enum UsageAccess {
    Worker,
    Stats,
    Totals { from: f64, to: f64 },
}

impl NativeUsageDb {
    fn open_internal(file: String, now_ms: f64) -> Result<Self> {
        Self::open_for(file, now_ms, UsageAccess::Worker)
    }

    fn open_for(file: String, now_ms: f64, access: UsageAccess) -> Result<Self> {
        let path_ref = Path::new(&file);
        if let Some(parent) = path_ref.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|_| Error::from_reason("Could not create usage database directory"))?;
        }
        let mut store = Self {
            file,
            conn: None,
            known_models: HashSet::new(),
            writes_since_reclaim: 0,
            status: "ok".to_string(),
            pending_logs: Vec::new(),
        };
        if let Err(err) = store.connect(access) {
            if !is_corrupt_sqlite(&err) {
                return Err(Error::from_reason(sqlite_error_reason(&err)));
            }
            let msg = sqlite_error_reason(&err);
            store.recover(&msg, now_ms as i64)?;
        }
        Ok(store)
    }

    fn connect(&mut self, access: UsageAccess) -> rusqlite::Result<()> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&self.file, flags)?;
        let version = pragma_i64(&conn, "user_version")?;
        if version > SCHEMA_VERSION {
            let base = Path::new(&self.file)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("usage.db");
            self.status = "newer".to_string();
            self.pending_logs.push(NativeDbLogEntry {
                level: "warn".to_string(),
                message: format!(
                    "{base} has schema version {version}, newer than this app understands ({SCHEMA_VERSION}); usage is neither read nor written this run"
                ),
            });
            drop(conn);
            return Ok(());
        }
        if version == 0 {
            conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL;")?;
            conn.execute_batch(&format!(
                "BEGIN; {SCHEMA_SQL} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
            ))?;
            if self.status == "ok" {
                self.status = "created".to_string();
            }
        } else if version < SCHEMA_VERSION {
            self.upgrade(&conn, version)?;
            reclaim_conn(&conn, INCREMENTAL_VACUUM_PAGES)?;
        }
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        match access {
            UsageAccess::Worker => self.known_models = fill_prices(&conn)?,
            UsageAccess::Stats => (),
            UsageAccess::Totals { from, to } => fill_range_prices(&conn, from, to)?,
        }
        self.conn = Some(conn);
        Ok(())
    }

    fn upgrade(&self, conn: &Connection, from: i64) -> rusqlite::Result<()> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let res = (|| -> rusqlite::Result<()> {
            if from == 1 {
                conn.execute_batch(UPGRADE_1_SQL)?;
            }
            if from <= 2 {
                conn.execute_batch(UPGRADE_2_SQL)?;
            }
            if from <= 3 && !has_column(conn, "usage", "cost")? {
                conn.execute_batch(UPGRADE_3_SQL)?;
            }
            if from <= 4 {
                upgrade_to_v5(conn)?;
            }
            if from <= 5 {
                upgrade_to_v6(conn)?;
            }
            if from <= 7 {
                upgrade_to_v8(conn)?;
            }
            if from <= 8 {
                upgrade_to_v9(conn)?;
            }
            if from <= 9 {
                upgrade_to_v10(conn)?;
            }
            if from <= 10 {
                unknown::upgrade(conn)?;
            }
            conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
            Ok(())
        })();
        match res {
            Ok(()) => conn.execute_batch("COMMIT"),
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    }

    fn recover(&mut self, error_msg: &str, now_ms: i64) -> Result<()> {
        self.conn = None;
        self.known_models.clear();
        self.status = "unavailable".to_string();
        let src_base = Path::new(&self.file)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("usage.db");
        let damaged = format!("{src_base} is damaged ({error_msg})");
        let result = move_damaged_database(&self.file, &format_corrupt_stamp(now_ms));
        let message = match result {
            Ok(target) => {
                let dst_base = Path::new(&target)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("usage.db.corrupt");
                match self.connect(UsageAccess::Worker) {
                    Ok(()) if self.conn.is_some() => {
                        self.status = "recovered".to_string();
                        format!("{damaged}; it was moved to {dst_base} and usage starts empty")
                    }
                    Ok(()) => {
                        format!("{damaged}; moved to {dst_base} but replacement is unavailable")
                    }
                    Err(err) => format!(
                        "{damaged}; moved to {dst_base} but reopening failed ({})",
                        sqlite_error_reason(&err)
                    ),
                }
            }
            Err(reason) => format!("{damaged}; recovery failed ({reason})"),
        };
        self.pending_logs.push(NativeDbLogEntry {
            level: "error".to_string(),
            message: message.clone(),
        });
        if self.conn.is_none() {
            return Err(Error::from_reason(message));
        }
        Ok(())
    }

    fn handle_err(&mut self, err: rusqlite::Error, now_ms: f64) -> Error {
        let msg = sqlite_error_reason(&err);
        if is_corrupt_sqlite(&err)
            && let Err(recovery_error) = self.recover(&msg, now_ms as i64)
        {
            return recovery_error;
        }
        Error::from_reason(msg)
    }

    fn ensure_model_price(
        conn: &Connection,
        known: &mut HashSet<String>,
        model: &str,
    ) -> rusqlite::Result<()> {
        if model.is_empty() || !known.insert(model.to_string()) {
            return Ok(());
        }
        let Some(resolved) = price_for(model) else {
            return Ok(());
        };
        let mut stmt = conn.prepare_cached(
            "INSERT OR REPLACE INTO temp.prices \
             (model, input, output, cache_read, cache_write, cache_write_1h) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )?;
        stmt.execute(params![
            model,
            resolved.input,
            resolved.output,
            resolved.cache_read,
            resolved.cache_write,
            resolved.cache_write_1h,
        ])?;
        Ok(())
    }
}

#[napi]
pub fn open_usage_db(file: String, now_ms: f64) -> Result<NativeUsageDb> {
    NativeUsageDb::open_internal(file, now_ms)
}

#[napi]
impl NativeUsageDb {
    #[napi(getter)]
    pub fn open(&self) -> bool {
        self.conn.is_some()
    }

    #[napi(getter)]
    pub fn status(&self) -> String {
        self.status.clone()
    }

    #[napi]
    pub fn drain_logs(&mut self) -> Vec<NativeDbLogEntry> {
        std::mem::take(&mut self.pending_logs)
    }

    fn insert_stored_row(
        conn: &Connection,
        known_models: &mut HashSet<String>,
        row: &StoredUsageRow,
    ) -> rusqlite::Result<()> {
        Self::ensure_model_price(conn, known_models, &row.model)?;
        let cost = sanitize_row_cost(row.cost);
        let mut ins = conn.prepare_cached(
            "INSERT INTO usage (key, source, agent_id, session_id, project, model, at, input, output, \
               reasoning, cache_read, cache_write, cache_write_1h, turn, cost, model_turn, usage_unknown) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?;
        ins.execute(params![
            &row.key,
            &row.source,
            &row.agent_id,
            row.session_id.as_deref(),
            row.project.as_deref(),
            &row.model,
            row.at,
            row.input,
            row.output,
            row.reasoning,
            row.cache_read,
            row.cache_write,
            row.cache_write_1h,
            row.turn,
            cost,
            row.model_turn,
            row.usage_unknown,
        ])?;
        apply_bucket(conn, &BucketDelta::from(row), 1)
    }

    fn remove_stored_row(conn: &Connection, row: &StoredUsageRow) -> rusqlite::Result<()> {
        let mut del = conn.prepare_cached("DELETE FROM usage WHERE key = ?")?;
        del.execute(params![&row.key])?;
        apply_bucket(conn, &BucketDelta::from(row), -1)
    }

    fn unsettle_row(
        conn: &Connection,
        agent_id: &str,
        session_id: Option<&str>,
        key: &str,
    ) -> rusqlite::Result<()> {
        let Some(sid) = session_id else {
            return Ok(());
        };
        if harness_of(agent_id) != "claude-code" || is_hidden_key(key) {
            return Ok(());
        }
        let mut stmt = conn.prepare_cached(
            "INSERT OR IGNORE INTO unsettled (session_id, agent_id) VALUES (?, ?)",
        )?;
        stmt.execute(params![sid, agent_id])?;
        Ok(())
    }

    fn place_copy(
        conn: &Connection,
        previous: &StoredUsageRow,
        row: &NativeUsageRowInput,
    ) -> rusqlite::Result<()> {
        if row.source != "log" || harness_of(&row.agent_id) != "claude-code" {
            return Ok(());
        }
        let (Some(row_sid), Some(prev_sid)) =
            (row.session_id.as_deref(), previous.session_id.as_deref())
        else {
            return Ok(());
        };
        if row_sid == prev_sid {
            return Ok(());
        }
        if row.copied == Some(true) {
            let mut mov = conn.prepare_cached("UPDATE usage SET session_id = ? WHERE key = ?")?;
            mov.execute(params![row_sid, &row.key])?;
            let mut drop_kin =
                conn.prepare_cached("DELETE FROM kin WHERE session_id = ? AND other = ?")?;
            drop_kin.execute(params![row_sid, prev_sid])?;
            Self::unsettle_row(conn, &previous.agent_id, Some(prev_sid), &previous.key)?;
        } else {
            let mut add_kin =
                conn.prepare_cached("INSERT OR IGNORE INTO kin (session_id, other) VALUES (?, ?)")?;
            add_kin.execute(params![row_sid, prev_sid])?;
        }
        Self::unsettle_row(conn, &row.agent_id, Some(row_sid), &row.key)
    }

    fn write_totals(conn: &Connection, read: &NativeSessionTotals) -> rusqlite::Result<()> {
        if read.whole {
            let mut drop_stmt = conn.prepare_cached("DELETE FROM totals WHERE session_id = ?")?;
            drop_stmt.execute(params![&read.session_id])?;
        } else if let Some(next_at) = read.next {
            let mut close_stmt = conn.prepare_cached(
                "UPDATE totals SET until = ? WHERE session_id = ? AND until IS NULL",
            )?;
            close_stmt.execute(params![next_at.trunc() as i64, &read.session_id])?;
        }
        let mut put_stmt = conn.prepare_cached(
            "INSERT OR REPLACE INTO totals \
               (session_id, seq, agent_id, project, at, until, start, base, models) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?;
        for total in &read.totals {
            let models: Vec<StoredModelTotal> = total
                .models
                .iter()
                .map(|m| StoredModelTotal {
                    model: m.model.clone(),
                    input: m.input.trunc() as i64,
                    output: m.output.trunc() as i64,
                    cache_read: m.cache_read.trunc() as i64,
                    cache_write: m.cache_write.trunc() as i64,
                    cache_write_1h: m.cache_write_hour.trunc() as i64,
                })
                .collect();
            let models_json = serde_json::to_string(&models).unwrap_or_else(|_| "[]".to_string());
            put_stmt.execute(params![
                &read.session_id,
                total.seq.trunc() as i64,
                &read.agent_id,
                read.project.as_deref(),
                total.at.trunc() as i64,
                total.until.map(|v| v.trunc() as i64),
                total.start.map(|v| v.trunc() as i64),
                if total.base { 1i64 } else { 0i64 },
                models_json,
            ])?;
        }
        let mut unsettle_stmt = conn.prepare_cached(
            "INSERT OR IGNORE INTO unsettled (session_id, agent_id) VALUES (?, ?)",
        )?;
        unsettle_stmt.execute(params![&read.session_id, &read.agent_id])?;
        Ok(())
    }

    fn settle_session(
        conn: &Connection,
        known_models: &mut HashSet<String>,
        session_id: &str,
        agent_id: &str,
    ) -> rusqlite::Result<usize> {
        let mut stored: HashMap<String, StoredUsageRow> = HashMap::new();
        let mut messages: Vec<StoredUsageRow> = Vec::new();
        {
            let sql = format!(
                "SELECT {SELECT_USAGE_COLS} FROM usage \
                 WHERE source = 'log' AND key >= 'claude' AND key < 'claudf' AND session_id = ?"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let mut rows = stmt.query(params![session_id])?;
            while let Some(r) = rows.next()? {
                let row = StoredUsageRow::from_row(r);
                if row.key.starts_with(GAP_PREFIX) {
                    stored.insert(row.key.clone(), row);
                } else {
                    messages.push(row);
                }
            }
        }
        let mut kin_ids: Vec<String> = Vec::new();
        {
            let mut stmt = conn.prepare_cached("SELECT other FROM kin WHERE session_id = ?")?;
            let mut rows = stmt.query(params![session_id])?;
            while let Some(r) = rows.next()? {
                kin_ids.push(read_str(r, 0));
            }
        }
        if !kin_ids.is_empty() {
            let sql = format!(
                "SELECT {SELECT_USAGE_COLS} FROM usage \
                 WHERE source = 'log' AND key >= 'claude' AND key < 'claudf' AND session_id = ?"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            for other in &kin_ids {
                let mut rows = stmt.query(params![other])?;
                while let Some(r) = rows.next()? {
                    let row = StoredUsageRow::from_row(r);
                    if !row.key.starts_with(GAP_PREFIX) {
                        messages.push(row);
                    }
                }
            }
        }
        let mut turns: Vec<StoredUsageRow> = Vec::new();
        {
            let sql = format!(
                "SELECT {SELECT_USAGE_COLS} FROM usage WHERE source = 'kettu' AND session_id = ?"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let mut rows = stmt.query(params![session_id])?;
            while let Some(r) = rows.next()? {
                let row = StoredUsageRow::from_row(r);
                if harness_of(&row.agent_id) == "claude-code" && !is_hidden_key(&row.key) {
                    turns.push(row);
                }
            }
        }
        let mut session_agent = agent_id.to_string();
        let mut session_project: Option<String> = None;
        let mut totals: Vec<StoredRunningTotal> = Vec::new();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT seq, agent_id, project, at, until, start, base, models \
                 FROM totals WHERE session_id = ?",
            )?;
            let mut rows = stmt.query(params![session_id])?;
            let mut first = true;
            while let Some(r) = rows.next()? {
                if first {
                    session_agent = read_str(r, 1);
                    session_project = read_opt_str(r, 2);
                    first = false;
                }
                let models_raw = read_str(r, 7);
                let models: Vec<StoredModelTotal> =
                    serde_json::from_str(&models_raw).unwrap_or_default();
                totals.push(StoredRunningTotal {
                    seq: r.get::<_, i64>(0).unwrap_or(0),
                    at: r.get::<_, i64>(3).unwrap_or(0),
                    until: r.get::<_, Option<i64>>(4).unwrap_or(None),
                    start: r.get::<_, Option<i64>>(5).unwrap_or(None),
                    base: r.get::<_, i64>(6).unwrap_or(0) == 1,
                    models,
                });
            }
        }

        let mut changed = unknown::mark_messages(conn, &mut messages, false)?;
        let gaps = compute_session_gaps(
            session_id,
            &messages,
            &turns,
            &session_agent,
            session_project.as_deref(),
            &totals,
            !kin_ids.is_empty(),
        );

        for row in gaps {
            let old = stored.remove(&row.key);
            if let Some(ref prev) = old
                && same_usage(prev, &row)
            {
                continue;
            }
            if let Some(prev) = old {
                Self::remove_stored_row(conn, &prev)?;
            }
            Self::insert_stored_row(conn, known_models, &row)?;
            changed += 1;
        }
        for (_, row) in stored {
            Self::remove_stored_row(conn, &row)?;
            changed += 1;
        }
        Ok(changed)
    }

    #[napi]
    pub fn write(
        &mut self,
        rows: Vec<NativeUsageRowInput>,
        cursor: Option<NativeFileCursorInput>,
        totals: Option<NativeSessionTotals>,
        now_ms: f64,
    ) -> Result<u32> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(0);
        };
        let res = (|| -> rusqlite::Result<usize> {
            let mut changed = 0usize;
            let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            if let Some(ref read) = totals {
                Self::write_totals(conn, read)?;
            }
            for row in &rows {
                Self::ensure_model_price(conn, &mut self.known_models, &row.model)?;
                let cost = sanitize_row_cost(row.cost);
                let at = row.at.trunc() as i64;
                let input = row.input.trunc() as i64;
                let output = row.output.trunc() as i64;
                let reasoning = row.reasoning.map(|v| v.trunc() as i64);
                let cache_read = row.cache_read.trunc() as i64;
                let cache_write = row.cache_write.trunc() as i64;
                let cache_write_1h = row.cache_write_hour.trunc() as i64;
                let turn = i64::from(row.turn);
                let model_turn = i64::from(row.model_turn.unwrap_or(row.turn));

                let existing: Option<StoredUsageRow> = {
                    let sql = format!("SELECT {SELECT_USAGE_COLS} FROM usage WHERE key = ?");
                    let mut stmt = conn.prepare_cached(&sql)?;
                    let mut q = stmt.query(params![&row.key])?;
                    q.next()?.map(StoredUsageRow::from_row)
                };

                let Some(previous) = existing else {
                    let inserted = StoredUsageRow {
                        key: row.key.clone(),
                        source: row.source.clone(),
                        agent_id: row.agent_id.clone(),
                        session_id: row.session_id.clone(),
                        project: row.project.clone(),
                        model: row.model.clone(),
                        at,
                        input,
                        output,
                        reasoning,
                        cache_read,
                        cache_write,
                        cache_write_1h,
                        turn,
                        model_turn,
                        usage_unknown: row.usage_unknown.unwrap_or(false),
                        cost,
                    };
                    Self::insert_stored_row(conn, &mut self.known_models, &inserted)?;
                    Self::unsettle_row(conn, &row.agent_id, row.session_id.as_deref(), &row.key)?;
                    changed += 1;
                    continue;
                };

                Self::place_copy(conn, &previous, row)?;

                let next_agent_id = if previous.source == "log" && row.source == "log" {
                    row.agent_id.as_str()
                } else {
                    previous.agent_id.as_str()
                };
                let agent_changed = next_agent_id != previous.agent_id;
                let prev_fields = KeepsNewerFields {
                    model: &previous.model,
                    input: previous.input as f64,
                    output: previous.output as f64,
                    reasoning: previous.reasoning.map(|v| v as f64),
                    cache_read: previous.cache_read as f64,
                    cache_write: previous.cache_write as f64,
                    cache_write_1h: previous.cache_write_1h as f64,
                    cost: previous.cost,
                };
                let next_fields = KeepsNewerFields {
                    model: &row.model,
                    input: input as f64,
                    output: output as f64,
                    reasoning: reasoning.map(|v| v as f64),
                    cache_read: cache_read as f64,
                    cache_write: cache_write as f64,
                    cache_write_1h: cache_write_1h as f64,
                    cost,
                };
                let newly_unknown = !previous.usage_unknown
                    && row.usage_unknown == Some(true)
                    && previous.output == output
                    && previous.cache_write_1h == cache_write_1h
                    && previous.input
                        + previous.reasoning.unwrap_or(0)
                        + previous.cache_read
                        + previous.cache_write
                        == input + reasoning.unwrap_or(0) + cache_read + cache_write;
                if !agent_changed && !newly_unknown && !keeps_newer_core(&prev_fields, &next_fields)
                {
                    continue;
                }

                Self::unsettle_row(conn, &row.agent_id, row.session_id.as_deref(), &row.key)?;
                let next_session_id = if row.copied == Some(true) || row.source != "log" {
                    row.session_id.as_deref()
                } else {
                    previous.session_id.as_deref().or(row.session_id.as_deref())
                };
                let mut upd = conn.prepare_cached(
                    "UPDATE usage SET agent_id = ?, session_id = ?, project = ?, model = ?, at = ?, \
                       input = ?, output = ?, reasoning = ?, cache_read = ?, cache_write = ?, \
                       cache_write_1h = ?, turn = ?, cost = ?, model_turn = ?, usage_unknown = ? \
                     WHERE key = ?",
                )?;
                upd.execute(params![
                    next_agent_id,
                    next_session_id,
                    row.project.as_deref(),
                    &row.model,
                    at,
                    input,
                    output,
                    reasoning,
                    cache_read,
                    cache_write,
                    cache_write_1h,
                    turn,
                    cost,
                    model_turn,
                    row.usage_unknown.unwrap_or(false),
                    &row.key,
                ])?;
                apply_bucket(conn, &BucketDelta::from(&previous), -1)?;
                apply_bucket(
                    conn,
                    &BucketDelta {
                        source: &previous.source,
                        agent_id: next_agent_id,
                        model: &row.model,
                        project: row.project.as_deref(),
                        at,
                        input,
                        output,
                        reasoning,
                        cache_read,
                        cache_write,
                        cache_write_1h,
                        turn,
                        model_turn,
                        usage_unknown: row.usage_unknown.unwrap_or(false),
                        cost,
                    },
                    1,
                )?;
                changed += 1;
            }

            if let Some(c) = &cursor {
                let mtime_ns = c
                    .mtime_ns
                    .parse::<i64>()
                    .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
                let mut put_cursor = conn.prepare_cached(
                    "INSERT INTO cursors (id, agent_id, size, mtime_ns, offset, tail, state, seen_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
                     ON CONFLICT (id) DO UPDATE SET \
                       agent_id = excluded.agent_id, \
                       size = excluded.size, \
                       mtime_ns = excluded.mtime_ns, \
                       offset = excluded.offset, \
                       tail = excluded.tail, \
                       state = excluded.state, \
                       seen_at = excluded.seen_at",
                )?;
                put_cursor.execute(params![
                    &c.id,
                    &c.agent_id,
                    c.size.trunc() as i64,
                    mtime_ns,
                    c.offset.trunc() as i64,
                    c.tail.map(i64::from),
                    c.state.as_deref(),
                    now_ms.trunc() as i64,
                ])?;
            }
            transaction.commit()?;

            if changed > 0 {
                self.writes_since_reclaim += changed;
                if self.writes_since_reclaim >= WRITE_RECLAIM_ROW_INTERVAL {
                    self.writes_since_reclaim = 0;
                    let freelist = pragma_i64(conn, "freelist_count")?;
                    if freelist >= WRITE_RECLAIM_MIN_FREELIST {
                        reclaim_conn(conn, INCREMENTAL_VACUUM_PAGES)?;
                    }
                }
            }
            Ok(changed)
        })();
        match res {
            Ok(changed) => Ok(changed as u32),
            Err(err) => {
                // Insertions into temp.prices were part of the same transaction.
                self.known_models.clear();
                Err(self.handle_err(err, now_ms))
            }
        }
    }

    #[napi]
    pub fn cursor(&mut self, id: String, now_ms: f64) -> Result<Option<NativeFileCursor>> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(None);
        };
        let res = (|| -> rusqlite::Result<Option<NativeFileCursor>> {
            let mut stmt = conn.prepare_cached(
                "SELECT id, agent_id, size, mtime_ns, offset, tail, state FROM cursors WHERE id = ?",
            )?;
            let mut rows = stmt.query(params![&id])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            let tail = match row.get_ref(5)? {
                ValueRef::Integer(i) => Some(i as u32),
                _ => None,
            };
            Ok(Some(NativeFileCursor {
                id: read_str(row, 0),
                agent_id: read_str(row, 1),
                size: read_f64(row, 2),
                mtime_ns: row.get::<_, i64>(3).unwrap_or(0).to_string(),
                offset: read_f64(row, 4),
                tail,
                state: read_opt_str(row, 6),
            }))
        })();
        match res {
            Ok(val) => Ok(val),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn projects(&mut self, now_ms: f64) -> Result<Vec<String>> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(Vec::new());
        };
        let res = (|| -> rusqlite::Result<Vec<String>> {
            let mut stmt = conn.prepare_cached("SELECT DISTINCT project FROM buckets")?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(read_str(row, 0));
            }
            Ok(out)
        })();
        match res {
            Ok(val) => Ok(val),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn buckets(&mut self, query: NativeBucketQuery) -> Result<NativeBucketPage> {
        let NativeBucketQuery {
            from,
            to,
            agent_id,
            source,
            projects,
            limit,
            now_ms,
        } = query;
        let Some(conn) = self.conn.as_ref() else {
            return Ok(NativeBucketPage {
                rows: Vec::new(),
                next: None,
            });
        };
        let q_from = from.trunc() as i64;
        let q_to = to.trunc() as i64;
        let q_limit = limit.trunc() as i64;
        let projects_json: Option<String> = projects
            .as_ref()
            .and_then(|p| serde_json::to_string(p).ok());

        let res = (|| -> rusqlite::Result<NativeBucketPage> {
            let sql = format!(
                "SELECT b.quarter, b.source, b.agent_id, b.model, b.project, \
                   SUM(b.cache_write_1h) AS cache_write_1h, {SUMS_SQL} \
                 FROM buckets b {PRICE_JOIN_SQL} \
                 WHERE b.quarter >= ? AND b.quarter < ? AND b.rows > 0 \
                   AND (? IS NULL OR b.agent_id = ?) \
                   AND (? IS NULL OR b.source = ?) \
                   AND (? IS NULL OR b.project IN (SELECT value FROM json_each(?))) \
                 GROUP BY b.quarter, b.source, b.agent_id, b.model, b.project \
                 ORDER BY b.quarter, b.source, b.agent_id, b.model, b.project \
                 LIMIT ?"
            );
            let read_page = |a: i64, b: i64, lim: i64| -> rusqlite::Result<Vec<NativeBucketRow>> {
                let mut stmt = conn.prepare_cached(&sql)?;
                let mut rows = stmt.query(params![
                    a,
                    b,
                    agent_id.as_deref(),
                    agent_id.as_deref(),
                    source.as_deref(),
                    source.as_deref(),
                    projects_json.as_deref(),
                    projects_json.as_deref(),
                    lim,
                ])?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    let p = Parts::from_row(r, 6, false);
                    out.push(NativeBucketRow {
                        quarter: r.get::<_, i64>(0).unwrap_or(0) as f64,
                        source: if read_str(r, 1) == "log" {
                            "log".to_string()
                        } else {
                            "kettu".to_string()
                        },
                        agent_id: read_str(r, 2),
                        model: read_str(r, 3),
                        project: read_str(r, 4),
                        requests: p.requests,
                        turns: p.turns,
                        input: p.input,
                        output: p.output,
                        reasoning: p.reasoning,
                        cache_read: p.cache_read,
                        cache_write: p.cache_write,
                        cache_write_hour: read_f64(r, 5),
                        cost: p.cost,
                    });
                }
                Ok(out)
            };

            let rows = read_page(q_from, q_to, q_limit + 1)?;
            if (rows.len() as i64) <= q_limit {
                return Ok(NativeBucketPage { rows, next: None });
            }
            let cut = rows
                .last()
                .map(|r| r.quarter.trunc() as i64)
                .unwrap_or(q_from);
            let whole: Vec<NativeBucketRow> = rows
                .into_iter()
                .filter(|r| (r.quarter.trunc() as i64) < cut)
                .collect();
            if !whole.is_empty() {
                return Ok(NativeBucketPage {
                    rows: whole,
                    next: Some(cut as f64),
                });
            }
            let full_quarter = read_page(cut, cut + 1, -1)?;
            let next = if cut + 1 < q_to {
                Some((cut + 1) as f64)
            } else {
                None
            };
            Ok(NativeBucketPage {
                rows: full_quarter,
                next,
            })
        })();
        match res {
            Ok(val) => Ok(val),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn summary(&mut self, request: NativeSummaryRequest) -> Result<NativeDbSummary> {
        let NativeSummaryRequest {
            day_starts,
            from,
            to,
            sources,
            clock,
            filter,
            now_ms,
        } = request;
        let prices_as_of = price_catalog().as_of.clone();
        let empty = NativeDbSummary {
            days: Vec::new(),
            clock: Vec::new(),
            models: Vec::new(),
            projects: Vec::new(),
            prices_as_of: prices_as_of.clone(),
        };
        let Some(conn) = self.conn.as_ref() else {
            return Ok(empty);
        };
        if let Some(ref f) = filter
            && let Some(ref ps) = f.projects
            && ps.is_empty()
        {
            return Ok(empty);
        }

        let res = (|| -> rusqlite::Result<NativeDbSummary> {
            let filtered = filter
                .as_ref()
                .is_some_and(|f| f.model.is_some() || f.projects.is_some());
            let model_flag: Option<i64> = filter.as_ref().and_then(|f| f.model.as_ref().map(|_| 1));
            let models_json: Option<String> = filter
                .as_ref()
                .and_then(|f| f.model.as_deref())
                .and_then(|m| serde_json::to_string(&stored_names(&self.known_models, m)).ok());
            let projects_flag: Option<i64> =
                filter.as_ref().and_then(|f| f.projects.as_ref().map(|_| 1));
            let projects_json: Option<String> = filter
                .as_ref()
                .and_then(|f| f.projects.as_ref())
                .and_then(|p| serde_json::to_string(p).ok());

            let counts = |agent_id: &str, source: &str| -> bool {
                sources.get(agent_id).is_some_and(|s| s == source)
            };

            // 1. Day buckets
            let mut days: Vec<NativeDayUsage> = Vec::new();
            if day_starts.len() > 1 {
                let quarters: Vec<i64> = day_starts.iter().map(|&t| quarter_of(t)).collect();
                let q_from = quarters[0];
                let q_to = *quarters.last().unwrap();
                let mut raw_rows: Vec<(i64, String, Parts)> = Vec::new();
                if filtered {
                    let sql = format!(
                        "SELECT b.quarter, b.agent_id, b.source, {SUMS_SQL} \
                         FROM buckets b {PRICE_JOIN_SQL} {FILTER_WHERE_SQL} \
                         GROUP BY b.quarter, b.agent_id, b.source, b.model"
                    );
                    let mut stmt = conn.prepare_cached(&sql)?;
                    let mut rows = stmt.query(params![
                        q_from,
                        q_to,
                        model_flag,
                        models_json.as_deref(),
                        projects_flag,
                        projects_json.as_deref(),
                    ])?;
                    while let Some(row) = rows.next()? {
                        let agent_id = read_str(row, 1);
                        let source = read_str(row, 2);
                        if !counts(&agent_id, &source) {
                            continue;
                        }
                        let quarter = row.get::<_, i64>(0).unwrap_or(0);
                        raw_rows.push((
                            quarter,
                            agent_id,
                            Parts::from_row(row, 3, model_flag.is_some()),
                        ));
                    }
                } else {
                    let sql = format!(
                        "SELECT b.quarter, b.agent_id, b.source, {SUMS_SQL} \
                         FROM buckets b {PRICE_JOIN_SQL} \
                         WHERE b.quarter >= ? AND b.quarter < ? \
                         GROUP BY b.quarter, b.agent_id, b.source, b.model"
                    );
                    let mut stmt = conn.prepare_cached(&sql)?;
                    let mut rows = stmt.query(params![q_from, q_to])?;
                    while let Some(row) = rows.next()? {
                        let agent_id = read_str(row, 1);
                        let source = read_str(row, 2);
                        if !counts(&agent_id, &source) {
                            continue;
                        }
                        let quarter = row.get::<_, i64>(0).unwrap_or(0);
                        raw_rows.push((
                            quarter,
                            agent_id,
                            Parts::from_row(row, 3, model_flag.is_some()),
                        ));
                    }
                }

                raw_rows.sort_by_key(|(q, _, _)| *q);
                let mut day_idx: usize = 0;
                let mut day_map: HashMap<(u32, String), usize> = HashMap::new();
                for (quarter, agent_id, p) in raw_rows {
                    while day_idx < quarters.len() - 2 && quarter >= quarters[day_idx + 1] {
                        day_idx += 1;
                    }
                    let d = day_idx as u32;
                    let key = (d, agent_id.clone());
                    if let Some(&idx) = day_map.get(&key) {
                        let existing = &mut days[idx];
                        existing.input += p.input;
                        existing.output += p.output;
                        existing.reasoning += p.reasoning;
                        existing.cache_read += p.cache_read;
                        existing.cache_write += p.cache_write;
                        existing.requests += p.requests;
                        existing.unknown_requests += p.unknown_requests;
                        existing.turns += p.turns;
                        existing.unpriced_tokens += p.unpriced_tokens;
                        existing.cache_saved += p.cache_saved;
                        if let Some(c) = p.cost {
                            existing.cost = Some(existing.cost.unwrap_or(0.0) + c);
                        }
                    } else {
                        let idx = days.len();
                        day_map.insert(key, idx);
                        days.push(NativeDayUsage {
                            day: d,
                            agent_id,
                            input: p.input,
                            output: p.output,
                            reasoning: p.reasoning,
                            cache_read: p.cache_read,
                            cache_write: p.cache_write,
                            requests: p.requests,
                            unknown_requests: p.unknown_requests,
                            turns: p.turns,
                            cost: p.cost,
                            unpriced_tokens: p.unpriced_tokens,
                            cache_saved: p.cache_saved,
                        });
                    }
                }
            }

            // 2. Model buckets
            let q_from = quarter_of(from);
            let q_to = quarter_of(to);
            let mut models: Vec<NativeModelUsage> = Vec::new();
            let mut model_map: HashMap<(String, String), usize> = HashMap::new();
            {
                let mut push_model = |row: &rusqlite::Row<'_>| {
                    let agent_id = read_str(row, 0);
                    let source = read_str(row, 1);
                    if !counts(&agent_id, &source) {
                        return;
                    }
                    let model = canonical_model(&read_str(row, 2));
                    let p = Parts::from_row(row, 3, true);
                    let key = (agent_id.clone(), model.clone());
                    if let Some(&idx) = model_map.get(&key) {
                        let existing = &mut models[idx];
                        existing.input += p.input;
                        existing.output += p.output;
                        existing.reasoning += p.reasoning;
                        existing.cache_read += p.cache_read;
                        existing.cache_write += p.cache_write;
                        existing.requests += p.requests;
                        existing.unknown_requests += p.unknown_requests;
                        existing.turns += p.turns;
                        existing.unpriced_tokens += p.unpriced_tokens;
                        existing.cache_saved += p.cache_saved;
                        if let Some(c) = p.cost {
                            existing.cost = Some(existing.cost.unwrap_or(0.0) + c);
                        }
                    } else {
                        let idx = models.len();
                        model_map.insert(key, idx);
                        models.push(NativeModelUsage {
                            agent_id,
                            model,
                            input: p.input,
                            output: p.output,
                            reasoning: p.reasoning,
                            cache_read: p.cache_read,
                            cache_write: p.cache_write,
                            requests: p.requests,
                            unknown_requests: p.unknown_requests,
                            turns: p.turns,
                            cost: p.cost,
                            unpriced_tokens: p.unpriced_tokens,
                            cache_saved: p.cache_saved,
                        });
                    }
                };
                if filtered {
                    let sql = format!(
                        "SELECT b.agent_id, b.source, b.model, {SUMS_SQL} \
                         FROM buckets b {PRICE_JOIN_SQL} {FILTER_WHERE_SQL} \
                         GROUP BY b.agent_id, b.source, b.model"
                    );
                    let mut stmt = conn.prepare_cached(&sql)?;
                    let mut rows = stmt.query(params![
                        q_from,
                        q_to,
                        model_flag,
                        models_json.as_deref(),
                        projects_flag,
                        projects_json.as_deref(),
                    ])?;
                    while let Some(row) = rows.next()? {
                        push_model(row);
                    }
                } else {
                    let sql = format!(
                        "SELECT b.agent_id, b.source, b.model, {SUMS_SQL} \
                         FROM buckets b {PRICE_JOIN_SQL} \
                         WHERE b.quarter >= ? AND b.quarter < ? \
                         GROUP BY b.agent_id, b.source, b.model"
                    );
                    let mut stmt = conn.prepare_cached(&sql)?;
                    let mut rows = stmt.query(params![q_from, q_to])?;
                    while let Some(row) = rows.next()? {
                        push_model(row);
                    }
                }
            }

            // 3. Project buckets
            let mut projects: Vec<NativeProjectSummaryRow> = Vec::new();
            let mut proj_map: HashMap<String, usize> = HashMap::new();
            {
                let mut push_proj = |row: &rusqlite::Row<'_>| {
                    let agent_id = read_str(row, 0);
                    let source = read_str(row, 1);
                    if !counts(&agent_id, &source) {
                        return;
                    }
                    let raw_proj = read_str(row, 2);
                    let project = if raw_proj.is_empty() {
                        None
                    } else {
                        Some(raw_proj)
                    };
                    let p = Parts::from_row(row, 3, model_flag.is_some());
                    let key = format!("{agent_id}\n{}", project.as_deref().unwrap_or(""));
                    if let Some(&idx) = proj_map.get(&key) {
                        let existing = &mut projects[idx];
                        existing.input += p.input;
                        existing.output += p.output;
                        existing.reasoning += p.reasoning;
                        existing.cache_read += p.cache_read;
                        existing.cache_write += p.cache_write;
                        existing.requests += p.requests;
                        existing.unknown_requests += p.unknown_requests;
                        existing.turns += p.turns;
                        existing.unpriced_tokens += p.unpriced_tokens;
                        existing.cache_saved += p.cache_saved;
                        if let Some(c) = p.cost {
                            existing.cost = Some(existing.cost.unwrap_or(0.0) + c);
                        }
                    } else {
                        let idx = projects.len();
                        proj_map.insert(key, idx);
                        projects.push(NativeProjectSummaryRow {
                            agent_id,
                            project,
                            input: p.input,
                            output: p.output,
                            reasoning: p.reasoning,
                            cache_read: p.cache_read,
                            cache_write: p.cache_write,
                            requests: p.requests,
                            unknown_requests: p.unknown_requests,
                            turns: p.turns,
                            cost: p.cost,
                            unpriced_tokens: p.unpriced_tokens,
                            cache_saved: p.cache_saved,
                        });
                    }
                };
                if filtered {
                    let sql = format!(
                        "SELECT b.agent_id, b.source, b.project, {SUMS_SQL} \
                         FROM buckets b {PRICE_JOIN_SQL} {FILTER_WHERE_SQL} \
                         GROUP BY b.agent_id, b.source, b.project, b.model"
                    );
                    let mut stmt = conn.prepare_cached(&sql)?;
                    let mut rows = stmt.query(params![
                        q_from,
                        q_to,
                        model_flag,
                        models_json.as_deref(),
                        projects_flag,
                        projects_json.as_deref(),
                    ])?;
                    while let Some(row) = rows.next()? {
                        push_proj(row);
                    }
                } else {
                    let sql = format!(
                        "SELECT b.agent_id, b.source, b.project, {SUMS_SQL} \
                         FROM buckets b {PRICE_JOIN_SQL} \
                         WHERE b.quarter >= ? AND b.quarter < ? \
                         GROUP BY b.agent_id, b.source, b.project, b.model"
                    );
                    let mut stmt = conn.prepare_cached(&sql)?;
                    let mut rows = stmt.query(params![q_from, q_to])?;
                    while let Some(row) = rows.next()? {
                        push_proj(row);
                    }
                }
            }

            // 4. Clock hour buckets
            let mut hours: Vec<NativeHourUsage> = Vec::new();
            let mut hour_map: HashMap<(u32, String), usize> = HashMap::new();
            if let Some(ref clk) = clock {
                let end = quarter_of(clk.to);
                let clk_from = quarter_of(clk.from);
                for (i, zone) in clk.zones.iter().enumerate() {
                    let a = clk_from.max(quarter_of(zone.from));
                    let b = match clk.zones.get(i + 1) {
                        Some(next) => end.min(quarter_of(next.from)),
                        None => end,
                    };
                    if a >= b {
                        continue;
                    }
                    let offset_quarters = (zone.offset / 15.0).trunc() as i64;
                    let mut push_hour = |row: &rusqlite::Row<'_>| {
                        let agent_id = read_str(row, 1);
                        let source = read_str(row, 2);
                        if !counts(&agent_id, &source) {
                            return;
                        }
                        let hour = row.get::<_, i64>(0).unwrap_or(0) as u32;
                        let p = Parts::from_row(row, 3, model_flag.is_some());
                        let key = (hour, agent_id.clone());
                        if let Some(&idx) = hour_map.get(&key) {
                            let existing = &mut hours[idx];
                            existing.input += p.input;
                            existing.output += p.output;
                            existing.reasoning += p.reasoning;
                            existing.cache_read += p.cache_read;
                            existing.cache_write += p.cache_write;
                            existing.requests += p.requests;
                            existing.unknown_requests += p.unknown_requests;
                            existing.turns += p.turns;
                            existing.unpriced_tokens += p.unpriced_tokens;
                            existing.cache_saved += p.cache_saved;
                            if let Some(c) = p.cost {
                                existing.cost = Some(existing.cost.unwrap_or(0.0) + c);
                            }
                        } else {
                            let idx = hours.len();
                            hour_map.insert(key, idx);
                            hours.push(NativeHourUsage {
                                hour,
                                agent_id,
                                input: p.input,
                                output: p.output,
                                reasoning: p.reasoning,
                                cache_read: p.cache_read,
                                cache_write: p.cache_write,
                                requests: p.requests,
                                unknown_requests: p.unknown_requests,
                                turns: p.turns,
                                cost: p.cost,
                                unpriced_tokens: p.unpriced_tokens,
                                cache_saved: p.cache_saved,
                            });
                        }
                    };
                    if filtered {
                        let sql = format!(
                            "SELECT {CLOCK_HOUR_SQL} AS hour, \
                               b.agent_id, b.source, {SUMS_SQL} \
                             FROM buckets b {PRICE_JOIN_SQL} {FILTER_WHERE_SQL} \
                             GROUP BY hour, b.agent_id, b.source"
                        );
                        let mut stmt = conn.prepare_cached(&sql)?;
                        let mut rows = stmt.query(params![
                            offset_quarters,
                            a,
                            b,
                            model_flag,
                            models_json.as_deref(),
                            projects_flag,
                            projects_json.as_deref(),
                        ])?;
                        while let Some(row) = rows.next()? {
                            push_hour(row);
                        }
                    } else {
                        let sql = format!(
                            "SELECT {CLOCK_HOUR_SQL} AS hour, \
                               b.agent_id, b.source, {SUMS_SQL} \
                             FROM buckets b {PRICE_JOIN_SQL} \
                             WHERE b.quarter >= ? AND b.quarter < ? \
                             GROUP BY hour, b.agent_id, b.source"
                        );
                        let mut stmt = conn.prepare_cached(&sql)?;
                        let mut rows = stmt.query(params![offset_quarters, a, b])?;
                        while let Some(row) = rows.next()? {
                            push_hour(row);
                        }
                    }
                }
            }

            Ok(NativeDbSummary {
                days,
                clock: hours,
                models,
                projects,
                prices_as_of,
            })
        })();

        match res {
            Ok(val) => Ok(val),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn totals(
        &mut self,
        from: f64,
        to: f64,
        sources: HashMap<String, String>,
        now_ms: f64,
    ) -> Result<Vec<NativeAgentTokenParts>> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(Vec::new());
        };
        let res = (|| -> rusqlite::Result<Vec<NativeAgentTokenParts>> {
            let sql = format!(
                "SELECT b.agent_id, b.source, {SUMS_SQL} \
                 FROM buckets b {PRICE_JOIN_SQL} \
                 WHERE b.quarter >= ? AND b.quarter < ? \
                 GROUP BY b.agent_id, b.source, b.model"
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let mut rows = stmt.query(params![quarter_of(from), quarter_of(to)])?;
            let mut agents: Vec<(String, Parts)> = Vec::new();
            let mut index: HashMap<String, usize> = HashMap::new();
            while let Some(row) = rows.next()? {
                let agent_id = read_str(row, 0);
                let source = read_str(row, 1);
                if sources.get(&agent_id).is_none_or(|s| s != &source) {
                    continue;
                }
                let p = Parts::from_row(row, 2, false);
                if let Some(&idx) = index.get(&agent_id) {
                    agents[idx].1.add(&p);
                } else {
                    let idx = agents.len();
                    index.insert(agent_id.clone(), idx);
                    agents.push((agent_id, p));
                }
            }
            Ok(agents
                .into_iter()
                .map(|(agent_id, p)| NativeAgentTokenParts {
                    agent_id,
                    input: p.input,
                    output: p.output,
                    reasoning: p.reasoning,
                    cache_read: p.cache_read,
                    cache_write: p.cache_write,
                    requests: p.requests,
                    unknown_requests: Some(p.unknown_requests),
                    turns: p.turns,
                    cost: p.cost,
                    unpriced_tokens: p.unpriced_tokens,
                    cache_saved: p.cache_saved,
                })
                .collect())
        })();
        match res {
            Ok(val) => Ok(val),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn stats(&mut self, now_ms: f64) -> Result<Vec<NativeSourceStats>> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(Vec::new());
        };
        let res = (|| -> rusqlite::Result<Vec<NativeSourceStats>> {
            let mut stmt = conn.prepare_cached(
                "SELECT agent_id, source, SUM(rows + unknown_requests) AS rows, MIN(quarter) AS first, MAX(quarter) AS last \
                 FROM buckets GROUP BY agent_id, source",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                let first_q = row.get::<_, i64>(3).unwrap_or(0);
                let last_q = row.get::<_, i64>(4).unwrap_or(0);
                out.push(NativeSourceStats {
                    agent_id: read_str(row, 0),
                    source: read_str(row, 1),
                    rows: read_f64(row, 2),
                    first: (first_q * QUARTER_MS) as f64,
                    last: ((last_q + 1) * QUARTER_MS) as f64,
                });
            }
            Ok(out)
        })();
        match res {
            Ok(val) => Ok(val),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn session_turn_usage(
        &mut self,
        session_id: String,
        turn_entry_ids: Option<Vec<String>>,
        now_ms: f64,
    ) -> Result<HashMap<String, NativeTurnUsage>> {
        if session_id.is_empty() {
            return Ok(HashMap::new());
        }
        let wanted: Option<HashSet<String>> = if let Some(ids) = turn_entry_ids {
            let set: HashSet<String> = ids.into_iter().filter(|s| !s.is_empty()).collect();
            if set.is_empty() {
                return Ok(HashMap::new());
            }
            Some(set)
        } else {
            None
        };
        let Some(conn) = self.conn.as_ref() else {
            return Ok(HashMap::new());
        };
        let res = (|| -> rusqlite::Result<HashMap<String, NativeTurnUsage>> {
            let from = format!("ob:{session_id}:");
            let to = format!("ob:{session_id};");
            let mut by_turn: HashMap<String, Vec<TurnCostRow>> = HashMap::new();
            let mut collect_row = |row: &rusqlite::Row<'_>| {
                let key = read_str(row, 0);
                let model = read_str(row, 1);
                let Some(turn_id) = parse_turn_entry_id_str(&key, &session_id, &model) else {
                    return;
                };
                if let Some(ref set) = wanted
                    && !set.contains(turn_id)
                {
                    return;
                }
                by_turn
                    .entry(turn_id.to_string())
                    .or_default()
                    .push(TurnCostRow {
                        model,
                        input: read_f64(row, 2),
                        output: read_f64(row, 3),
                        reasoning: read_opt_f64(row, 4),
                        cache_read: read_f64(row, 5),
                        cache_write: read_f64(row, 6),
                        cache_write_1h: read_f64(row, 7),
                        cost: read_opt_f64(row, 8),
                    });
            };

            if let Some(ref set) = wanted {
                let wanted_vec: Vec<&String> = set.iter().collect();
                let wanted_json =
                    serde_json::to_string(&wanted_vec).unwrap_or_else(|_| "[]".to_string());
                let mut stmt = conn.prepare_cached(
                    "SELECT u.key, u.model, u.input, u.output, u.reasoning, u.cache_read, \
                       u.cache_write, u.cache_write_1h, u.cost \
                     FROM json_each(?) AS t \
                     CROSS JOIN usage AS u \
                     WHERE u.key >= ? || t.value || ':' \
                       AND u.key < ? || t.value || ';' \
                       AND +u.source = 'kettu' \
                       AND length(u.key) > length(?) + length(u.model) + 1 \
                       AND substr(u.key, length(u.key) - length(u.model)) = ':' || u.model \
                       AND substr(u.key, length(?) + 1, length(u.key) - length(?) - length(u.model) - 1) = t.value",
                )?;
                let mut rows =
                    stmt.query(params![wanted_json, &from, &from, &from, &from, &from])?;
                while let Some(row) = rows.next()? {
                    collect_row(row);
                }
            } else {
                let mut stmt = conn.prepare_cached(
                    "SELECT key, model, input, output, reasoning, cache_read, cache_write, cache_write_1h, cost \
                     FROM usage \
                     WHERE key >= ? AND key < ? AND +source = 'kettu'",
                )?;
                let mut rows = stmt.query(params![&from, &to])?;
                while let Some(row) = rows.next()? {
                    collect_row(row);
                }
            }

            let mut out = HashMap::with_capacity(by_turn.len());
            for (turn_id, turn_rows) in by_turn {
                if let Some(built) = build_turn_usage_core(&turn_rows, None) {
                    out.insert(turn_id, built);
                }
            }
            Ok(out)
        })();
        match res {
            Ok(val) => Ok(val),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn subagent_turn_usage(
        &mut self,
        agent_id: String,
        acp_session_id: String,
        now_ms: f64,
    ) -> Result<Option<NativeTurnUsage>> {
        let norm = acp_session_id.trim().to_ascii_lowercase();
        if agent_id.is_empty() || norm.is_empty() {
            return Ok(None);
        }
        let Some(conn) = self.conn.as_ref() else {
            return Ok(None);
        };
        let res = (|| -> rusqlite::Result<Option<NativeTurnUsage>> {
            let from = format!("ob-sub:{agent_id}:{norm}:");
            let to = format!("ob-sub:{agent_id}:{norm};");
            let mut stmt = conn.prepare_cached(
                "SELECT key, model, input, output, reasoning, cache_read, cache_write, cache_write_1h, cost \
                 FROM usage \
                 WHERE key >= ? AND key < ? AND +source = 'kettu'",
            )?;
            let mut rows = stmt.query(params![&from, &to])?;
            let mut list = Vec::new();
            while let Some(row) = rows.next()? {
                list.push(TurnCostRow {
                    model: read_str(row, 1),
                    input: read_f64(row, 2),
                    output: read_f64(row, 3),
                    reasoning: read_opt_f64(row, 4),
                    cache_read: read_f64(row, 5),
                    cache_write: read_f64(row, 6),
                    cache_write_1h: read_f64(row, 7),
                    cost: read_opt_f64(row, 8),
                });
            }
            if list.is_empty() {
                return Ok(None);
            }
            Ok(build_turn_usage_core(&list, None))
        })();
        match res {
            Ok(val) => Ok(val),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn settle(&mut self, limit: u32, now_ms: f64) -> Result<NativeSettleResult> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(NativeSettleResult {
                changed: 0,
                more: false,
            });
        };
        let limit = limit as usize;
        let res = (|| -> rusqlite::Result<(usize, bool)> {
            let mut changed = 0usize;
            let mut done = 0usize;
            let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let mut agents: Vec<String> = Vec::new();
            {
                let mut stmt = conn.prepare_cached("SELECT DISTINCT agent_id FROM unsettled")?;
                let mut rows = stmt.query([])?;
                while let Some(r) = rows.next()? {
                    agents.push(read_str(r, 0));
                }
            }
            for agent_id in agents {
                if done >= limit {
                    break;
                }
                let has_log: bool = {
                    let mut stmt = conn.prepare_cached(
                        "SELECT 1 FROM usage WHERE source = 'log' AND agent_id = ? \
                           AND key NOT GLOB 'claude-gap:*' AND key NOT GLOB 'hidden-gap:*' LIMIT 1",
                    )?;
                    stmt.query(params![&agent_id])?.next()?.is_some()
                };
                if !has_log {
                    continue;
                }
                let mut sessions: Vec<String> = Vec::new();
                {
                    let mut stmt = conn.prepare_cached(
                        "SELECT session_id FROM unsettled WHERE agent_id = ? LIMIT ?",
                    )?;
                    let mut rows = stmt.query(params![&agent_id, (limit - done) as i64])?;
                    while let Some(r) = rows.next()? {
                        sessions.push(read_str(r, 0));
                    }
                }
                for session_id in sessions {
                    changed +=
                        Self::settle_session(conn, &mut self.known_models, &session_id, &agent_id)?;
                    let mut settled_stmt =
                        conn.prepare_cached("DELETE FROM unsettled WHERE session_id = ?")?;
                    settled_stmt.execute(params![&session_id])?;
                    done += 1;
                }
            }
            transaction.commit()?;
            Ok((changed, done >= limit))
        })();
        match res {
            Ok((changed, more)) => Ok(NativeSettleResult {
                changed: changed as u32,
                more,
            }),
            Err(err) => {
                self.known_models.clear();
                Err(self.handle_err(err, now_ms))
            }
        }
    }

    #[napi]
    pub fn settle_hidden(&mut self, agent_id: String, now_ms: f64) -> Result<u32> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(0);
        };
        let res = (|| -> rusqlite::Result<usize> {
            let has_log: bool = {
                let mut stmt = conn.prepare_cached(
                    "SELECT 1 FROM usage WHERE source = 'log' AND agent_id = ? \
                       AND key NOT GLOB 'claude-gap:*' AND key NOT GLOB 'hidden-gap:*' LIMIT 1",
                )?;
                stmt.query(params![&agent_id])?.next()?.is_some()
            };
            if !has_log {
                return Ok(0);
            }
            let mut hidden: Vec<StoredUsageRow> = Vec::new();
            {
                let sql = format!(
                    "SELECT {SELECT_USAGE_COLS} FROM usage WHERE source = 'kettu' AND agent_id = ?"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let mut rows = stmt.query(params![&agent_id])?;
                while let Some(r) = rows.next()? {
                    let row = StoredUsageRow::from_row(r);
                    if is_hidden_key(&row.key) {
                        hidden.push(row);
                    }
                }
            }
            if hidden.is_empty() {
                return Ok(0);
            }
            let mut logged: HashSet<String> = HashSet::new();
            if !leaves_no_log(&agent_id) {
                let mut stmt = conn.prepare_cached(
                    "SELECT DISTINCT session_id FROM usage WHERE source = 'log' AND agent_id = ? \
                       AND key NOT GLOB 'hidden-gap:*' \
                       AND session_id IN (SELECT session_id FROM usage WHERE source = 'kettu' AND agent_id = ?)",
                )?;
                let mut rows = stmt.query(params![&agent_id, &agent_id])?;
                while let Some(r) = rows.next()? {
                    if let Some(sid) = read_opt_str(r, 0) {
                        logged.insert(sid);
                    }
                }
            }
            let mut changed = 0usize;
            let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            for row in hidden {
                let key = format!("{HIDDEN_PREFIX}{}", row.key);
                let shown: Option<StoredUsageRow> = {
                    let sql = format!("SELECT {SELECT_USAGE_COLS} FROM usage WHERE key = ?");
                    let mut stmt = conn.prepare_cached(&sql)?;
                    let mut q = stmt.query(params![&key])?;
                    q.next()?.map(StoredUsageRow::from_row)
                };
                let in_log = row
                    .session_id
                    .as_deref()
                    .is_some_and(|sid| logged.contains(sid));
                if in_log == shown.is_none() {
                    continue;
                }
                if let Some(prev) = shown {
                    Self::remove_stored_row(conn, &prev)?;
                } else {
                    let inserted = StoredUsageRow {
                        key,
                        source: "log".to_string(),
                        turn: 0,
                        model_turn: 0,
                        ..row
                    };
                    Self::insert_stored_row(conn, &mut self.known_models, &inserted)?;
                }
                changed += 1;
            }
            transaction.commit()?;
            Ok(changed)
        })();
        match res {
            Ok(changed) => Ok(changed as u32),
            Err(err) => {
                self.known_models.clear();
                Err(self.handle_err(err, now_ms))
            }
        }
    }

    #[napi]
    pub fn cursors_of(&mut self, harness: String, now_ms: f64) -> Result<Vec<NativeHarnessCursor>> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(Vec::new());
        };
        let prefix = format!("{harness}~%");
        let res = (|| -> rusqlite::Result<Vec<NativeHarnessCursor>> {
            let mut stmt = conn.prepare_cached(
                "SELECT id, agent_id FROM cursors WHERE agent_id = ? OR agent_id LIKE ?",
            )?;
            let mut rows = stmt.query(params![&harness, &prefix])?;
            let mut out = Vec::new();
            while let Some(r) = rows.next()? {
                out.push(NativeHarnessCursor {
                    id: read_str(r, 0),
                    agent_id: read_str(r, 1),
                });
            }
            Ok(out)
        })();
        match res {
            Ok(val) => Ok(val),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn release_logs(
        &mut self,
        agent_id: String,
        files: Vec<String>,
        keys: Vec<String>,
        unread: Vec<String>,
        now_ms: f64,
    ) -> Result<u32> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(0);
        };
        let unread_set: HashSet<&str> = unread.iter().map(String::as_str).collect();
        let res = (|| -> rusqlite::Result<usize> {
            let mut removed = 0usize;
            let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            let sel_sql = format!("SELECT {SELECT_USAGE_COLS} FROM usage WHERE key = ?");
            for key in &keys {
                let stored: Option<StoredUsageRow> = {
                    let mut stmt = conn.prepare_cached(&sel_sql)?;
                    let mut q = stmt.query(params![key])?;
                    q.next()?.map(StoredUsageRow::from_row)
                };
                let Some(row) = stored else {
                    continue;
                };
                if row.source != "log" || row.agent_id != agent_id {
                    continue;
                }
                Self::remove_stored_row(conn, &row)?;
                removed += 1;
            }
            if removed > 0 {
                let prefix = format!("{agent_id}~%");
                let mut cursor_ids: Vec<(String, String)> = Vec::new();
                {
                    let mut stmt = conn.prepare_cached(
                        "SELECT id, agent_id FROM cursors WHERE agent_id = ? OR agent_id LIKE ?",
                    )?;
                    let mut rows = stmt.query(params![&agent_id, &prefix])?;
                    while let Some(r) = rows.next()? {
                        cursor_ids.push((read_str(r, 0), read_str(r, 1)));
                    }
                }
                let mut del_cursor = conn.prepare_cached("DELETE FROM cursors WHERE id = ?")?;
                for (cid, c_agent) in cursor_ids {
                    if c_agent == agent_id && !unread_set.contains(cid.as_str()) {
                        del_cursor.execute(params![&cid])?;
                    }
                }
            }
            let mut del_cursor = conn.prepare_cached("DELETE FROM cursors WHERE id = ?")?;
            for file in &files {
                del_cursor.execute(params![file])?;
            }
            transaction.commit()?;
            Ok(removed)
        })();
        match res {
            Ok(removed) => Ok(removed as u32),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn remove_logs(
        &mut self,
        agent_id: String,
        include_added: Option<bool>,
        now_ms: f64,
    ) -> Result<()> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(());
        };
        let include = include_added.unwrap_or(!agent_id.contains('~'));
        let res = (|| -> rusqlite::Result<()> {
            let mut deleted = 0usize;
            let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            deleted += conn.execute(
                "DELETE FROM usage WHERE source = 'log' AND agent_id = ?",
                params![&agent_id],
            )?;
            deleted += conn.execute(
                "DELETE FROM buckets WHERE source = 'log' AND agent_id = ?",
                params![&agent_id],
            )?;
            deleted +=
                conn.execute("DELETE FROM cursors WHERE agent_id = ?", params![&agent_id])?;
            conn.execute("DELETE FROM totals WHERE agent_id = ?", params![&agent_id])?;
            if harness_of(&agent_id) == "claude-code" {
                conn.execute(
                    "INSERT OR IGNORE INTO unsettled (session_id, agent_id) \
                     SELECT DISTINCT session_id, agent_id FROM usage \
                     WHERE source = 'kettu' AND agent_id = ? AND session_id IS NOT NULL",
                    params![&agent_id],
                )?;
            }
            if include && !agent_id.contains('~') {
                let prefix = format!("{agent_id}~%");
                deleted += conn.execute(
                    "DELETE FROM usage WHERE source = 'log' AND agent_id LIKE ?",
                    params![&prefix],
                )?;
                deleted += conn.execute(
                    "DELETE FROM buckets WHERE source = 'log' AND agent_id LIKE ?",
                    params![&prefix],
                )?;
                deleted += conn.execute(
                    "DELETE FROM cursors WHERE agent_id LIKE ?",
                    params![&prefix],
                )?;
                conn.execute("DELETE FROM totals WHERE agent_id LIKE ?", params![&prefix])?;
                if agent_id == "claude-code" {
                    conn.execute(
                        "INSERT OR IGNORE INTO unsettled (session_id, agent_id) \
                         SELECT DISTINCT session_id, agent_id FROM usage \
                         WHERE source = 'kettu' AND agent_id LIKE ? AND session_id IS NOT NULL",
                        params![&prefix],
                    )?;
                }
            }
            transaction.commit()?;
            if deleted > 0 {
                reclaim_conn(conn, INCREMENTAL_VACUUM_PAGES)?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => Ok(()),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn clear_record(&mut self, now_ms: f64) -> Result<()> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(());
        };
        let res = (|| -> rusqlite::Result<()> {
            let mut deleted = 0usize;
            let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            conn.execute(
                "INSERT OR IGNORE INTO unsettled (session_id, agent_id) \
                 SELECT DISTINCT session_id, agent_id FROM usage \
                 WHERE source = 'log' AND key >= 'claude' AND key < 'claudf' \
                   AND key GLOB 'claude-gap:*'",
                [],
            )?;
            let mut hidden_rows: Vec<StoredUsageRow> = Vec::new();
            {
                let sql =
                    format!("SELECT {SELECT_USAGE_COLS} FROM usage WHERE key GLOB 'hidden-gap:*'");
                let mut stmt = conn.prepare_cached(&sql)?;
                let mut rows = stmt.query([])?;
                while let Some(r) = rows.next()? {
                    hidden_rows.push(StoredUsageRow::from_row(r));
                }
            }
            for row in hidden_rows {
                Self::remove_stored_row(conn, &row)?;
            }
            deleted += conn.execute("DELETE FROM usage WHERE source = 'kettu'", [])?;
            deleted += conn.execute("DELETE FROM buckets WHERE source = 'kettu'", [])?;
            transaction.commit()?;
            if deleted > 0 {
                reclaim_conn(conn, INCREMENTAL_VACUUM_PAGES)?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => Ok(()),
            Err(err) => Err(self.handle_err(err, now_ms)),
        }
    }

    #[napi]
    pub fn fold_wal(&mut self, min_bytes: Option<f64>, now_ms: f64) -> Result<bool> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(true);
        };
        let threshold = min_bytes
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v.trunc() as u64)
            .unwrap_or(WAL_FOLD_BYTES);
        let wal_size = fs::metadata(format!("{}-wal", self.file))
            .map(|m| m.len())
            .unwrap_or(0);
        if wal_size <= threshold {
            return Ok(true);
        }
        with_busy_timeout(conn, 0, || {
            Ok(checkpoint_mode(conn, "PASSIVE")? && checkpoint_mode(conn, "TRUNCATE")?)
        })
        .map_err(|err| self.handle_err(err, now_ms))
    }

    #[napi]
    pub fn reclaim(&mut self, pages: Option<u32>, now_ms: f64) -> Result<NativeUsageReclaimResult> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(NativeUsageReclaimResult {
                auto_vacuum: 0,
                before: 0.0,
                after: 0.0,
            });
        };
        let limit = pages.map(i64::from).unwrap_or(INCREMENTAL_VACUUM_PAGES);
        reclaim_conn(conn, limit).map_err(|err| self.handle_err(err, now_ms))
    }

    #[napi]
    pub fn shrink_memory(&mut self, now_ms: f64) -> Result<()> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(());
        };
        conn.execute_batch("PRAGMA shrink_memory")
            .map_err(|err| self.handle_err(err, now_ms))
    }

    #[napi]
    pub fn checkpoint_passive(&mut self, now_ms: f64) -> Result<()> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(());
        };
        if let Err(err) = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE)") {
            return Err(self.handle_err(err, now_ms));
        }
        Ok(())
    }

    #[napi]
    pub fn pragmas(&mut self, now_ms: f64) -> Result<NativeUsagePragmas> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(NativeUsagePragmas {
                auto_vacuum: 0,
                page_count: 0.0,
                freelist_count: 0.0,
            });
        };
        let read = || -> rusqlite::Result<_> {
            Ok(NativeUsagePragmas {
                auto_vacuum: pragma_i64(conn, "auto_vacuum")? as u32,
                page_count: pragma_i64(conn, "page_count")? as f64,
                freelist_count: pragma_i64(conn, "freelist_count")? as f64,
            })
        };
        read().map_err(|err| self.handle_err(err, now_ms))
    }

    #[napi]
    pub fn close(&mut self, checkpoint: Option<bool>) {
        let Some(conn) = self.conn.take() else {
            return;
        };
        self.known_models.clear();
        if checkpoint.unwrap_or(true) {
            for result in [
                reclaim_conn(&conn, INCREMENTAL_VACUUM_PAGES).map(|_| ()),
                with_busy_timeout(&conn, WAL_CLOSE_WAIT_MS, || {
                    checkpoint_mode(&conn, "TRUNCATE").map(|_| ())
                }),
            ] {
                if let Err(err) = result {
                    self.pending_logs.push(NativeDbLogEntry {
                        level: "warn".to_string(),
                        message: format!(
                            "Usage database maintenance failed on close: {}",
                            sqlite_error_reason(&err)
                        ),
                    });
                }
            }
        }
        drop(conn);
    }
}

fn read_with_db<T, F>(
    file: String,
    now_ms: f64,
    access: UsageAccess,
    read: F,
) -> Result<(String, Vec<NativeDbLogEntry>, T)>
where
    F: FnOnce(&mut NativeUsageDb) -> Result<T>,
{
    let mut db = NativeUsageDb::open_for(file, now_ms, access)?;
    let rows = read(&mut db)?;
    let status = db.status();
    // Leave incremental vacuum and explicit WAL truncation to the writer.
    db.close(Some(false));
    if status == "unavailable" {
        return Err(Error::from_reason("Usage database is unavailable"));
    }
    let logs = db.drain_logs();
    Ok((status, logs, rows))
}

pub struct UsageReadStatsTask {
    file: String,
    now_ms: f64,
}

impl Task for UsageReadStatsTask {
    type Output = NativeUsageStatsRead;
    type JsValue = NativeUsageStatsRead;

    fn compute(&mut self) -> Result<Self::Output> {
        let file = std::mem::take(&mut self.file);
        let now_ms = self.now_ms;
        let (status, logs, rows) =
            read_with_db(file, now_ms, UsageAccess::Stats, |db| db.stats(now_ms))?;
        Ok(NativeUsageStatsRead { status, logs, rows })
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

pub struct UsageReadTotalsTask {
    file: String,
    from: f64,
    to: f64,
    sources: HashMap<String, String>,
    now_ms: f64,
}

impl Task for UsageReadTotalsTask {
    type Output = NativeUsageTotalsRead;
    type JsValue = NativeUsageTotalsRead;

    fn compute(&mut self) -> Result<Self::Output> {
        let file = std::mem::take(&mut self.file);
        let sources = std::mem::take(&mut self.sources);
        let (from, to, now_ms) = (self.from, self.to, self.now_ms);
        let (status, logs, rows) =
            read_with_db(file, now_ms, UsageAccess::Totals { from, to }, |db| {
                db.totals(from, to, sources, now_ms)
            })?;
        Ok(NativeUsageTotalsRead { status, logs, rows })
    }

    fn resolve(&mut self, _env: Env, output: Self::Output) -> Result<Self::JsValue> {
        Ok(output)
    }
}

#[napi]
pub fn usage_read_stats(file: String, now_ms: f64) -> AsyncTask<UsageReadStatsTask> {
    AsyncTask::new(UsageReadStatsTask { file, now_ms })
}

#[napi]
pub fn usage_read_totals(
    file: String,
    from: f64,
    to: f64,
    sources: HashMap<String, String>,
    now_ms: f64,
) -> AsyncTask<UsageReadTotalsTask> {
    AsyncTask::new(UsageReadTotalsTask {
        file,
        from,
        to,
        sources,
        now_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarantine_restores_moved_sidecars_on_failure() {
        let root = std::env::temp_dir().join(format!(
            "kettu-usage-sidecars-{}",
            crate::file_io::write::unique_hex_token(12)
        ));
        fs::create_dir(&root).unwrap();
        let file = root.join("usage.db");
        fs::write(&file, b"damaged").unwrap();
        fs::write(root.join("usage.db-wal"), b"wal").unwrap();
        fs::create_dir(root.join("usage.db-shm")).unwrap();
        let reason = move_damaged_database(file.to_str().unwrap(), "test").unwrap_err();
        assert!(reason.contains("could not move database"));
        assert_eq!(fs::read(file).unwrap(), b"damaged");
        assert_eq!(fs::read(root.join("usage.db-wal")).unwrap(), b"wal");
        assert!(root.join("usage.db-shm").is_dir());
        assert!(!root.join("usage.db.corrupt-test-wal").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn formats_iso_stamp_matching_js_to_iso_string() {
        assert_eq!(format_corrupt_stamp(0), "1970-01-01T00-00-00-000Z");
        // 2026-12-18T10:00:00.123Z
        assert_eq!(
            format_corrupt_stamp(1_797_588_000_123),
            "2026-12-18T10-00-00-123Z"
        );
    }

    #[test]
    fn writes_deduplicates_and_aggregates_summary_and_totals() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "kettu-usage-db-test-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let path_str = path.to_string_lossy().into_owned();
        let at = 1_797_588_000_000.0; // 2026-12-18T10:00:00.000Z
        let day_start = 1_797_552_000_000.0; // 2026-12-18T00:00:00.000Z
        let day_end = 1_797_638_400_000.0; // 2026-12-19T00:00:00.000Z

        let mut db = NativeUsageDb::open_internal(path_str.clone(), at).unwrap();
        assert_eq!(db.status(), "created");

        let changed = db
            .write(
                vec![
                    NativeUsageRowInput {
                        key: "k:1".to_string(),
                        source: "log".to_string(),
                        agent_id: "claude-code".to_string(),
                        session_id: Some("s1".to_string()),
                        project: Some("/repo".to_string()),
                        model: "claude-opus-5-5-high".to_string(),
                        at,
                        input: 1000.0,
                        output: 200.0,
                        reasoning: None,
                        cache_read: 500.0,
                        cache_write: 0.0,
                        cache_write_hour: 0.0,
                        turn: 0,
                        model_turn: None,
                        cost: None,
                        copied: None,
                        usage_unknown: None,
                    },
                    NativeUsageRowInput {
                        key: "k:2".to_string(),
                        source: "log".to_string(),
                        agent_id: "claude-code".to_string(),
                        session_id: Some("s1".to_string()),
                        project: Some("/repo".to_string()),
                        model: "non-existent-model-xyz".to_string(),
                        at,
                        input: 300.0,
                        output: 100.0,
                        reasoning: None,
                        cache_read: 0.0,
                        cache_write: 0.0,
                        cache_write_hour: 0.0,
                        turn: 0,
                        model_turn: None,
                        cost: Some(0.05),
                        copied: None,
                        usage_unknown: None,
                    },
                ],
                None,
                None,
                at,
            )
            .unwrap();
        assert_eq!(changed, 2);

        let mut sources = HashMap::new();
        sources.insert("claude-code".to_string(), "log".to_string());
        let summary = db
            .summary(NativeSummaryRequest {
                day_starts: vec![day_start, day_end],
                from: day_start,
                to: day_end,
                sources: sources.clone(),
                clock: None,
                filter: None,
                now_ms: at,
            })
            .unwrap();
        assert_eq!(summary.days.len(), 1);
        assert_eq!(summary.days[0].input, 1300.0);
        assert_eq!(summary.days[0].unpriced_tokens, 0.0);
        assert!(summary.days[0].cost.unwrap() > 0.05);

        let totals = db.totals(day_start, day_end, sources, at).unwrap();
        assert_eq!(totals.len(), 1);
        assert_eq!(totals[0].requests, 2.0);

        db.close(Some(true));
        let _ = fs::remove_file(&path_str);
        let _ = fs::remove_file(format!("{path_str}-wal"));
        let _ = fs::remove_file(format!("{path_str}-shm"));
    }

    struct TestTempDir(std::path::PathBuf);

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "{prefix}-{}",
                crate::file_io::write::unique_hex_token(12)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn path(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn async_read_stats_and_totals_create_and_read_rows() {
        let dir = TestTempDir::new("kettu-usage-async-read");
        let file = dir.path("usage.db");
        let at = 1_797_588_000_000.0;
        let day_start = 1_797_552_000_000.0;
        let day_end = 1_797_638_400_000.0;

        let created = UsageReadStatsTask {
            file: file.clone(),
            now_ms: at,
        }
        .compute()
        .unwrap();
        assert_eq!(created.status, "created");
        assert!(created.logs.is_empty());
        assert!(created.rows.is_empty());

        let mut db = NativeUsageDb::open_internal(file.clone(), at).unwrap();
        db.write(
            vec![
                NativeUsageRowInput {
                    key: "k:claude:1".to_string(),
                    source: "log".to_string(),
                    agent_id: "claude-code".to_string(),
                    session_id: Some("s1".to_string()),
                    project: Some("/repo".to_string()),
                    model: "claude-opus-5-5-high".to_string(),
                    at,
                    input: 1000.0,
                    output: 200.0,
                    reasoning: None,
                    cache_read: 500.0,
                    cache_write: 0.0,
                    cache_write_hour: 0.0,
                    turn: 1,
                    model_turn: None,
                    cost: None,
                    copied: None,
                    usage_unknown: None,
                },
                NativeUsageRowInput {
                    key: "k:codex:1".to_string(),
                    source: "kettu".to_string(),
                    agent_id: "codex".to_string(),
                    session_id: Some("s2".to_string()),
                    project: Some("/repo".to_string()),
                    model: "non-existent-model-xyz".to_string(),
                    at,
                    input: 300.0,
                    output: 50.0,
                    reasoning: None,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    cache_write_hour: 0.0,
                    turn: 1,
                    model_turn: None,
                    cost: Some(0.05),
                    copied: None,
                    usage_unknown: None,
                },
            ],
            None,
            None,
            at,
        )
        .unwrap();
        db.close(Some(true));

        let stats = UsageReadStatsTask {
            file: file.clone(),
            now_ms: at,
        }
        .compute()
        .unwrap();
        assert_eq!(stats.status, "ok");
        assert!(stats.logs.is_empty());
        assert_eq!(stats.rows.len(), 2);
        let claude = stats
            .rows
            .iter()
            .find(|r| r.agent_id == "claude-code" && r.source == "log")
            .unwrap();
        assert_eq!(claude.rows, 1.0);
        assert_eq!(claude.first, (quarter_of(at) * QUARTER_MS) as f64);
        assert_eq!(claude.last, ((quarter_of(at) + 1) * QUARTER_MS) as f64);

        let mut sources = HashMap::new();
        sources.insert("claude-code".to_string(), "log".to_string());
        let totals = UsageReadTotalsTask {
            file,
            from: day_start,
            to: day_end,
            sources,
            now_ms: at,
        }
        .compute()
        .unwrap();
        assert_eq!(totals.status, "ok");
        assert!(totals.logs.is_empty());
        assert_eq!(totals.rows.len(), 1);
        assert_eq!(totals.rows[0].agent_id, "claude-code");
        assert_eq!(totals.rows[0].input, 1000.0);
        assert_eq!(totals.rows[0].output, 200.0);
        assert_eq!(totals.rows[0].requests, 1.0);
        assert!(totals.rows[0].cost.is_some());
    }

    #[test]
    fn async_read_upgrades_v10_schema_and_leaves_newer_schema_untouched() {
        let dir = TestTempDir::new("kettu-usage-async-schema");
        let at = 1_797_588_000_000.0;
        let day_start = 1_797_552_000_000.0;
        let day_end = 1_797_638_400_000.0;

        let v10_file = dir.path("v10.db");
        {
            let conn = Connection::open(&v10_file).unwrap();
            conn.execute_batch(SCHEMA_SQL).unwrap();
            conn.execute_batch(
                "ALTER TABLE usage DROP COLUMN usage_unknown;
                 ALTER TABLE buckets DROP COLUMN unknown_requests;
                 PRAGMA user_version = 10;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO buckets (
                   quarter, source, agent_id, model, project, reported, rows,
                   input, output, reasoning, cache_read, cache_write, cache_write_1h,
                   turns, cost, model_turns
                 ) VALUES (?, 'log', 'claude-code', 'claude-opus-5-5-high', '/repo', 0, 2,
                           500, 100, 0, 0, 0, 0, 1, 0, 1)",
                params![quarter_of(at)],
            )
            .unwrap();
        }

        let stats = UsageReadStatsTask {
            file: v10_file.clone(),
            now_ms: at,
        }
        .compute()
        .unwrap();
        assert_eq!(stats.status, "ok");
        assert!(stats.logs.is_empty());
        assert_eq!(stats.rows.len(), 1);
        assert_eq!(stats.rows[0].agent_id, "claude-code");
        assert_eq!(stats.rows[0].rows, 2.0);
        let upgraded_version = {
            let conn = Connection::open(&v10_file).unwrap();
            pragma_i64(&conn, "user_version").unwrap()
        };
        assert_eq!(upgraded_version, SCHEMA_VERSION);

        let mut sources = HashMap::new();
        sources.insert("claude-code".to_string(), "log".to_string());
        let totals = UsageReadTotalsTask {
            file: v10_file,
            from: day_start,
            to: day_end,
            sources: sources.clone(),
            now_ms: at,
        }
        .compute()
        .unwrap();
        assert_eq!(totals.status, "ok");
        assert_eq!(totals.rows.len(), 1);
        assert_eq!(totals.rows[0].input, 500.0);

        let newer_file = dir.path("newer.db");
        let newer_version = SCHEMA_VERSION + 1;
        {
            let conn = Connection::open(&newer_file).unwrap();
            conn.execute_batch(&format!("PRAGMA user_version = {newer_version};"))
                .unwrap();
        }
        let newer_stats = UsageReadStatsTask {
            file: newer_file.clone(),
            now_ms: at,
        }
        .compute()
        .unwrap();
        assert_eq!(newer_stats.status, "newer");
        assert!(newer_stats.rows.is_empty());
        assert_eq!(newer_stats.logs.len(), 1);
        assert_eq!(newer_stats.logs[0].level, "warn");
        assert!(
            newer_stats.logs[0]
                .message
                .contains("newer than this app understands")
        );

        let newer_totals = UsageReadTotalsTask {
            file: newer_file.clone(),
            from: day_start,
            to: day_end,
            sources,
            now_ms: at,
        }
        .compute()
        .unwrap();
        assert_eq!(newer_totals.status, "newer");
        assert!(newer_totals.rows.is_empty());
        assert_eq!(newer_totals.logs.len(), 1);
        assert_eq!(newer_totals.logs[0].level, "warn");
        let kept_version = {
            let conn = Connection::open(&newer_file).unwrap();
            pragma_i64(&conn, "user_version").unwrap()
        };
        assert_eq!(kept_version, newer_version);
    }

    #[test]
    fn async_read_recovers_corrupt_db_and_rejects_unavailable_or_unopenable() {
        let dir = TestTempDir::new("kettu-usage-async-corrupt");
        let at = 1_797_588_000_000.0;
        let day_start = 1_797_552_000_000.0;
        let day_end = 1_797_638_400_000.0;

        let corrupt_file = dir.path("corrupt.db");
        fs::write(&corrupt_file, b"not a sqlite database").unwrap();
        let recovered = UsageReadStatsTask {
            file: corrupt_file.clone(),
            now_ms: at,
        }
        .compute()
        .unwrap();
        assert_eq!(recovered.status, "recovered");
        assert!(recovered.rows.is_empty());
        assert_eq!(recovered.logs.len(), 1);
        assert_eq!(recovered.logs[0].level, "error");
        assert!(recovered.logs[0].message.contains("damaged"));
        let backup = format!("{corrupt_file}.corrupt-{}", format_corrupt_stamp(at as i64));
        assert_eq!(fs::read(&backup).unwrap(), b"not a sqlite database");

        let after_recovery = UsageReadTotalsTask {
            file: corrupt_file,
            from: day_start,
            to: day_end,
            sources: HashMap::new(),
            now_ms: at,
        }
        .compute()
        .unwrap();
        assert_eq!(after_recovery.status, "ok");
        assert!(after_recovery.logs.is_empty());
        assert!(after_recovery.rows.is_empty());

        let blocked_file = dir.path("blocked.db");
        fs::write(&blocked_file, b"not a sqlite database").unwrap();
        fs::create_dir(format!("{blocked_file}-shm")).unwrap();
        let blocked_stats_err = UsageReadStatsTask {
            file: blocked_file.clone(),
            now_ms: at,
        }
        .compute()
        .unwrap_err();
        assert!(blocked_stats_err.reason.contains("recovery failed"));
        let blocked_totals_err = UsageReadTotalsTask {
            file: blocked_file,
            from: day_start,
            to: day_end,
            sources: HashMap::new(),
            now_ms: at,
        }
        .compute()
        .unwrap_err();
        assert!(blocked_totals_err.reason.contains("recovery failed"));

        let dir_as_db = dir.path("folder-as-db");
        fs::create_dir(&dir_as_db).unwrap();
        assert!(
            UsageReadStatsTask {
                file: dir_as_db.clone(),
                now_ms: at,
            }
            .compute()
            .is_err()
        );
        assert!(
            UsageReadTotalsTask {
                file: dir_as_db,
                from: day_start,
                to: day_end,
                sources: HashMap::new(),
                now_ms: at,
            }
            .compute()
            .is_err()
        );
    }
}
