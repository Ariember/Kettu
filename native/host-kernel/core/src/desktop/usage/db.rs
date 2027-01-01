//! Pure-Rust transactional read-write SQLite store for `<profile>/state/usage.db`
//! with exact schema v11 compatibility with `native/host-kernel/src/usage_stats/db.rs`.
//!
//! Handles v11 creation, `keeps_newer` record deduplication, quarter-hour bucket
//! accounting, Claude Code cross-session `kin` / `totals` gap settling, `hidden-gap:`
//! mirroring, cursor persistence, `remove_logs`, and `clear_record`.
//!
//! Outdated schemas (`1..10`), newer schemas (`> 11`), corrupt databases, and
//! symlink/reparse/hardlink paths fail closed BEFORE any mutation.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::pricing::{KeepsNewerFields, canonical_model, is_unresolved_model, keeps_newer};
use super::scan::stream::unknown::{Observation, SPIKE_MIN, detect};
use super::{
    QUARTER_MS, SCHEMA_VERSION, harness_of, has_real_table, is_symlink_or_reparse,
    verify_buckets_schema,
};

const GAP_PREFIX: &str = "claude-gap:";
const HIDDEN_PREFIX: &str = "hidden-gap:";
const ZERO_OUTPUT_MIN: i64 = 10_000;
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

const AUX_TABLES_SQL: &str = "
  CREATE TABLE IF NOT EXISTS cursors (
    id        TEXT PRIMARY KEY,
    agent_id  TEXT NOT NULL,
    size      INTEGER NOT NULL,
    mtime_ns  INTEGER NOT NULL,
    offset    INTEGER NOT NULL,
    tail      INTEGER,
    state     TEXT,
    seen_at   INTEGER NOT NULL
  ) STRICT;
  CREATE INDEX IF NOT EXISTS cursors_by_agent ON cursors (agent_id);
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

const SELECT_USAGE_COLS: &str = "key, source, agent_id, session_id, project, model, at, input, \
    output, reasoning, cache_read, cache_write, cache_write_1h, turn, cost, model_turn, usage_unknown";

#[derive(Debug, Clone)]
pub(super) struct UsageRowInput {
    pub(super) key: String,
    pub(super) source: String,
    pub(super) agent_id: String,
    pub(super) session_id: Option<String>,
    pub(super) project: Option<String>,
    pub(super) model: String,
    pub(super) at: i64,
    pub(super) input: i64,
    pub(super) output: i64,
    pub(super) reasoning: Option<i64>,
    pub(super) cache_read: i64,
    pub(super) cache_write: i64,
    pub(super) cache_write_1h: i64,
    pub(super) turn: i64,
    pub(super) model_turn: Option<i64>,
    pub(super) cost: Option<f64>,
    pub(super) copied: bool,
    pub(super) usage_unknown: bool,
}

