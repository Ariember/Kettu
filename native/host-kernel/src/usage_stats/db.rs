//! Native SQLite usage database owned by the usage worker thread.
//! Handles schema v1..v8 migrations, corruption recovery, embedded model pricing,
//! transactional row upserts with `keeps_newer` deduplication and quarter-hour
//! bucket accounting, time-window/clock-zone/drill-down summaries, per-turn
//! usage lookups, and bounded incremental freelist reclamation.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};

use crate::file_io::platform::{move_file_new, os_error_code};
use crate::usage_records::common::normalize_model;
use crate::usage_stats::attribution::NativeAgentTokenParts;
use crate::usage_stats::pricing::{
    KeepsNewerFields, NativeTurnUsage, TurnCostRow, build_turn_usage_core,
    is_agy_placeholder_model, keeps_newer_core, parse_turn_entry_id_str, price_catalog, price_for,
    resolve_static_agy_placeholder,
};

pub(crate) const SCHEMA_VERSION: i64 = 8;
pub(crate) const QUARTER_MS: i64 = 900_000;
const QUARTERS_A_DAY: i64 = 96;

const SQLITE_CORRUPT: i32 = 11;
const SQLITE_NOTADB: i32 = 26;
const AUTO_VACUUM_INCREMENTAL: i64 = 2;
const INCREMENTAL_VACUUM_PAGES: i64 = 500;
const WRITE_RECLAIM_ROW_INTERVAL: usize = 500;
const WRITE_RECLAIM_MIN_FREELIST: i64 = 64;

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
    cost        REAL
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
    WHEN COALESCE(p.model, pd.model) IS NOT NULL THEN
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
    ELSE 0 END) AS cache_saved
";

const FILTER_WHERE_SQL: &str = "
  WHERE b.quarter >= ? AND b.quarter < ?
    AND (? IS NULL OR b.model = ?)
    AND (? IS NULL OR b.project IN (SELECT value FROM json_each(?)))
";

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
    fn from_row(row: &rusqlite::Row<'_>, offset: usize) -> Self {
        Self {
            requests: read_f64(row, offset),
            turns: read_f64(row, offset + 1),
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
    source: String,
    agent_id: String,
    model: String,
    project: Option<String>,
    at: i64,
    input: i64,
    output: i64,
    reasoning: Option<i64>,
    cache_read: i64,
    cache_write: i64,
    cache_write_1h: i64,
    turn: i64,
    cost: Option<f64>,
}

fn fill_prices(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS prices (
          model TEXT PRIMARY KEY,
          input REAL NOT NULL,
          output REAL NOT NULL,
          cache_read REAL NOT NULL,
          cache_write REAL NOT NULL,
          cache_write_1h REAL
        )",
    )?;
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
    cost: Option<f64>,
}

