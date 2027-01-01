use super::*;
use crate::desktop::entries::read_column;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

const MAX_SCAN_ENTRIES: usize = 10_000;
const MAX_SESSION_JSON_BYTES: usize = 4 * 1024 * 1024;

pub(super) const EMPTY_STORED_SESSION_JSON: &str = r#"{"title":null,"config":[],"commands":[],"usage":null,"subagent":null,"context":null,"sideChat":null,"speed":null,"lastRequest":null,"turnCache":null}"#;

const THREADS_V1_SQL: &str = r#"
CREATE TABLE threads (
  session_id     TEXT PRIMARY KEY,
  agent_id       TEXT NOT NULL,
  acp_session_id TEXT NOT NULL,
  session_json   TEXT NOT NULL,
  next_pos       INTEGER NOT NULL,
  updated_at     INTEGER NOT NULL
) STRICT;
CREATE TABLE entries (
  session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
  pos        INTEGER NOT NULL,
  turn       INTEGER NOT NULL,
  entry_id   TEXT NOT NULL,
  kind       TEXT NOT NULL,
  json       TEXT NOT NULL,
  PRIMARY KEY (session_id, pos)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX entries_by_id ON entries (session_id, entry_id);
CREATE INDEX entries_by_kind ON entries (session_id, kind, pos);
CREATE TABLE blobs (
  session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
  hash       TEXT NOT NULL,
  mime       TEXT NOT NULL,
  data       BLOB NOT NULL,
  PRIMARY KEY (session_id, hash)
) STRICT, WITHOUT ROWID;
"#;

fn migration_sql(target_version: i64) -> Option<&'static str> {
    match target_version {
        2 => Some(
            r#"
CREATE TABLE artifacts (
  id         TEXT PRIMARY KEY,
  project    TEXT NOT NULL,
  title      TEXT NOT NULL,
  head       INTEGER NOT NULL,
  session_id TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
) STRICT;
CREATE INDEX artifacts_by_project ON artifacts (project, updated_at);
CREATE TABLE artifact_versions (
  artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
  n           INTEGER NOT NULL,
  hash        TEXT NOT NULL,
  size        INTEGER NOT NULL,
  pages       INTEGER NOT NULL,
  author      TEXT,
  note        TEXT,
  created_at  INTEGER NOT NULL,
  PRIMARY KEY (artifact_id, n)
) STRICT, WITHOUT ROWID;
"#,
        ),
        3 => Some(
            r#"
CREATE TABLE routine_runs (
  routine_id TEXT NOT NULL,
  seq        INTEGER NOT NULL,
  run_id     TEXT NOT NULL,
  session_id TEXT,
  status     TEXT NOT NULL,
  json       TEXT NOT NULL,
  PRIMARY KEY (routine_id, seq)
) STRICT, WITHOUT ROWID;
CREATE UNIQUE INDEX routine_runs_by_id ON routine_runs (run_id);
"#,
        ),
        4 => Some(
            r#"
CREATE TABLE outline_titles (
  session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
  pos        INTEGER NOT NULL,
  title      TEXT NOT NULL,
  PRIMARY KEY (session_id, pos)
) STRICT, WITHOUT ROWID;
"#,
        ),
        5 => Some(
            r#"
CREATE TABLE artifact_files (
  artifact_id TEXT NOT NULL,
  n           INTEGER NOT NULL,
  path        TEXT NOT NULL,
  hash        TEXT NOT NULL,
  size        INTEGER NOT NULL,
  PRIMARY KEY (artifact_id, n, path),
  FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX artifact_files_by_hash ON artifact_files (hash);
INSERT INTO artifact_files (artifact_id, n, path, hash, size)
  SELECT artifact_id, n, 'index.html', hash, size FROM artifact_versions;
ALTER TABLE artifact_versions DROP COLUMN hash;
"#,
        ),
        6 => Some(
            r#"
CREATE TABLE artifact_threads (
  artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
  id          TEXT NOT NULL,
  anchor      TEXT NOT NULL,
  created_at  INTEGER NOT NULL,
  resolved_at INTEGER,
  sent_at     INTEGER,
  sent_to     TEXT,
  PRIMARY KEY (artifact_id, id)
) STRICT, WITHOUT ROWID;
CREATE TABLE artifact_comments (
  artifact_id TEXT NOT NULL,
  thread_id   TEXT NOT NULL,
  n           INTEGER NOT NULL,
  person      TEXT NOT NULL,
  session_id  TEXT,
  body        TEXT NOT NULL,
  created_at  INTEGER NOT NULL,
  PRIMARY KEY (artifact_id, thread_id, n),
  FOREIGN KEY (artifact_id, thread_id)
    REFERENCES artifact_threads (artifact_id, id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
"#,
        ),
        7 => Some(
            r#"
CREATE TABLE artifact_runtime (
  artifact_id  TEXT NOT NULL,
  n            INTEGER NOT NULL,
  capabilities TEXT NOT NULL,
  runtime      INTEGER NOT NULL,
  PRIMARY KEY (artifact_id, n),
  FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE artifact_data (
  artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
  collection  TEXT NOT NULL,
  doc_id      TEXT NOT NULL,
  json        TEXT NOT NULL,
  size        INTEGER NOT NULL,
  version     INTEGER NOT NULL,
  updated_at  INTEGER NOT NULL,
  PRIMARY KEY (artifact_id, collection, doc_id)
) STRICT, WITHOUT ROWID;
CREATE TABLE artifact_data_totals (
  artifact_id TEXT PRIMARY KEY REFERENCES artifacts (id) ON DELETE CASCADE,
  bytes       INTEGER NOT NULL,
  seq         INTEGER NOT NULL
) STRICT;
CREATE TABLE artifact_consents (
  artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
  capability  TEXT NOT NULL,
  granted_at  INTEGER NOT NULL,
  PRIMARY KEY (artifact_id, capability)
) STRICT, WITHOUT ROWID;
"#,
        ),
        8 => Some(
            r#"
CREATE TABLE artifact_types (
  artifact_id TEXT NOT NULL,
  n           INTEGER NOT NULL,
  type        TEXT NOT NULL,
  format      INTEGER NOT NULL,
  PRIMARY KEY (artifact_id, n),
  FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
"#,
        ),
        9 => Some(
            r#"
CREATE TABLE workflow_tasks (
  task_id      TEXT PRIMARY KEY,
  project_path TEXT NOT NULL,
  status       TEXT NOT NULL,
  updated_at   INTEGER NOT NULL,
  json         TEXT NOT NULL
) STRICT, WITHOUT ROWID;
"#,
        ),
        10 => Some(
            r#"
CREATE TABLE origins (
  session_id TEXT NOT NULL,
  seq        INTEGER NOT NULL,
  text       TEXT NOT NULL,
  json       TEXT NOT NULL,
  PRIMARY KEY (session_id, seq)
) STRICT, WITHOUT ROWID;
INSERT INTO origins (session_id, seq, text, json)
  SELECT e.session_id, e.pos,
    COALESCE((SELECT group_concat(json_extract(part.value, '$.text'), char(10))
      FROM json_each(e.json, '$.content') AS part
      WHERE json_extract(part.value, '$.type') = 'text'), ''),
    json_remove(e.json, '$.kind', '$.id', '$.content', '$.at', '$.steered')
  FROM threads t CROSS JOIN entries e INDEXED BY entries_by_kind
    ON e.session_id = t.session_id AND e.kind = 'user'
  WHERE json_extract(e.json, '$.from') IS NOT NULL
    OR json_extract(e.json, '$.device') IS NOT NULL
    OR json_extract(e.json, '$.approval') IS NOT NULL
    OR json_extract(e.json, '$.kettu') IS NOT NULL;
"#,
        ),
        11 => Some(
            r#"
CREATE TABLE set_aside (
  session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
  pos        INTEGER NOT NULL,
  entry_id   TEXT NOT NULL,
  json       TEXT NOT NULL,
  PRIMARY KEY (session_id, pos)
) STRICT, WITHOUT ROWID;
"#,
        ),
        12 => Some(
            r#"
ALTER TABLE artifacts ADD COLUMN seen INTEGER;
UPDATE artifacts SET seen = head;
"#,
        ),
        13 => Some(
            r#"
UPDATE threads SET session_json = json_set(session_json, '$.usage.tokens.input',
  json_extract(session_json, '$.usage.tokens.input') - (CASE
    WHEN COALESCE(json_extract(session_json, '$.usage.tokens.cacheRead'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheWrite'), 0) = 0
      OR json_extract(session_json, '$.usage.tokens.total') IN (
        COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.output'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheRead'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheWrite'), 0),
        COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.output'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheRead'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheWrite'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.thought'), 0)) THEN 0
    WHEN COALESCE(json_extract(session_json, '$.usage.tokens.cacheRead'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheWrite'), 0) <= COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0)
      AND json_extract(session_json, '$.usage.tokens.total') IN (
        COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.output'), 0) + 0,
        COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.output'), 0) + 0 + COALESCE(json_extract(session_json, '$.usage.tokens.thought'), 0)) THEN COALESCE(json_extract(session_json, '$.usage.tokens.cacheRead'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheWrite'), 0)
    WHEN COALESCE(json_extract(session_json, '$.usage.tokens.cacheRead'), 0) <= COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0)
      AND json_extract(session_json, '$.usage.tokens.total') IN (
        COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.output'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheWrite'), 0),
        COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.output'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheWrite'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.thought'), 0)) THEN COALESCE(json_extract(session_json, '$.usage.tokens.cacheRead'), 0)
    WHEN COALESCE(json_extract(session_json, '$.usage.tokens.cacheWrite'), 0) <= COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0)
      AND json_extract(session_json, '$.usage.tokens.total') IN (
        COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.output'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheRead'), 0),
        COALESCE(json_extract(session_json, '$.usage.tokens.input'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.output'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.cacheRead'), 0) + COALESCE(json_extract(session_json, '$.usage.tokens.thought'), 0)) THEN COALESCE(json_extract(session_json, '$.usage.tokens.cacheWrite'), 0)
    ELSE 0 END))
WHERE json_type(session_json, '$.usage.tokens') = 'object';
UPDATE routine_runs SET json = json_set(json, '$.usage.input',
  json_extract(json, '$.usage.input') - (CASE
    WHEN COALESCE(json_extract(json, '$.usage.cacheRead'), 0) + COALESCE(json_extract(json, '$.usage.cacheWrite'), 0) = 0
      OR json_extract(json, '$.usage.total') IN (
        COALESCE(json_extract(json, '$.usage.input'), 0) + COALESCE(json_extract(json, '$.usage.output'), 0) + COALESCE(json_extract(json, '$.usage.cacheRead'), 0) + COALESCE(json_extract(json, '$.usage.cacheWrite'), 0),
        COALESCE(json_extract(json, '$.usage.input'), 0) + COALESCE(json_extract(json, '$.usage.output'), 0) + COALESCE(json_extract(json, '$.usage.cacheRead'), 0) + COALESCE(json_extract(json, '$.usage.cacheWrite'), 0) + COALESCE(json_extract(json, '$.usage.thought'), 0)) THEN 0
    WHEN COALESCE(json_extract(json, '$.usage.cacheRead'), 0) + COALESCE(json_extract(json, '$.usage.cacheWrite'), 0) <= COALESCE(json_extract(json, '$.usage.input'), 0)
      AND json_extract(json, '$.usage.total') IN (
        COALESCE(json_extract(json, '$.usage.input'), 0) + COALESCE(json_extract(json, '$.usage.output'), 0) + 0,
        COALESCE(json_extract(json, '$.usage.input'), 0) + COALESCE(json_extract(json, '$.usage.output'), 0) + 0 + COALESCE(json_extract(json, '$.usage.thought'), 0)) THEN COALESCE(json_extract(json, '$.usage.cacheRead'), 0) + COALESCE(json_extract(json, '$.usage.cacheWrite'), 0)
    WHEN COALESCE(json_extract(json, '$.usage.cacheRead'), 0) <= COALESCE(json_extract(json, '$.usage.input'), 0)
      AND json_extract(json, '$.usage.total') IN (
        COALESCE(json_extract(json, '$.usage.input'), 0) + COALESCE(json_extract(json, '$.usage.output'), 0) + COALESCE(json_extract(json, '$.usage.cacheWrite'), 0),
        COALESCE(json_extract(json, '$.usage.input'), 0) + COALESCE(json_extract(json, '$.usage.output'), 0) + COALESCE(json_extract(json, '$.usage.cacheWrite'), 0) + COALESCE(json_extract(json, '$.usage.thought'), 0)) THEN COALESCE(json_extract(json, '$.usage.cacheRead'), 0)
    WHEN COALESCE(json_extract(json, '$.usage.cacheWrite'), 0) <= COALESCE(json_extract(json, '$.usage.input'), 0)
      AND json_extract(json, '$.usage.total') IN (
        COALESCE(json_extract(json, '$.usage.input'), 0) + COALESCE(json_extract(json, '$.usage.output'), 0) + COALESCE(json_extract(json, '$.usage.cacheRead'), 0),
        COALESCE(json_extract(json, '$.usage.input'), 0) + COALESCE(json_extract(json, '$.usage.output'), 0) + COALESCE(json_extract(json, '$.usage.cacheRead'), 0) + COALESCE(json_extract(json, '$.usage.thought'), 0)) THEN COALESCE(json_extract(json, '$.usage.cacheWrite'), 0)
    ELSE 0 END))
WHERE json_type(json, '$.usage') = 'object';
"#,
        ),
        14 => Some(
            r#"
ALTER TABLE artifacts ADD COLUMN owner_account_id TEXT;
CREATE INDEX artifacts_by_owner ON artifacts (owner_account_id);
"#,
        ),
        15 => Some(
            r#"
ALTER TABLE artifact_comments ADD COLUMN sent_at INTEGER;
ALTER TABLE artifact_comments ADD COLUMN sent_to TEXT;
UPDATE artifact_comments
SET
  sent_at = (
    SELECT t.sent_at
    FROM artifact_threads t
    WHERE t.artifact_id = artifact_comments.artifact_id
      AND t.id = artifact_comments.thread_id
  ),
  sent_to = (
    SELECT t.sent_to
    FROM artifact_threads t
    WHERE t.artifact_id = artifact_comments.artifact_id
      AND t.id = artifact_comments.thread_id
  )
WHERE session_id IS NULL
  AND EXISTS (
    SELECT 1 FROM artifact_threads t
    WHERE t.artifact_id = artifact_comments.artifact_id
      AND t.id = artifact_comments.thread_id
      AND t.sent_at IS NOT NULL
  );
UPDATE artifact_comments
SET
  sent_at = (
    SELECT a.created_at
    FROM artifact_comments a
    WHERE a.artifact_id = artifact_comments.artifact_id
      AND a.thread_id = artifact_comments.thread_id
      AND a.session_id IS NOT NULL
      AND a.n > artifact_comments.n
    ORDER BY a.n ASC
    LIMIT 1
  ),
  sent_to = (
    SELECT a.session_id
    FROM artifact_comments a
    WHERE a.artifact_id = artifact_comments.artifact_id
      AND a.thread_id = artifact_comments.thread_id
      AND a.session_id IS NOT NULL
      AND a.n > artifact_comments.n
    ORDER BY a.n ASC
    LIMIT 1
  )
WHERE session_id IS NULL
  AND sent_at IS NULL
  AND EXISTS (
    SELECT 1 FROM artifact_comments a
    WHERE a.artifact_id = artifact_comments.artifact_id
      AND a.thread_id = artifact_comments.thread_id
      AND a.session_id IS NOT NULL
      AND a.n > artifact_comments.n
  );
"#,
        ),
        16 => Some(
            r#"
CREATE TABLE autofix_watches (
  pr_url TEXT PRIMARY KEY,
  project_path TEXT NOT NULL,
  owner TEXT NOT NULL,
  repo TEXT NOT NULL,
  number INTEGER NOT NULL,
  head_branch TEXT NOT NULL,
  base_branch TEXT NOT NULL,
  phase TEXT NOT NULL,
  last_head_sha TEXT,
  last_review_id TEXT,
  last_trigger_digest TEXT,
  pushed_sha TEXT,
  fail_count INTEGER NOT NULL DEFAULT 0,
  attempt_count INTEGER NOT NULL DEFAULT 0,
  halt_reason TEXT,
  summary TEXT,
  session_id TEXT,
  worktree_isolated INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX idx_autofix_project ON autofix_watches(project_path);
CREATE INDEX idx_autofix_phase ON autofix_watches(phase);
"#,
        ),
        17 => Some(
            r#"
CREATE TABLE maintenance_state (
  key        TEXT PRIMARY KEY,
  value      TEXT NOT NULL,
  updated_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
"#,
        ),
        18 => Some(
            r#"
ALTER TABLE artifact_threads ADD COLUMN changed_at INTEGER;
ALTER TABLE artifact_threads ADD COLUMN changed_by TEXT;
ALTER TABLE artifact_threads ADD COLUMN batch_id TEXT;
ALTER TABLE artifact_threads ADD COLUMN before_version INTEGER;
ALTER TABLE artifact_threads ADD COLUMN after_version INTEGER;
ALTER TABLE artifact_versions ADD COLUMN batch_id TEXT;
CREATE TABLE artifact_comment_batches (
  artifact_id         TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
  id                  TEXT NOT NULL,
  sent_by             TEXT NOT NULL,
  session_id          TEXT NOT NULL,
  note                TEXT,
  before_version      INTEGER NOT NULL,
  after_version       INTEGER,
  status              TEXT NOT NULL,
  created_at          INTEGER NOT NULL,
  ended_at            INTEGER,
  review_dismissed_at INTEGER,
  PRIMARY KEY (artifact_id, id)
) STRICT, WITHOUT ROWID;
CREATE INDEX artifact_comment_batches_by_session
  ON artifact_comment_batches (session_id, status);
CREATE TABLE artifact_comment_batch_items (
  artifact_id     TEXT NOT NULL,
  batch_id        TEXT NOT NULL,
  seq             INTEGER NOT NULL,
  thread_id       TEXT NOT NULL,
  outcome         TEXT NOT NULL,
  changed_version INTEGER,
  updated_at      INTEGER NOT NULL,
  PRIMARY KEY (artifact_id, batch_id, thread_id),
  FOREIGN KEY (artifact_id, batch_id)
    REFERENCES artifact_comment_batches (artifact_id, id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
"#,
        ),
        19 => Some("ALTER TABLE artifact_comments ADD COLUMN sent_batch_id TEXT;"),
        20 => Some(
            r#"
ALTER TABLE entries ADD COLUMN json_zstd BLOB;
CREATE TABLE IF NOT EXISTS blob_refs (
  session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
  hash       TEXT NOT NULL,
  mime       TEXT NOT NULL,
  size       INTEGER NOT NULL,
  PRIMARY KEY (session_id, hash)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS blob_refs_by_hash ON blob_refs (hash);
"#,
        ),
        _ => None,
    }
}

pub(super) fn is_valid_blob_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn probe_threads_db(profile: &Path) -> ResultOf<Option<(PathBuf, fs::Metadata)>> {
    let db_entry = probe_rel_entry(profile, &["state", "threads.db"])?;
    let wal_entry = probe_rel_entry(profile, &["state", "threads.db-wal"])?;
    let shm_entry = probe_rel_entry(profile, &["state", "threads.db-shm"])?;
    let journal_entry = probe_rel_entry(profile, &["state", "threads.db-journal"])?;
    for sidecar in [&wal_entry, &shm_entry, &journal_entry] {
        if let Some((_, meta)) = sidecar
            && !meta.is_file()
        {
            return Err("host_start_failed");
        }
    }
    let Some((db_path, db_meta)) = db_entry else {
        if wal_entry.is_some() || shm_entry.is_some() || journal_entry.is_some() {
            return Err("host_start_failed");
        }
        return Ok(None);
    };
    if !db_meta.is_file() {
        return Err("host_start_failed");
    }
    if let Some((_, jmeta)) = journal_entry
        && jmeta.len() > 0
    {
        return Err(FAILED);
    }
    Ok(Some((db_path, db_meta)))
}

pub(super) fn open_threads_read(profile: &Path) -> ResultOf<Option<Connection>> {
    let Some((db_path, db_meta)) = probe_threads_db(profile)? else {
        return Ok(None);
    };
    let _guard = open_safe_regular_file(&db_path, &db_meta)?;
    drop(_guard);
    let conn = open_db_readonly(&db_path)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| FAILED)?;
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", params![], |row| row.get(0))
        .map_err(|_| FAILED)?;
    if user_version == 0 && !table_exists(&conn, "threads")? {
        return Ok(None);
    }
    if !(1..=THREAD_DB_SCHEMA_VERSION).contains(&user_version) {
        return Err(FAILED);
    }
    Ok(Some(conn))
}

pub(super) fn open_threads_write(profile: &Path) -> ResultOf<Option<Connection>> {
    let Some((db_path, db_meta)) = probe_threads_db(profile)? else {
        return Ok(None);
    };
    let _guard = open_safe_regular_file(&db_path, &db_meta)?;
    drop(_guard);
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let mut conn = Connection::open_with_flags(&db_path, flags).map_err(|_| FAILED)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| FAILED)?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| FAILED)?;
    ensure_writable_schema(&mut conn)?;
    Ok(Some(conn))
}

fn ensure_writable_schema(conn: &mut Connection) -> ResultOf<()> {
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", params![], |row| row.get(0))
        .map_err(|_| FAILED)?;
    if user_version == THREAD_DB_SCHEMA_VERSION {
        return Ok(());
    }
    if user_version < 0 || user_version > THREAD_DB_SCHEMA_VERSION {
        return Err(FAILED);
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    let current: i64 = tx
        .query_row("PRAGMA user_version", params![], |row| row.get(0))
        .map_err(|_| FAILED)?;
    if current == THREAD_DB_SCHEMA_VERSION {
        return Ok(());
    }
    if current < 0 || current > THREAD_DB_SCHEMA_VERSION {
        return Err(FAILED);
    }
    if current == 0 {
        if table_exists(&tx, "threads")? {
            return Err(FAILED);
        }
        tx.execute_batch(THREADS_V1_SQL).map_err(|_| FAILED)?;
        for next in 2..=THREAD_DB_SCHEMA_VERSION {
            if let Some(sql) = migration_sql(next) {
                tx.execute_batch(sql).map_err(|_| FAILED)?;
            }
        }
    } else {
        for next in (current + 1)..=THREAD_DB_SCHEMA_VERSION {
            if let Some(sql) = migration_sql(next) {
                tx.execute_batch(sql).map_err(|_| FAILED)?;
            }
        }
    }
    tx.execute_batch(&format!(
        "PRAGMA user_version = {THREAD_DB_SCHEMA_VERSION};"
    ))
    .map_err(|_| FAILED)?;
    tx.commit().map_err(|_| FAILED)?;
    Ok(())
}

pub(super) fn table_exists(conn: &Connection, table: &str) -> ResultOf<bool> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        [table],
        |_| Ok(()),
    )
    .optional()
    .map(|row| row.is_some())
    .map_err(|_| FAILED)
}

pub(super) fn entries_has_json_zstd(conn: &Connection) -> ResultOf<bool> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(entries)")
        .map_err(|_| FAILED)?;
    let mut rows = stmt.query(params![]).map_err(|_| FAILED)?;
    while let Some(row) = rows.next().map_err(|_| FAILED)? {
        let name: String = row.get(1).map_err(|_| FAILED)?;
        if name == "json_zstd" {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Validates a thread's stored `session_json` before any local lifecycle mutation.
/// Returns `Ok(())` when the thread row does not exist yet or is clean and idle.
pub(super) fn check_thread_row_idle(conn: &Connection, session_id: &str) -> ResultOf<()> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT session_json FROM threads WHERE session_id = ?1",
            [session_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| FAILED)?;
    let Some(raw) = raw else {
        return Ok(());
    };
    if raw.len() > MAX_SESSION_JSON_BYTES {
        return Err(FAILED);
    }
    let state: Value = serde_json::from_str(&raw).map_err(|_| FAILED)?;
    if !state.is_object() {
        return Err(FAILED);
    }
    if !state["sideChat"].is_null() || !state["swarm"].is_null() {
        return Err("session_busy");
    }
    for queue in [&state["queue"], &state["pendingInterSession"]] {
        if !queue.is_null() && !queue.as_array().is_some_and(Vec::is_empty) {
            return Err("session_busy");
        }
    }
    Ok(())
}

/// Conservative check for `attachments/sent/` references in threads being deleted.
pub(super) fn has_sent_attachment_refs(
    profile: &Path,
    conn: &Connection,
    session_ids: &[String],
) -> ResultOf<bool> {
    if session_ids.is_empty() {
        return Ok(false);
    }
    let sent_dir = probe_rel_entry(profile, &["attachments", "sent"])?;
    if sent_dir.is_none() {
        return Ok(false);
    }
    let has_zstd = entries_has_json_zstd(conn)?;
    let has_set_aside = table_exists(conn, "set_aside")?;

    let mut thread_stmt = conn
        .prepare("SELECT session_json FROM threads WHERE session_id = ?1")
        .map_err(|_| FAILED)?;
    let entries_sql = if has_zstd {
        "SELECT json, json_zstd FROM entries WHERE session_id = ?1 AND kind = 'user'"
    } else {
        "SELECT json FROM entries WHERE session_id = ?1 AND kind = 'user'"
    };
    let mut entry_stmt = conn.prepare(entries_sql).map_err(|_| FAILED)?;
    let mut aside_stmt = if has_set_aside {
        Some(
            conn.prepare("SELECT json FROM set_aside WHERE session_id = ?1")
                .map_err(|_| FAILED)?,
        )
    } else {
        None
    };

    for sid in session_ids {
        if let Some(session_json) = thread_stmt
            .query_row([sid.as_str()], |r| r.get::<_, String>(0))
            .optional()
            .map_err(|_| FAILED)?
            && session_json.contains("attachments")
        {
            return Ok(true);
        }
        let mut rows = entry_stmt.query([sid.as_str()]).map_err(|_| FAILED)?;
        let mut count = 0usize;
        while let Some(row) = rows.next().map_err(|_| FAILED)? {
            count += 1;
            if count > MAX_SCAN_ENTRIES {
                return Err(FAILED);
            }
            let raw = read_column(row, 0, has_zstd)?;
            if raw.contains("attachments") {
                return Ok(true);
            }
        }
        if let Some(stmt) = aside_stmt.as_mut() {
            let mut aside_rows = stmt.query([sid.as_str()]).map_err(|_| FAILED)?;
            while let Some(row) = aside_rows.next().map_err(|_| FAILED)? {
                let raw: String = row.get(0).map_err(|_| FAILED)?;
                if raw.contains("attachments") {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

pub(super) fn delete_sessions(
    store: &Index<'_>,
    conn: Option<&mut Connection>,
    session_ids: &[String],
) -> ResultOf<()> {
    match conn {
        Some(conn) if !session_ids.is_empty() => {
            remove_threads_inner(store.profile, conn, session_ids, Some(store))
        }
        _ => store.save(),
    }
}

/// Roll back newly created threads that were never published in the index.
pub(super) fn remove_threads(
    profile: &Path,
    conn: &mut Connection,
    session_ids: &[String],
) -> ResultOf<()> {
    remove_threads_inner(profile, conn, session_ids, None)
}

fn remove_threads_inner(
    profile: &Path,
    conn: &mut Connection,
    session_ids: &[String],
    store: Option<&Index<'_>>,
) -> ResultOf<()> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    if store.is_some() {
        for sid in session_ids {
            check_thread_row_idle(&tx, sid)?;
        }
    }
    let has_blob_refs = table_exists(&tx, "blob_refs")?;
    let has_origins = table_exists(&tx, "origins")?;

    let mut external_hashes = HashSet::new();
    if has_blob_refs {
        let mut stmt = tx
            .prepare("SELECT hash FROM blob_refs WHERE session_id = ?1")
            .map_err(|_| FAILED)?;
        for sid in session_ids {
            let mut rows = stmt.query([sid.as_str()]).map_err(|_| FAILED)?;
            while let Some(row) = rows.next().map_err(|_| FAILED)? {
                let hash: String = row.get(0).map_err(|_| FAILED)?;
                if is_valid_blob_hash(&hash) {
                    external_hashes.insert(hash);
                }
            }
        }
    }

    {
        let mut del_thread = tx
            .prepare("DELETE FROM threads WHERE session_id = ?1")
            .map_err(|_| FAILED)?;
        let mut del_origins = if has_origins {
            Some(
                tx.prepare("DELETE FROM origins WHERE session_id = ?1")
                    .map_err(|_| FAILED)?,
            )
        } else {
            None
        };
        for sid in session_ids {
            del_thread.execute([sid.as_str()]).map_err(|_| FAILED)?;
            if let Some(stmt) = del_origins.as_mut() {
                stmt.execute([sid.as_str()]).map_err(|_| FAILED)?;
            }
        }
    }
    if let Some(store) = store {
        store.save_and_commit_sessions(tx)?;
    } else {
        tx.commit().map_err(|_| FAILED)?;
    }

    if has_blob_refs && !external_hashes.is_empty() {
        prune_unreferenced_external_blobs(profile, conn, &external_hashes);
    }
    let _ = conn.execute_batch("PRAGMA incremental_vacuum(200)");
    Ok(())
}

fn prune_unreferenced_external_blobs(profile: &Path, conn: &Connection, hashes: &HashSet<String>) {
    let Ok(Some((blobs_dir, meta))) = probe_rel_entry(profile, &["state", "blobs"]) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    if conn.execute_batch("BEGIN IMMEDIATE").is_err() {
        return;
    }
    let res = (|| -> Result<(), ()> {
        let mut stmt = conn
            .prepare("SELECT 1 FROM blob_refs WHERE hash = ?1 LIMIT 1")
            .map_err(|_| ())?;
        for hash in hashes {
            if !is_valid_blob_hash(hash) {
                continue;
            }
            let still_used = stmt
                .query_row([hash.as_str()], |_| Ok(()))
                .optional()
                .map_err(|_| ())?
                .is_some();
            if still_used {
                continue;
            }
            let shard = &hash[..2];
            if let Ok(Some((target, file_meta))) =
                probe_rel_entry(profile, &["state", "blobs", shard, hash])
                && file_meta.is_file()
            {
                let _ = fs::remove_file(&target);
                let _ = fs::remove_dir(blobs_dir.join(shard));
            }
        }
        Ok(())
    })();
    let _ = res;
    let _ = conn.execute_batch("ROLLBACK");
}

/// Returns `Ok(true)` when `session_id` has a stored thread matching `(agent_id, acp_session_id)`
/// with zero entries (`holdsNothing` in `empty-sessions.ts`).
pub(super) fn is_thread_empty_for_head(
    conn: &Connection,
    session_id: &str,
    expected_agent: &str,
    expected_acp: &str,
) -> ResultOf<bool> {
    let head: Option<(String, String)> = conn
        .query_row(
            "SELECT agent_id, acp_session_id FROM threads WHERE session_id = ?1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|_| FAILED)?;
    let Some((agent_id, acp_session_id)) = head else {
        return Ok(false);
    };
    if agent_id != expected_agent || acp_session_id != expected_acp {
        return Ok(false);
    }
    let has_entry: Option<()> = conn
        .query_row(
            "SELECT 1 FROM entries WHERE session_id = ?1 LIMIT 1",
            [session_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(|_| FAILED)?;
    if has_entry.is_some() {
        return Ok(false);
    }
    if table_exists(conn, "set_aside")? {
        let has_aside: Option<()> = conn
            .query_row(
                "SELECT 1 FROM set_aside WHERE session_id = ?1 LIMIT 1",
                [session_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|_| FAILED)?;
        if has_aside.is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Inserts an empty thread header row for a newly created local session when `threads.db` exists.
pub(super) fn insert_empty_thread_header(
    conn: &mut Connection,
    session_id: &str,
    agent_id: &str,
    title: Option<&str>,
    now: u64,
) -> ResultOf<()> {
    let session_json = match title {
        Some(t) => serde_json::to_string(&json!({
            "title": t,
            "config": [],
            "commands": [],
            "usage": null,
            "subagent": null,
            "context": null,
            "sideChat": null,
            "speed": null,
            "lastRequest": null,
            "turnCache": null,
        }))
        .map_err(|_| FAILED)?,
        None => EMPTY_STORED_SESSION_JSON.to_owned(),
    };
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    tx.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES (?1, ?2, '', ?3, 0, ?4)",
        params![session_id, agent_id, session_json, now as i64],
    )
    .map_err(|_| FAILED)?;
    tx.commit().map_err(|_| FAILED)?;
    Ok(())
}

pub(super) struct StoredEntryRow {
    pub(super) pos: i64,
    pub(super) entry_id: String,
    pub(super) kind: String,
    pub(super) value: Value,
}

pub(super) struct StoredThreadData {
    pub(super) agent_id: String,
    pub(super) acp_session_id: String,
    pub(super) session_json: Value,
    pub(super) next_pos: i64,
    pub(super) updated_at: i64,
    pub(super) entries: Vec<StoredEntryRow>,
}

pub(super) fn read_stored_thread(
    conn: &Connection,
    session_id: &str,
) -> ResultOf<Option<StoredThreadData>> {
    let mut entries = Vec::new();
    let mut thread = visit_thread(conn, session_id, |entry, _| {
        entries.push(entry);
        Ok(())
    })?;
    if let Some(header) = &mut thread {
        header.entries = entries;
    }
    Ok(thread)
}

pub(super) fn visit_thread(
    conn: &Connection,
    session_id: &str,
    mut visit: impl FnMut(StoredEntryRow, i64) -> ResultOf<()>,
) -> ResultOf<Option<StoredThreadData>> {
    let head: Option<(String, String, String, i64, i64)> = conn
        .query_row(
            "SELECT agent_id, acp_session_id, session_json, next_pos, updated_at \
             FROM threads WHERE session_id = ?1",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|_| FAILED)?;
    let Some((agent_id, acp_session_id, raw_session_json, next_pos, updated_at)) = head else {
        return Ok(None);
    };
    if raw_session_json.len() > MAX_SESSION_JSON_BYTES {
        return Err(FAILED);
    }
    let session_json: Value = serde_json::from_str(&raw_session_json).map_err(|_| FAILED)?;
    if !session_json.is_object() {
        return Err(FAILED);
    }
    let has_zstd = entries_has_json_zstd(conn)?;
    let sql = if has_zstd {
        "SELECT pos, entry_id, kind, json, json_zstd FROM entries \
         WHERE session_id = ?1 ORDER BY pos ASC"
    } else {
        "SELECT pos, entry_id, kind, json FROM entries \
         WHERE session_id = ?1 ORDER BY pos ASC"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| FAILED)?;
    let mut rows = stmt.query([session_id]).map_err(|_| FAILED)?;
    let mut count = 0;
    while let Some(row) = rows.next().map_err(|_| FAILED)? {
        if count >= MAX_SCAN_ENTRIES {
            return Err(FAILED);
        }
        count += 1;
        let pos: i64 = row.get(0).map_err(|_| FAILED)?;
        let entry_id: String = row.get(1).map_err(|_| FAILED)?;
        let kind: String = row.get(2).map_err(|_| FAILED)?;
        let raw = read_column(row, 3, has_zstd)?;
        let value: Value = serde_json::from_str(&raw).map_err(|_| FAILED)?;
        if !value.is_object() {
            return Err(FAILED);
        }
        visit(
            StoredEntryRow {
                pos,
                entry_id,
                kind,
                value,
            },
            next_pos,
        )?;
    }
    Ok(Some(StoredThreadData {
        agent_id,
        acp_session_id,
        session_json,
        next_pos,
        updated_at,
        entries: Vec::new(),
    }))
}

/// Writes a forked thread into `threads.db`, copying any referenced `blobs` / `blob_refs` rows
/// from `source_id` atomically within a single immediate transaction.
pub(super) fn write_forked_thread(
    conn: &mut Connection,
    source_id: &str,
    fork_id: &str,
    agent_id: &str,
    session_json: &Value,
    entries: &[Value],
    blob_hashes: &HashSet<String>,
    now: u64,
) -> ResultOf<()> {
    let has_zstd = entries_has_json_zstd(conn)?;
    let has_blobs = table_exists(conn, "blobs")?;
    let has_blob_refs = table_exists(conn, "blob_refs")?;
    let serialized_session = serde_json::to_string(session_json).map_err(|_| FAILED)?;

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    tx.execute(
        "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES (?1, ?2, '', ?3, ?4, ?5)",
        params![
            fork_id,
            agent_id,
            serialized_session,
            entries.len() as i64,
            now as i64
        ],
    )
    .map_err(|_| FAILED)?;

    let insert_sql = if has_zstd {
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)"
    } else {
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
    };
    {
        let mut stmt = tx.prepare(insert_sql).map_err(|_| FAILED)?;
        let mut current_turn: i64 = 0;
        for (idx, entry) in entries.iter().enumerate() {
            let pos = idx as i64;
            let kind = entry.get("kind").and_then(Value::as_str).ok_or(FAILED)?;
            let entry_id = entry.get("id").and_then(Value::as_str).ok_or(FAILED)?;
            if kind == "user" && entry.get("steered") != Some(&Value::Bool(true)) {
                current_turn = pos;
            }
            let raw = serde_json::to_string(entry).map_err(|_| FAILED)?;
            stmt.execute(params![fork_id, pos, current_turn, entry_id, kind, raw])
                .map_err(|_| FAILED)?;
        }
    }

    if !blob_hashes.is_empty() {
        if has_blob_refs {
            let mut copy_ref = tx
                .prepare(
                    "INSERT OR IGNORE INTO blob_refs (session_id, hash, mime, size) \
                     SELECT ?1, hash, mime, size FROM blob_refs WHERE session_id = ?2 AND hash = ?3",
                )
                .map_err(|_| FAILED)?;
            for hash in blob_hashes {
                copy_ref
                    .execute(params![fork_id, source_id, hash.as_str()])
                    .map_err(|_| FAILED)?;
            }
        }
        if has_blobs {
            let mut copy_blob = tx
                .prepare(
                    "INSERT OR IGNORE INTO blobs (session_id, hash, mime, data) \
                     SELECT ?1, hash, mime, data FROM blobs WHERE session_id = ?2 AND hash = ?3",
                )
                .map_err(|_| FAILED)?;
            for hash in blob_hashes {
                copy_blob
                    .execute(params![fork_id, source_id, hash.as_str()])
                    .map_err(|_| FAILED)?;
            }
        }
    }

    tx.commit().map_err(|_| FAILED)?;
    Ok(())
}

/// Finds the trailing unrecovered `turn_failed` notice id in a thread, matching
/// `trailingTurnFailedNotice` in `src/shared/thread.ts`.
pub(super) fn trailing_turn_failed_notice_id(entries: &[StoredEntryRow]) -> Option<&str> {
    for item in entries.iter().rev() {
        match item.kind.as_str() {
            "git" => continue,
            "notice" => {
                if item.value.get("dismissed").and_then(Value::as_bool) == Some(true) {
                    continue;
                }
                let cause = item.value.get("cause").and_then(Value::as_str);
                if cause == Some("turn_failed") {
                    return Some(item.entry_id.as_str());
                }
                if matches!(
                    cause,
                    Some(
                        "agent_stopped"
                            | "out_of_credit"
                            | "turn_failed"
                            | "protocol_conversion_failed"
                            | "update_resume_blocked"
                    )
                ) {
                    return None;
                }
                continue;
            }
            _ => return None,
        }
    }
    None
}

/// Dismisses a recovered `turn_failed` notice in `threads.db`, matching
/// `SessionManager.dismissNotice` in `src/agent-host/sessions.ts`.
pub(super) fn dismiss_recovered_notice(
    conn: &mut Connection,
    session_id: &str,
    expected_agent: &str,
    expected_acp: &str,
    entry_id: &str,
    now: u64,
) -> ResultOf<()> {
    let Some(stored) = read_stored_thread(conn, session_id)? else {
        return Err("not_found");
    };
    if stored.agent_id != expected_agent || stored.acp_session_id != expected_acp {
        return Err("conflict");
    }
    let Some(target) = stored.entries.iter().find(|e| e.entry_id == entry_id) else {
        return Err("not_found");
    };
    if target.kind != "notice"
        || target.value.get("cause").and_then(Value::as_str) != Some("turn_failed")
    {
        return Err("conflict");
    }
    if target.value.get("dismissed").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    if trailing_turn_failed_notice_id(&stored.entries) == Some(entry_id) {
        return Err("conflict");
    }

    let mut updated = target.value.clone();
    updated["dismissed"] = json!(true);
    let updated_raw = serde_json::to_string(&updated).map_err(|_| FAILED)?;
    let has_zstd = entries_has_json_zstd(conn)?;
    let next_updated_at = (now as i64).max(stored.updated_at.saturating_add(1));

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    let changed = if has_zstd {
        tx.execute(
            "UPDATE entries SET json = ?1, json_zstd = NULL \
             WHERE session_id = ?2 AND pos = ?3 AND entry_id = ?4",
            params![updated_raw, session_id, target.pos, entry_id],
        )
        .map_err(|_| FAILED)?
    } else {
        tx.execute(
            "UPDATE entries SET json = ?1 \
             WHERE session_id = ?2 AND pos = ?3 AND entry_id = ?4",
            params![updated_raw, session_id, target.pos, entry_id],
        )
        .map_err(|_| FAILED)?
    };
    if changed != 1 {
        return Err("conflict");
    }
    tx.execute(
        "UPDATE threads SET updated_at = ?1 WHERE session_id = ?2",
        params![next_updated_at, session_id],
    )
    .map_err(|_| FAILED)?;
    tx.commit().map_err(|_| FAILED)?;
    Ok(())
}