#[derive(Debug, Clone)]
pub(super) struct FileCursorInput {
    pub(super) id: String,
    pub(super) agent_id: String,
    pub(super) size: u64,
    pub(super) mtime_ns: i128,
    pub(super) offset: u64,
    pub(super) tail: Option<u32>,
    pub(super) state: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct FileCursor {
    #[allow(dead_code)]
    pub(super) id: String,
    pub(super) agent_id: String,
    pub(super) size: u64,
    pub(super) mtime_ns: i128,
    pub(super) offset: u64,
    pub(super) tail: Option<u32>,
    pub(super) state: Option<String>,
}

impl FileCursor {
    pub(super) fn unchanged(&self, size: u64, mtime_ns: i128) -> bool {
        self.size == size && self.mtime_ns == mtime_ns
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ModelTotalInput {
    pub(super) model: String,
    pub(super) input: i64,
    pub(super) output: i64,
    #[serde(rename = "cacheRead")]
    pub(super) cache_read: i64,
    #[serde(rename = "cacheWrite")]
    pub(super) cache_write: i64,
    #[serde(rename = "cacheWrite1h")]
    pub(super) cache_write_1h: i64,
}

#[derive(Debug, Clone)]
pub(super) struct RunningTotalInput {
    pub(super) seq: i64,
    pub(super) at: i64,
    pub(super) until: Option<i64>,
    pub(super) start: Option<i64>,
    pub(super) base: bool,
    pub(super) models: Vec<ModelTotalInput>,
}

#[derive(Debug, Clone)]
pub(super) struct SessionTotalsInput {
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) project: Option<String>,
    pub(super) whole: bool,
    pub(super) next: Option<i64>,
    pub(super) totals: Vec<RunningTotalInput>,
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

impl ModelTotalInput {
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
    models: Vec<ModelTotalInput>,
}

fn sanitize_row_cost(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v >= 0.0)
}

fn quarter_of(at_ms: i64) -> i64 {
    at_ms.div_euclid(QUARTER_MS)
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

fn read_opt_f64(row: &rusqlite::Row<'_>, idx: usize) -> Option<f64> {
    match row.get_ref(idx) {
        Ok(ValueRef::Integer(i)) => Some(i as f64),
        Ok(ValueRef::Real(f)) => Some(f),
        _ => None,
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

fn has_extra_hardlinks(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.nlink() > 1
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

fn check_safe_dir_or_missing(path: &Path) -> Result<bool, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_dir() {
                return Err("request_failed");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

fn check_safe_file_or_missing(path: &Path) -> Result<Option<u64>, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || has_extra_hardlinks(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_file() {
                return Err("request_failed");
            }
            Ok(Some(meta.len()))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err("request_failed"),
    }
}

/// Validates `<profile>/state/usage.db` and its sidecars before any read-write mutation.
/// Returns `Ok((db_path, exists))` when safe to open locally.
pub(super) fn preflight_rw_db_path(profile: &Path) -> Result<(PathBuf, bool), &'static str> {
    if profile.as_os_str().is_empty() || !profile.is_absolute() {
        return Err("invalid_request");
    }
    let profile_exists = check_safe_dir_or_missing(profile)?;
    let state_dir = profile.join("state");
    let state_exists = if profile_exists {
        check_safe_dir_or_missing(&state_dir)?
    } else {
        false
    };
    let db_path = state_dir.join("usage.db");
    if !state_exists {
        return Ok((db_path, false));
    }

    let wal = check_safe_file_or_missing(&state_dir.join("usage.db-wal"))?;
    let shm = check_safe_file_or_missing(&state_dir.join("usage.db-shm"))?;
    let journal = check_safe_file_or_missing(&state_dir.join("usage.db-journal"))?;
    let main_len = check_safe_file_or_missing(&db_path)?;

    match main_len {
        None => {
            if wal.is_some() || shm.is_some() || journal.is_some() {
                return Err("request_failed");
            }
            Ok((db_path, false))
        }
        Some(0) => Err("request_failed"),
        Some(_) => {
            if journal.is_some_and(|n| n > 0) {
                return Err("request_failed");
            }
            // Verify schema version read-only BEFORE opening read-write so outdated/newer/corrupt
            // databases fail closed with zero local side effects.
            let ro = super::open_readonly_db(&db_path)?;
            drop(ro);
            Ok((db_path, true))
        }
    }
}

pub(super) struct UsageStore {
    conn: Connection,
    writes_since_reclaim: usize,
}

impl UsageStore {
    /// Opens `<profile>/state/usage.db` read-write, creating a brand-new v11 schema if missing
    /// (when `create_if_missing` is true). Any outdated, newer, corrupt, or symlinked DB returns
    /// an explicit domain error BEFORE any filesystem or database mutation.
    pub(super) fn open(
        profile: &Path,
        create_if_missing: bool,
    ) -> Result<Option<Self>, &'static str> {
        let (db_path, exists) = preflight_rw_db_path(profile)?;
        if !exists && !create_if_missing {
            return Ok(None);
        }

        if !exists {
            let state_dir = profile.join("state");
            if !state_dir.exists() {
                fs::create_dir_all(&state_dir).map_err(|_| "request_failed")?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o700));
                }
            }
        }

        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let conn = Connection::open_with_flags(&db_path, flags).map_err(|_| "request_failed")?;
        conn.execute_batch("PRAGMA busy_timeout = 1000; PRAGMA trusted_schema = OFF;")
            .map_err(|_| "request_failed")?;

        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|_| "request_failed")?;