fn apply_bucket(conn: &Connection, delta: &BucketDelta<'_>, sign: i64) -> rusqlite::Result<()> {
    let quarter = quarter_of(delta.at as f64);
    let proj = delta.project.unwrap_or("");
    let reported: i64 = if delta.cost.is_some() { 1 } else { 0 };
    let cost_val = match delta.cost {
        Some(c) if c != 0.0 => (sign as f64) * c,
        _ => 0.0,
    };
    let mut add_stmt = conn.prepare_cached(
        "INSERT INTO buckets (quarter, source, agent_id, model, project, reported, rows, input, output, \
           reasoning, cache_read, cache_write, cache_write_1h, turns, cost) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (quarter, source, agent_id, model, project, reported) DO UPDATE SET \
           rows = rows + excluded.rows, \
           input = input + excluded.input, \
           output = output + excluded.output, \
           reasoning = reasoning + excluded.reasoning, \
           cache_read = cache_read + excluded.cache_read, \
           cache_write = cache_write + excluded.cache_write, \
           cache_write_1h = cache_write_1h + excluded.cache_write_1h, \
           turns = turns + excluded.turns, \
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
    ])?;
    if sign < 0 {
        let mut drop_stmt = conn.prepare_cached(
            "DELETE FROM buckets \
             WHERE quarter = ? AND source = ? AND agent_id = ? AND model = ? AND project = ? AND reported = ? \
               AND rows <= 0",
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
    pub cost: Option<f64>,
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

impl NativeUsageDb {
    fn open_internal(file: String, now_ms: f64) -> Result<Self> {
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
        if let Err(err) = store.connect() {
            if !is_corrupt_sqlite(&err) {
                return Err(Error::from_reason(sqlite_error_reason(&err)));
            }
            let msg = sqlite_error_reason(&err);
            store.recover(&msg, now_ms as i64)?;
        }
        Ok(store)
    }

    fn connect(&mut self) -> rusqlite::Result<()> {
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
        let known = fill_prices(&conn)?;
        self.known_models = known;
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
                match self.connect() {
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

    #[napi]
    pub fn write(
        &mut self,
        rows: Vec<NativeUsageRowInput>,
        cursor: Option<NativeFileCursorInput>,
        now_ms: f64,
    ) -> Result<u32> {
        let Some(conn) = self.conn.as_ref() else {
            return Ok(0);
        };
        let res = (|| -> rusqlite::Result<usize> {
            let mut changed = 0usize;
            let transaction = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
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

                let existing: Option<StoredUsageRow> = {
                    let mut stmt = conn.prepare_cached(
                        "SELECT source, agent_id, model, project, at, input, output, \
                           reasoning, cache_read, cache_write, cache_write_1h, turn, cost \
                         FROM usage WHERE key = ?",
                    )?;
                    let mut q = stmt.query(params![&row.key])?;
                    q.next()?.map(|r| StoredUsageRow {
                        source: read_str(r, 0),
                        agent_id: read_str(r, 1),
                        model: read_str(r, 2),
                        project: read_opt_str(r, 3),
                        at: r.get::<_, i64>(4).unwrap_or(0),
                        input: r.get::<_, i64>(5).unwrap_or(0),
                        output: r.get::<_, i64>(6).unwrap_or(0),
                        reasoning: r.get::<_, Option<i64>>(7).unwrap_or(None),
                        cache_read: r.get::<_, i64>(8).unwrap_or(0),
                        cache_write: r.get::<_, i64>(9).unwrap_or(0),
                        cache_write_1h: r.get::<_, i64>(10).unwrap_or(0),
                        turn: r.get::<_, i64>(11).unwrap_or(0),
                        cost: read_opt_f64(r, 12),
                    })
                };

                let Some(previous) = existing else {
                    let mut ins = conn.prepare_cached(
                        "INSERT INTO usage (key, source, agent_id, session_id, project, model, at, input, output, \
                           reasoning, cache_read, cache_write, cache_write_1h, turn, cost) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    )?;
                    ins.execute(params![
                        &row.key,
                        &row.source,
                        &row.agent_id,
                        row.session_id.as_deref(),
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
                    ])?;
                    apply_bucket(
                        conn,
                        &BucketDelta {
                            source: &row.source,
                            agent_id: &row.agent_id,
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
                            cost,
                        },
                        1,
                    )?;
                    changed += 1;
                    continue;
                };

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
                if !agent_changed && !keeps_newer_core(&prev_fields, &next_fields) {
                    continue;
                }

                let mut upd = conn.prepare_cached(
                    "UPDATE usage SET agent_id = ?, session_id = ?, project = ?, model = ?, at = ?, \
                       input = ?, output = ?, reasoning = ?, cache_read = ?, cache_write = ?, \
                       cache_write_1h = ?, turn = ?, cost = ? \
                     WHERE key = ?",
                )?;
                upd.execute(params![
                    next_agent_id,
                    row.session_id.as_deref(),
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
                    &row.key,
                ])?;
                apply_bucket(
                    conn,
                    &BucketDelta {
                        source: &previous.source,
                        agent_id: &previous.agent_id,
                        model: &previous.model,
                        project: previous.project.as_deref(),
                        at: previous.at,
                        input: previous.input,
                        output: previous.output,
                        reasoning: previous.reasoning,
                        cache_read: previous.cache_read,
                        cache_write: previous.cache_write,
                        cache_write_1h: previous.cache_write_1h,
                        turn: previous.turn,
                        cost: previous.cost,
                    },
                    -1,
                )?;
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
            let model_param = filter.as_ref().and_then(|f| f.model.as_deref());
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
                        model_param,
                        model_param,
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
                        raw_rows.push((quarter, agent_id, Parts::from_row(row, 3)));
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
                        raw_rows.push((quarter, agent_id, Parts::from_row(row, 3)));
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
            {
                let mut push_model = |row: &rusqlite::Row<'_>| {
                    let agent_id = read_str(row, 0);
                    let source = read_str(row, 1);
                    if !counts(&agent_id, &source) {
                        return;
                    }
                    let model = read_str(row, 2);
                    let p = Parts::from_row(row, 3);
                    models.push(NativeModelUsage {
                        agent_id,
                        model,
                        input: p.input,
                        output: p.output,
                        reasoning: p.reasoning,
                        cache_read: p.cache_read,
                        cache_write: p.cache_write,
                        requests: p.requests,
                        turns: p.turns,
                        cost: p.cost,
                        unpriced_tokens: p.unpriced_tokens,
                        cache_saved: p.cache_saved,
                    });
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
                        model_param,
                        model_param,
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
                    let p = Parts::from_row(row, 3);
                    let key = format!("{agent_id}\n{}", project.as_deref().unwrap_or(""));
                    if let Some(&idx) = proj_map.get(&key) {
                        let existing = &mut projects[idx];
                        existing.input += p.input;
                        existing.output += p.output;
                        existing.reasoning += p.reasoning;
                        existing.cache_read += p.cache_read;
                        existing.cache_write += p.cache_write;
                        existing.requests += p.requests;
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
                        model_param,
                        model_param,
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
                        let p = Parts::from_row(row, 3);
                        let key = (hour, agent_id.clone());
                        if let Some(&idx) = hour_map.get(&key) {
                            let existing = &mut hours[idx];
                            existing.input += p.input;
                            existing.output += p.output;
                            existing.reasoning += p.reasoning;
                            existing.cache_read += p.cache_read;
                            existing.cache_write += p.cache_write;
                            existing.requests += p.requests;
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
                                turns: p.turns,
                                cost: p.cost,
                                unpriced_tokens: p.unpriced_tokens,
                                cache_saved: p.cache_saved,
                            });
                        }
                    };
                    if filtered {
                        let sql = format!(
                            "SELECT ((b.quarter + CAST(? AS INTEGER)) % {QUARTERS_A_DAY}) / 4 AS hour, \
                               b.agent_id, b.source, {SUMS_SQL} \
                             FROM buckets b {PRICE_JOIN_SQL} {FILTER_WHERE_SQL} \
                             GROUP BY hour, b.agent_id, b.source"
                        );
                        let mut stmt = conn.prepare_cached(&sql)?;
                        let mut rows = stmt.query(params![
                            offset_quarters,
                            a,
                            b,
                            model_param,
                            model_param,
                            projects_flag,
                            projects_json.as_deref(),
                        ])?;
                        while let Some(row) = rows.next()? {
                            push_hour(row);
                        }
                    } else {
                        let sql = format!(
                            "SELECT ((b.quarter + CAST(? AS INTEGER)) % {QUARTERS_A_DAY}) / 4 AS hour, \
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
                let p = Parts::from_row(row, 2);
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
                "SELECT agent_id, source, SUM(rows) AS rows, MIN(quarter) AS first, MAX(quarter) AS last \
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
                conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)"),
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
                        cost: None,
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
                        cost: Some(0.05),
                    },
                ],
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
}