        if version == 0 {
            conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL;")
                .map_err(|_| "request_failed")?;
            conn.execute_batch(&format!(
                "BEGIN IMMEDIATE; {SCHEMA_SQL} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
            ))
            .map_err(|_| "request_failed")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&db_path, fs::Permissions::from_mode(0o600));
            }
        } else if version == SCHEMA_VERSION {
            if !has_real_table(&conn, "usage")? || !has_real_table(&conn, "buckets")? {
                return Err("request_failed");
            }
            verify_buckets_schema(&conn)?;
            conn.execute_batch(AUX_TABLES_SQL)
                .map_err(|_| "request_failed")?;
        } else {
            return Err("unsupported_version");
        }

        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
            .map_err(|_| "request_failed")?;

        Ok(Some(Self {
            conn,
            writes_since_reclaim: 0,
        }))
    }

    pub(super) fn cursor(&self, id: &str) -> Result<Option<FileCursor>, &'static str> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, agent_id, size, mtime_ns, offset, tail, state FROM cursors WHERE id = ?1",
            )
            .map_err(|_| "request_failed")?;
        let mut rows = stmt.query(params![id]).map_err(|_| "request_failed")?;
        let Some(row) = rows.next().map_err(|_| "request_failed")? else {
            return Ok(None);
        };
        let size = row.get::<_, i64>(2).unwrap_or(0).max(0) as u64;
        let mtime_ns = i128::from(row.get::<_, i64>(3).unwrap_or(0));
        let offset = row.get::<_, i64>(4).unwrap_or(0).max(0) as u64;
        let tail = match row.get_ref(5).map_err(|_| "request_failed")? {
            ValueRef::Integer(i) => Some(i as u32),
            _ => None,
        };
        Ok(Some(FileCursor {
            id: read_str(row, 0),
            agent_id: read_str(row, 1),
            size,
            mtime_ns,
            offset,
            tail,
            state: read_opt_str(row, 6),
        }))
    }

    pub(super) fn write_batch(
        &mut self,
        rows: &[UsageRowInput],
        cursor: Option<&FileCursorInput>,
        totals: Option<&SessionTotalsInput>,
        now_ms: i64,
    ) -> Result<usize, &'static str> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| "request_failed")?;
        let mut changed = 0usize;

        if let Some(read) = totals {
            write_totals(&tx, read).map_err(|_| "request_failed")?;
        }

        for row in rows {
            let cost = sanitize_row_cost(row.cost);
            let turn = row.turn;
            let model_turn = row.model_turn.unwrap_or(row.turn);

            let existing: Option<StoredUsageRow> = {
                let sql = format!("SELECT {SELECT_USAGE_COLS} FROM usage WHERE key = ?1");
                let mut stmt = tx.prepare_cached(&sql).map_err(|_| "request_failed")?;
                let mut q = stmt
                    .query(params![&row.key])
                    .map_err(|_| "request_failed")?;
                q.next()
                    .map_err(|_| "request_failed")?
                    .map(StoredUsageRow::from_row)
            };

            let Some(previous) = existing else {
                let inserted = StoredUsageRow {
                    key: row.key.clone(),
                    source: row.source.clone(),
                    agent_id: row.agent_id.clone(),
                    session_id: row.session_id.clone(),
                    project: row.project.clone(),
                    model: row.model.clone(),
                    at: row.at,
                    input: row.input,
                    output: row.output,
                    reasoning: row.reasoning,
                    cache_read: row.cache_read,
                    cache_write: row.cache_write,
                    cache_write_1h: row.cache_write_1h,
                    turn,
                    model_turn,
                    usage_unknown: row.usage_unknown,
                    cost,
                };
                insert_stored_row(&tx, &inserted).map_err(|_| "request_failed")?;
                unsettle_row(&tx, &row.agent_id, row.session_id.as_deref(), &row.key)
                    .map_err(|_| "request_failed")?;
                changed += 1;
                continue;
            };

            place_copy(&tx, &previous, row).map_err(|_| "request_failed")?;

            let next_agent_id = if previous.source == "log" && row.source == "log" {
                row.agent_id.as_str()
            } else {
                previous.agent_id.as_str()
            };
            let agent_changed = next_agent_id != previous.agent_id;
            let prev_fields = KeepsNewerFields {
                model: &previous.model,
                input: previous.input,
                output: previous.output,
                reasoning: previous.reasoning,
                cache_read: previous.cache_read,
                cache_write: previous.cache_write,
                cache_write_1h: previous.cache_write_1h,
                cost: previous.cost,
            };
            let next_fields = KeepsNewerFields {
                model: &row.model,
                input: row.input,
                output: row.output,
                reasoning: row.reasoning,
                cache_read: row.cache_read,
                cache_write: row.cache_write,
                cache_write_1h: row.cache_write_1h,
                cost,
            };
            let same_counts = previous.output == row.output
                && previous.cache_write_1h == row.cache_write_1h
                && previous
                    .input
                    .saturating_add(previous.reasoning.unwrap_or(0))
                    .saturating_add(previous.cache_read)
                    .saturating_add(previous.cache_write)
                    == row
                        .input
                        .saturating_add(row.reasoning.unwrap_or(0))
                        .saturating_add(row.cache_read)
                        .saturating_add(row.cache_write);
            let newly_unknown = !previous.usage_unknown && row.usage_unknown && same_counts;
            let newly_attributed = previous.project.is_none()
                && row.project.is_some()
                && same_counts
                && (is_unresolved_model(&previous.model) || !is_unresolved_model(&row.model))
                && (previous.cost.is_none() || cost.is_some());
            if !agent_changed
                && !newly_unknown
                && !newly_attributed
                && !keeps_newer(&prev_fields, &next_fields)
            {
                continue;
            }

            unsettle_row(&tx, &row.agent_id, row.session_id.as_deref(), &row.key)
                .map_err(|_| "request_failed")?;
            let next_session_id = if row.copied || row.source != "log" {
                row.session_id.as_deref()
            } else {
                previous.session_id.as_deref().or(row.session_id.as_deref())
            };
            let mut upd = tx
                .prepare_cached(
                    "UPDATE usage SET agent_id = ?1, session_id = ?2, project = ?3, model = ?4, \
                       at = ?5, input = ?6, output = ?7, reasoning = ?8, cache_read = ?9, \
                       cache_write = ?10, cache_write_1h = ?11, turn = ?12, cost = ?13, \
                       model_turn = ?14, usage_unknown = ?15 \
                     WHERE key = ?16",
                )
                .map_err(|_| "request_failed")?;
            upd.execute(params![
                next_agent_id,
                next_session_id,
                row.project.as_deref(),
                &row.model,
                row.at,
                row.input,
                row.output,
                row.reasoning,
                row.cache_read,
                row.cache_write,
                row.cache_write_1h,
                turn,
                cost,
                model_turn,
                row.usage_unknown,
                &row.key,
            ])
            .map_err(|_| "request_failed")?;
            apply_bucket(&tx, &BucketDelta::from(&previous), -1).map_err(|_| "request_failed")?;
            apply_bucket(
                &tx,
                &BucketDelta {
                    source: &previous.source,
                    agent_id: next_agent_id,
                    model: &row.model,
                    project: row.project.as_deref(),
                    at: row.at,
                    input: row.input,
                    output: row.output,
                    reasoning: row.reasoning,
                    cache_read: row.cache_read,
                    cache_write: row.cache_write,
                    cache_write_1h: row.cache_write_1h,
                    turn,
                    model_turn,
                    usage_unknown: row.usage_unknown,
                    cost,
                },
                1,
            )
            .map_err(|_| "request_failed")?;
            changed += 1;
        }

        if let Some(c) = cursor {
            let mtime_i64 = i64::try_from(c.mtime_ns).unwrap_or(i64::MAX);
            let mut put_cursor = tx
                .prepare_cached(
                    "INSERT INTO cursors (id, agent_id, size, mtime_ns, offset, tail, state, seen_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
                     ON CONFLICT (id) DO UPDATE SET \
                       agent_id = excluded.agent_id, \
                       size = excluded.size, \
                       mtime_ns = excluded.mtime_ns, \
                       offset = excluded.offset, \
                       tail = excluded.tail, \
                       state = excluded.state, \
                       seen_at = excluded.seen_at",
                )
                .map_err(|_| "request_failed")?;
            put_cursor
                .execute(params![
                    &c.id,
                    &c.agent_id,
                    c.size as i64,
                    mtime_i64,
                    c.offset as i64,
                    c.tail.map(i64::from),
                    c.state.as_deref(),
                    now_ms,
                ])
                .map_err(|_| "request_failed")?;
        }

        tx.commit().map_err(|_| "request_failed")?;

        if changed > 0 {
            self.writes_since_reclaim += changed;
            if self.writes_since_reclaim >= WRITE_RECLAIM_ROW_INTERVAL {
                self.writes_since_reclaim = 0;
                let freelist: i64 = self
                    .conn
                    .query_row("PRAGMA freelist_count", [], |r| r.get(0))
                    .unwrap_or(0);
                if freelist >= WRITE_RECLAIM_MIN_FREELIST {
                    let _ = reclaim_conn(&self.conn, INCREMENTAL_VACUUM_PAGES);
                }
            }
        }
        Ok(changed)
    }

    pub(super) fn settle_hidden(&mut self, agent_id: &str) -> Result<usize, &'static str> {
        let has_log: bool = {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT 1 FROM usage WHERE source = 'log' AND agent_id = ?1 \
                       AND key NOT GLOB 'claude-gap:*' AND key NOT GLOB 'hidden-gap:*' LIMIT 1",
                )
                .map_err(|_| "request_failed")?;
            stmt.query(params![agent_id])
                .map_err(|_| "request_failed")?
                .next()
                .map_err(|_| "request_failed")?
                .is_some()
        };
        if !has_log {
            return Ok(0);
        }

        let mut hidden: Vec<StoredUsageRow> = Vec::new();
        {
            let sql = format!(
                "SELECT {SELECT_USAGE_COLS} FROM usage WHERE source = 'kettu' AND agent_id = ?1"
            );
            let mut stmt = self
                .conn
                .prepare_cached(&sql)
                .map_err(|_| "request_failed")?;
            let mut rows = stmt
                .query(params![agent_id])
                .map_err(|_| "request_failed")?;
            while let Some(r) = rows.next().map_err(|_| "request_failed")? {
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
        if !leaves_no_log(agent_id) {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT DISTINCT session_id FROM usage WHERE source = 'log' AND agent_id = ?1 \
                       AND key NOT GLOB 'hidden-gap:*' \
                       AND session_id IN (SELECT session_id FROM usage WHERE source = 'kettu' AND agent_id = ?2)",
                )
                .map_err(|_| "request_failed")?;
            let mut rows = stmt
                .query(params![agent_id, agent_id])
                .map_err(|_| "request_failed")?;
            while let Some(r) = rows.next().map_err(|_| "request_failed")? {
                if let Some(sid) = read_opt_str(r, 0) {
                    logged.insert(sid);
                }
            }
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| "request_failed")?;
        let mut changed = 0usize;
        for row in hidden {
            let key = format!("{HIDDEN_PREFIX}{}", row.key);
            let shown: Option<StoredUsageRow> = {
                let sql = format!("SELECT {SELECT_USAGE_COLS} FROM usage WHERE key = ?1");
                let mut stmt = tx.prepare_cached(&sql).map_err(|_| "request_failed")?;
                let mut q = stmt.query(params![&key]).map_err(|_| "request_failed")?;
                q.next()
                    .map_err(|_| "request_failed")?
                    .map(StoredUsageRow::from_row)
            };
            let in_log = row
                .session_id
                .as_deref()
                .is_some_and(|sid| logged.contains(sid));
            if in_log == shown.is_none() {
                continue;
            }
            if let Some(prev) = shown {
                remove_stored_row(&tx, &prev).map_err(|_| "request_failed")?;
            } else {
                let inserted = StoredUsageRow {
                    key,
                    source: "log".to_owned(),
                    turn: 0,
                    model_turn: 0,
                    ..row
                };
                insert_stored_row(&tx, &inserted).map_err(|_| "request_failed")?;
            }
            changed += 1;
        }
        tx.commit().map_err(|_| "request_failed")?;
        Ok(changed)
    }

    pub(super) fn settle_all(&mut self) -> Result<usize, &'static str> {
        let mut total_changed = 0usize;
        loop {
            let (changed, more) = self.settle_batch(40)?;
            total_changed += changed;
            if !more {
                break;
            }
        }
        Ok(total_changed)
    }

    fn settle_batch(&mut self, limit: usize) -> Result<(usize, bool), &'static str> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| "request_failed")?;
        let mut changed = 0usize;
        let mut done = 0usize;
        let mut agents = Vec::new();
        {
            let mut stmt = tx
                .prepare_cached("SELECT DISTINCT agent_id FROM unsettled")
                .map_err(|_| "request_failed")?;
            let mut rows = stmt.query([]).map_err(|_| "request_failed")?;
            while let Some(r) = rows.next().map_err(|_| "request_failed")? {
                agents.push(read_str(r, 0));
            }
        }
        for agent_id in agents {
            if done >= limit {
                break;
            }
            let has_log: bool = {
                let mut stmt = tx
                    .prepare_cached(
                        "SELECT 1 FROM usage WHERE source = 'log' AND agent_id = ?1 \
                           AND key NOT GLOB 'claude-gap:*' AND key NOT GLOB 'hidden-gap:*' LIMIT 1",
                    )
                    .map_err(|_| "request_failed")?;
                stmt.query(params![&agent_id])
                    .map_err(|_| "request_failed")?
                    .next()
                    .map_err(|_| "request_failed")?
                    .is_some()
            };
            if !has_log {
                continue;
            }
            let mut sessions = Vec::new();
            {
                let mut stmt = tx
                    .prepare_cached("SELECT session_id FROM unsettled WHERE agent_id = ?1 LIMIT ?2")
                    .map_err(|_| "request_failed")?;
                let mut rows = stmt
                    .query(params![&agent_id, (limit - done) as i64])
                    .map_err(|_| "request_failed")?;
                while let Some(r) = rows.next().map_err(|_| "request_failed")? {
                    sessions.push(read_str(r, 0));
                }
            }
            for session_id in sessions {
                changed +=
                    settle_session(&tx, &session_id, &agent_id).map_err(|_| "request_failed")?;
                let mut del = tx
                    .prepare_cached("DELETE FROM unsettled WHERE session_id = ?1")
                    .map_err(|_| "request_failed")?;
                del.execute(params![&session_id])
                    .map_err(|_| "request_failed")?;
                done += 1;
            }
        }
        tx.commit().map_err(|_| "request_failed")?;
        Ok((changed, done >= limit))
    }

    pub(super) fn remove_logs(
        &mut self,
        agent_id: &str,
        include_added: bool,
    ) -> Result<(), &'static str> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| "request_failed")?;
        let mut deleted = 0usize;
        deleted += tx
            .execute(
                "DELETE FROM usage WHERE source = 'log' AND agent_id = ?1",
                params![agent_id],
            )
            .map_err(|_| "request_failed")?;
        deleted += tx
            .execute(
                "DELETE FROM buckets WHERE source = 'log' AND agent_id = ?1",
                params![agent_id],
            )
            .map_err(|_| "request_failed")?;
        deleted += tx
            .execute("DELETE FROM cursors WHERE agent_id = ?1", params![agent_id])
            .map_err(|_| "request_failed")?;
        tx.execute("DELETE FROM totals WHERE agent_id = ?1", params![agent_id])
            .map_err(|_| "request_failed")?;
        if harness_of(agent_id) == "claude-code" {
            tx.execute(
                "INSERT OR IGNORE INTO unsettled (session_id, agent_id) \
                 SELECT DISTINCT session_id, agent_id FROM usage \
                 WHERE source = 'kettu' AND agent_id = ?1 AND session_id IS NOT NULL",
                params![agent_id],
            )
            .map_err(|_| "request_failed")?;
        }
        if include_added && !agent_id.contains('~') {
            let prefix = format!("{agent_id}~%");
            deleted += tx
                .execute(
                    "DELETE FROM usage WHERE source = 'log' AND agent_id LIKE ?1",
                    params![&prefix],
                )
                .map_err(|_| "request_failed")?;
            deleted += tx
                .execute(
                    "DELETE FROM buckets WHERE source = 'log' AND agent_id LIKE ?1",
                    params![&prefix],
                )
                .map_err(|_| "request_failed")?;
            deleted += tx
                .execute(
                    "DELETE FROM cursors WHERE agent_id LIKE ?1",
                    params![&prefix],
                )
                .map_err(|_| "request_failed")?;
            tx.execute(
                "DELETE FROM totals WHERE agent_id LIKE ?1",
                params![&prefix],
            )
            .map_err(|_| "request_failed")?;
            if agent_id == "claude-code" {
                tx.execute(
                    "INSERT OR IGNORE INTO unsettled (session_id, agent_id) \
                     SELECT DISTINCT session_id, agent_id FROM usage \
                     WHERE source = 'kettu' AND agent_id LIKE ?1 AND session_id IS NOT NULL",
                    params![&prefix],
                )
                .map_err(|_| "request_failed")?;
            }
        }
        tx.commit().map_err(|_| "request_failed")?;
        if deleted > 0 {
            let _ = reclaim_conn(&self.conn, INCREMENTAL_VACUUM_PAGES);
        }
        Ok(())
    }

    pub(super) fn clear_record(&mut self) -> Result<(), &'static str> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| "request_failed")?;
        let mut deleted = 0usize;
        tx.execute(
            "INSERT OR IGNORE INTO unsettled (session_id, agent_id) \
             SELECT DISTINCT session_id, agent_id FROM usage \
             WHERE source = 'log' AND key >= 'claude' AND key < 'claudf' \
               AND key GLOB 'claude-gap:*'",
            [],
        )
        .map_err(|_| "request_failed")?;
        let mut hidden_rows = Vec::new();
        {
            let sql =
                format!("SELECT {SELECT_USAGE_COLS} FROM usage WHERE key GLOB 'hidden-gap:*'");
            let mut stmt = tx.prepare_cached(&sql).map_err(|_| "request_failed")?;
            let mut rows = stmt.query([]).map_err(|_| "request_failed")?;
            while let Some(r) = rows.next().map_err(|_| "request_failed")? {
                hidden_rows.push(StoredUsageRow::from_row(r));
            }
        }
        for row in hidden_rows {
            remove_stored_row(&tx, &row).map_err(|_| "request_failed")?;
        }
        deleted += tx
            .execute("DELETE FROM usage WHERE source = 'kettu'", [])
            .map_err(|_| "request_failed")?;
        deleted += tx
            .execute("DELETE FROM buckets WHERE source = 'kettu'", [])
            .map_err(|_| "request_failed")?;
        tx.commit().map_err(|_| "request_failed")?;
        if deleted > 0 {
            let _ = reclaim_conn(&self.conn, INCREMENTAL_VACUUM_PAGES);
        }
        let _ = self.settle_all()?;
        Ok(())
    }

    pub(super) fn checkpoint_passive(&self) {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE)");
    }
}

fn reclaim_conn(conn: &Connection, pages: i64) -> rusqlite::Result<()> {
    let auto_vacuum: i64 = conn.query_row("PRAGMA auto_vacuum", [], |r| r.get(0))?;
    let before: i64 = conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    if auto_vacuum == AUTO_VACUUM_INCREMENTAL && before > 0 {
        let count = pages.max(1);
        let mut stmt = conn.prepare(&format!("PRAGMA incremental_vacuum({count})"))?;
        let mut rows = stmt.query([])?;
        while rows.next()?.is_some() {}
    }
    Ok(())
}

fn apply_bucket(conn: &Connection, delta: &BucketDelta<'_>, sign: i64) -> rusqlite::Result<()> {
    let quarter = quarter_of(delta.at);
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
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17) \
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
             WHERE quarter = ?1 AND source = ?2 AND agent_id = ?3 AND model = ?4 AND project = ?5 AND reported = ?6 \
               AND rows <= 0 AND unknown_requests <= 0",
        )?;
        drop_stmt.execute(params![
            quarter,
            delta.source,
            delta.agent_id,
            delta.model,
            proj,
            reported,
        ])?;
    }
    Ok(())
}

fn insert_stored_row(conn: &Connection, row: &StoredUsageRow) -> rusqlite::Result<()> {
    let cost = sanitize_row_cost(row.cost);
    let mut ins = conn.prepare_cached(
        "INSERT INTO usage (key, source, agent_id, session_id, project, model, at, input, output, \
           reasoning, cache_read, cache_write, cache_write_1h, turn, cost, model_turn, usage_unknown) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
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
    let mut del = conn.prepare_cached("DELETE FROM usage WHERE key = ?1")?;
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
    let mut stmt = conn
        .prepare_cached("INSERT OR IGNORE INTO unsettled (session_id, agent_id) VALUES (?1, ?2)")?;
    stmt.execute(params![sid, agent_id])?;
    Ok(())
}

fn place_copy(
    conn: &Connection,
    previous: &StoredUsageRow,
    row: &UsageRowInput,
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
    if row.copied {
        let mut mov = conn.prepare_cached("UPDATE usage SET session_id = ?1 WHERE key = ?2")?;
        mov.execute(params![row_sid, &row.key])?;
        let mut drop_kin =
            conn.prepare_cached("DELETE FROM kin WHERE session_id = ?1 AND other = ?2")?;
        drop_kin.execute(params![row_sid, prev_sid])?;
        unsettle_row(conn, &previous.agent_id, Some(prev_sid), &previous.key)?;
    } else {
        let mut add_kin =
            conn.prepare_cached("INSERT OR IGNORE INTO kin (session_id, other) VALUES (?1, ?2)")?;
        add_kin.execute(params![row_sid, prev_sid])?;
    }
    unsettle_row(conn, &row.agent_id, Some(row_sid), &row.key)
}

fn write_totals(conn: &Connection, read: &SessionTotalsInput) -> rusqlite::Result<()> {
    if read.whole {
        let mut drop_stmt = conn.prepare_cached("DELETE FROM totals WHERE session_id = ?1")?;
        drop_stmt.execute(params![&read.session_id])?;
    } else if let Some(next_at) = read.next {
        let mut close_stmt = conn.prepare_cached(
            "UPDATE totals SET until = ?1 WHERE session_id = ?2 AND until IS NULL",
        )?;
        close_stmt.execute(params![next_at, &read.session_id])?;
    }
    let mut put_stmt = conn.prepare_cached(
        "INSERT OR REPLACE INTO totals \
           (session_id, seq, agent_id, project, at, until, start, base, models) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    for total in &read.totals {
        let models_json = serde_json::to_string(&total.models).unwrap_or_else(|_| "[]".to_owned());
        put_stmt.execute(params![
            &read.session_id,
            total.seq,
            &read.agent_id,
            read.project.as_deref(),
            total.at,
            total.until,
            total.start,
            i64::from(total.base),
            models_json,
        ])?;
    }
    let mut unsettle_stmt = conn
        .prepare_cached("INSERT OR IGNORE INTO unsettled (session_id, agent_id) VALUES (?1, ?2)")?;
    unsettle_stmt.execute(params![&read.session_id, &read.agent_id])?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Claude Code gap reconciliation & unknown spike marking
// ---------------------------------------------------------------------------

fn row_context(row: &StoredUsageRow) -> f64 {
    row.input as f64 + row.cache_read as f64 + row.cache_write as f64
}

fn gap_is_unknown(row: &StoredUsageRow, messages: &[StoredUsageRow], has_unknown: bool) -> bool {
    if row.output == 0
        && (row.input >= ZERO_OUTPUT_MIN || (has_unknown && (row.input > 0 || row.cache_read > 0)))
    {
        return true;
    }
    if !has_unknown || row.input < SPIKE_MIN || row.cache_read != 0 || row.cache_write != 0 {
        return false;
    }
    let model = canonical_model(&row.model);
    let mut any: f64 = 0.0;
    let mut same: f64 = 0.0;
    for known in messages.iter().filter(|msg| !msg.usage_unknown) {
        let tokens = row_context(known);
        any = any.max(tokens);
        if canonical_model(&known.model) == model {
            same = same.max(tokens);
        }
    }
    let baseline = if same > 0.0 { same } else { any };
    baseline > 0.0 && row.input as f64 > baseline * 2.0
}

fn mark_unknown_messages(
    conn: &Connection,
    messages: &mut [StoredUsageRow],
) -> rusqlite::Result<usize> {
    let flags = detect(messages, |row| Observation {
        model: &row.model,
        at: row.at,
        input: row.input,
        cache_read: row.cache_read,
        cache_write: row.cache_write,
        unknown: row.usage_unknown,
    });
    let mut changed = 0usize;
    for (row, flag) in messages.iter_mut().zip(flags) {
        if !flag || row.usage_unknown {
            continue;
        }
        conn.prepare_cached("UPDATE usage SET usage_unknown = 1 WHERE key = ?1")?
            .execute(params![&row.key])?;
        let mut delta = BucketDelta::from(&*row);
        apply_bucket(conn, &delta, -1)?;
        delta.usage_unknown = true;
        apply_bucket(conn, &delta, 1)?;
        row.usage_unknown = true;
        changed += 1;
    }
    Ok(changed)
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
                result_idx.insert(model.to_owned(), idx);
                result.push((model.to_owned(), GapParts::default()));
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
    now: &[ModelTotalInput],
    before: &[ModelTotalInput],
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
            source: "log".to_owned(),
            agent_id: agent_id.to_owned(),
            session_id: Some(session_id.to_owned()),
            project: project.map(str::to_owned),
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
                row.usage_unknown = gap_is_unknown(&row, messages, has_unknown);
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
                Some(prev) => prev.until.is_some_and(|u| at >= u),
                None => total.start.is_none_or(|s| at >= s),
            };
            let before_end = total.until.is_none_or(|u| at < u);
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
                row.usage_unknown = gap_is_unknown(&row, messages, has_unknown);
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

fn settle_session(conn: &Connection, session_id: &str, agent_id: &str) -> rusqlite::Result<usize> {
    let mut stored: HashMap<String, StoredUsageRow> = HashMap::new();
    let mut messages: Vec<StoredUsageRow> = Vec::new();
    {
        let sql = format!(
            "SELECT {SELECT_USAGE_COLS} FROM usage \
             WHERE source = 'log' AND key >= 'claude' AND key < 'claudf' AND session_id = ?1"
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
        let mut stmt = conn.prepare_cached("SELECT other FROM kin WHERE session_id = ?1")?;
        let mut rows = stmt.query(params![session_id])?;
        while let Some(r) = rows.next()? {
            kin_ids.push(read_str(r, 0));
        }
    }
    if !kin_ids.is_empty() {
        let sql = format!(
            "SELECT {SELECT_USAGE_COLS} FROM usage \
             WHERE source = 'log' AND key >= 'claude' AND key < 'claudf' AND session_id = ?1"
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
            "SELECT {SELECT_USAGE_COLS} FROM usage WHERE source = 'kettu' AND session_id = ?1"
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

    let mut session_agent = agent_id.to_owned();
    let mut session_project: Option<String> = None;
    let mut totals: Vec<StoredRunningTotal> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT seq, agent_id, project, at, until, start, base, models \
             FROM totals WHERE session_id = ?1",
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
            let models: Vec<ModelTotalInput> =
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

    let mut changed = mark_unknown_messages(conn, &mut messages)?;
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
            remove_stored_row(conn, &prev)?;
        }
        insert_stored_row(conn, &row)?;
        changed += 1;
    }
    for (_, row) in stored {
        remove_stored_row(conn, &row)?;
        changed += 1;
    }
    Ok(changed)
}
