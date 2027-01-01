//! Native FTS5 `search-5.db` index lifecycle for profile-owned desktop operations:
//! create, incremental delta update, prioritized single-session update, corruption/schema
//! recovery, exclusion pruning, online lossless rebuild, and WAL/freelist hygiene.
//!
//! Mirrors `src/agent-host/search/index.ts`, `src/agent-host/search/indexer.ts`, and
//! `native/host-kernel/src/search.rs`. Every write path requires an active [`ProfileLock`]
//! proving exclusive profile ownership, validates symlink/reparse safety and `threads.db`
//! compatibility BEFORE any disk mutation, and never returns `Err("needs_host")` after side
//! effects.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;

use crate::desktop::profile::ProfileLock;

use super::extract::{ExtractedMessage, indexed_message_from_value, is_valid_searchable_entry};
use super::fold::fold_bulk;
use super::state::{
    BuildProgress, ERR_CANCELLED, ERR_NEEDS_HOST, INDEX_FORMAT, ProfileCatalog, SEARCH_INDEX_FILE,
    ThreadState, ThreadsSchema, check_cancelled, inspect_threads_schema, is_symlink_or_reparse,
    open_threads_db, probe_rel_entry, read_column, read_thread_state, read_thread_states,
    validate_profile_root,
};

const WINDOW: i64 = 100;
const ANNOUNCE_FROM: usize = 5;
const AUTO_VACUUM_INCREMENTAL: i64 = 2;
const INCREMENTAL_VACUUM_PAGES: i64 = 200;
const MAX_RECLAIM_SLICES: usize = 50;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;
const SQLITE_CORRUPT: i32 = 11;
const SQLITE_NOTADB: i32 = 26;
const FILE_REMOVE_RETRIES: usize = 3;
const FILE_REMOVE_RETRY_DELAY_MS: u64 = 20;

const OBSOLETE_INDEX_FILES: &[&str] = &["search-1.db", "search-2.db", "search-3.db", "search-4.db"];

const SEARCH_DB_CACHE_PRAGMAS: &str = "PRAGMA cache_size = -16000; PRAGMA temp_store = FILE;";

const TABLES_SQL: &str = "
  CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) STRICT, WITHOUT ROWID;
  CREATE TABLE source (session_id TEXT PRIMARY KEY, updated_at INTEGER NOT NULL) STRICT, WITHOUT ROWID;
  CREATE TABLE message (
    id         INTEGER PRIMARY KEY,
    session_id TEXT NOT NULL,
    pos        INTEGER NOT NULL,
    entry_id   TEXT NOT NULL,
    role       TEXT NOT NULL,
    global     INTEGER NOT NULL,
    text       TEXT NOT NULL,
    folded     TEXT NOT NULL
  ) STRICT;
  CREATE UNIQUE INDEX message_by_pos ON message (session_id, pos);
";

const FTS_SQL: &str = "
  CREATE VIRTUAL TABLE message_fts USING fts5(
    folded, content = 'message', content_rowid = 'id', tokenize = 'trigram');
  CREATE TRIGGER message_ai AFTER INSERT ON message WHEN new.global = 1 BEGIN
    INSERT INTO message_fts (rowid, folded) VALUES (new.id, new.folded);
  END;
  CREATE TRIGGER message_ad AFTER DELETE ON message WHEN old.global = 1 BEGIN
    INSERT INTO message_fts (message_fts, rowid, folded) VALUES ('delete', old.id, old.folded);
  END;
  CREATE TRIGGER message_au_del BEFORE UPDATE ON message WHEN old.global = 1 BEGIN
    INSERT INTO message_fts (message_fts, rowid, folded) VALUES ('delete', old.id, old.folded);
  END;
  CREATE TRIGGER message_au_ins AFTER UPDATE ON message WHEN new.global = 1 BEGIN
    INSERT INTO message_fts (rowid, folded) VALUES (new.id, new.folded);
  END;
";

const EXPECTED_TRIGGERS: &[(&str, &str)] = &[
    (
        "message_ai",
        "CREATE TRIGGER message_ai AFTER INSERT ON message WHEN new.global = 1 BEGIN INSERT INTO message_fts (rowid, folded) VALUES (new.id, new.folded); END",
    ),
    (
        "message_ad",
        "CREATE TRIGGER message_ad AFTER DELETE ON message WHEN old.global = 1 BEGIN INSERT INTO message_fts (message_fts, rowid, folded) VALUES ('delete', old.id, old.folded); END",
    ),
    (
        "message_au_del",
        "CREATE TRIGGER message_au_del BEFORE UPDATE ON message WHEN old.global = 1 BEGIN INSERT INTO message_fts (message_fts, rowid, folded) VALUES ('delete', old.id, old.folded); END",
    ),
    (
        "message_au_ins",
        "CREATE TRIGGER message_au_ins AFTER UPDATE ON message WHEN new.global = 1 BEGIN INSERT INTO message_fts (rowid, folded) VALUES (new.id, new.folded); END",
    ),
];

const UPSERT_SQL: &str = "INSERT INTO message (session_id, pos, entry_id, role, global, text, folded) \
     VALUES (?, ?, ?, ?, ?, ?, ?) \
     ON CONFLICT (session_id, pos) DO UPDATE SET \
       entry_id = excluded.entry_id, role = excluded.role, global = excluded.global, \
       text = excluded.text, folded = excluded.folded \
     WHERE entry_id IS NOT excluded.entry_id \
       OR role IS NOT excluded.role \
       OR global IS NOT excluded.global \
       OR text IS NOT excluded.text \
       OR folded IS NOT excluded.folded";

/// Summary returned by profile-owned search index create, reconcile, rebuild, and exclusion sync
/// operations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexSyncReport {
    /// Number of sessions freshly indexed or re-indexed from `threads.db`.
    pub sessions_indexed: usize,
    /// Number of gone or excluded sessions removed from `search-5.db`.
    pub sessions_removed: usize,
    /// Number of extracted messages upserted into `search-5.db`.
    pub messages_indexed: usize,
    /// Number of message rows deleted from `search-5.db`.
    pub deleted_rows: usize,
    /// Number of obsolete `search-{1..4}.db` files and sidecars removed.
    pub obsolete_files_removed: usize,
    /// Whether `search-5.db` had to be recreated because it was damaged, wrong format, or invalid.
    pub recovered: bool,
    /// Whether the active `search-5.db` has an FTS5 trigram index (`fts = '1'`).
    pub has_fts: bool,
    /// Total on-disk search index bytes measured before the operation.
    pub before_bytes: u64,
    /// Total on-disk search index bytes measured after the operation.
    pub after_bytes: u64,
}

enum OpenWriterErr {
    Damaged,
    Io(&'static str),
}

enum WriteOpErr {
    Damaged,
    Cancelled,
    Failed,
}

fn sqlite_primary_code(err: &rusqlite::Error) -> Option<i32> {
    match err {
        rusqlite::Error::SqliteFailure(inner, _) => Some(inner.extended_code & 0xff),
        rusqlite::Error::SqlInputError { error, .. } => Some(error.extended_code & 0xff),
        _ => None,
    }
}

fn is_sqlite_corrupt_or_notadb(err: &rusqlite::Error) -> bool {
    matches!(
        sqlite_primary_code(err),
        Some(SQLITE_CORRUPT | SQLITE_NOTADB)
    )
}

fn is_missing_fts_module(err: &rusqlite::Error) -> bool {
    let msg = match err {
        rusqlite::Error::SqliteFailure(_, Some(msg)) => msg.as_str(),
        rusqlite::Error::SqlInputError { msg, .. } => msg.as_str(),
        _ => return false,
    };
    let lower = msg.to_ascii_lowercase();
    lower.contains("no such module") || lower.contains("no such tokenizer")
}

fn normalize_sql(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut in_space = false;
    for ch in sql.chars() {
        if ch.is_ascii_whitespace() {
            if !out.is_empty() {
                in_space = true;
            }
        } else {
            if in_space {
                out.push(' ');
                in_space = false;
            }
            out.push(ch);
        }
    }
    while out.ends_with(';') || out.ends_with(' ') {
        out.pop();
    }
    out
}

fn drain_pragma(conn: &Connection, sql: &str) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.raw_query();
    while rows.next()?.is_some() {}
    Ok(())
}

fn pragma_i64(conn: &Connection, sql: &str) -> rusqlite::Result<i64> {
    conn.query_row(sql, [], |row| row.get(0))
}

fn in_transaction<T>(
    conn: &Connection,
    run: impl FnOnce() -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    conn.execute_batch("BEGIN")?;
    match run() {
        Ok(value) => {
            conn.execute_batch("COMMIT")?;
            Ok(value)
        }
        Err(err) => {
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK");
            }
            Err(err)
        }
    }
}

// ---------------------------------------------------------------------------
// Symlink/reparse-safe path & file helpers inside owned <profile>/state
// ---------------------------------------------------------------------------

fn validate_owned_profile(lock: &ProfileLock) -> Result<&Path, &'static str> {
    let profile = lock.profile_dir();
    if !validate_profile_root(profile)? {
        return Err(ERR_NEEDS_HOST);
    }
    Ok(profile)
}

fn validate_state_dir_for_write(
    profile: &Path,
    create: bool,
) -> Result<Option<PathBuf>, &'static str> {
    if let Some((dir, meta)) = probe_rel_entry(profile, &["state"])? {
        if !meta.is_dir() {
            return Err(ERR_NEEDS_HOST);
        }
        return Ok(Some(dir));
    }
    if !create {
        return Ok(None);
    }
    let dir = profile.join("state");
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder.create(&dir).map_err(|_| ERR_NEEDS_HOST)?;
    let meta = fs::symlink_metadata(&dir).map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err("request_failed");
    }
    Ok(Some(dir))
}

fn db_and_sidecar_paths(state_dir: &Path, filename: &str) -> [PathBuf; 4] {
    [
        state_dir.join(filename),
        state_dir.join(format!("{filename}-wal")),
        state_dir.join(format!("{filename}-shm")),
        state_dir.join(format!("{filename}-journal")),
    ]
}

fn validate_db_paths_safe(
    state_dir: &Path,
    filename: &str,
    err_code: &'static str,
) -> Result<(), &'static str> {
    for path in db_and_sidecar_paths(state_dir, filename) {
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_file() {
                    return Err(err_code);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(err_code),
        }
    }
    Ok(())
}

fn prevalidate_all_index_paths(
    state_dir: &Path,
    include_obsolete: bool,
) -> Result<(), &'static str> {
    validate_db_paths_safe(state_dir, SEARCH_INDEX_FILE, ERR_NEEDS_HOST)?;
    if include_obsolete {
        for name in OBSOLETE_INDEX_FILES {
            validate_db_paths_safe(state_dir, name, ERR_NEEDS_HOST)?;
        }
    }
    Ok(())
}

fn remove_regular_file_with_retry(path: &Path) -> Result<bool, &'static str> {
    for attempt in 0..=FILE_REMOVE_RETRIES {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_file() {
                    return Err("request_failed");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(_) => return Err("request_failed"),
        }
        match fs::remove_file(path) {
            Ok(()) => return Ok(true),
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(_) if attempt < FILE_REMOVE_RETRIES => {
                thread::sleep(Duration::from_millis(FILE_REMOVE_RETRY_DELAY_MS));
            }
            Err(_) => return Err("request_failed"),
        }
    }
    Err("request_failed")
}

fn safe_remove_db_files(state_dir: &Path, filename: &str) -> Result<usize, &'static str> {
    validate_db_paths_safe(state_dir, filename, "request_failed")?;
    let mut removed = 0usize;
    for path in db_and_sidecar_paths(state_dir, filename) {
        if remove_regular_file_with_retry(&path)? {
            removed += 1;
        }
    }
    Ok(removed)
}

fn safe_remove_obsolete_indexes(state_dir: &Path) -> Result<usize, &'static str> {
    let mut removed = 0usize;
    for name in OBSOLETE_INDEX_FILES {
        removed += safe_remove_db_files(state_dir, name)?;
    }
    Ok(removed)
}

fn measure_index_bytes(state_dir: &Path) -> u64 {
    let mut total = 0u64;
    for name in std::iter::once(SEARCH_INDEX_FILE).chain(OBSOLETE_INDEX_FILES.iter().copied()) {
        for path in db_and_sidecar_paths(state_dir, name) {
            if let Ok(meta) = fs::symlink_metadata(&path)
                && !is_symlink_or_reparse(&meta)
                && meta.is_file()
            {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

// ---------------------------------------------------------------------------
// Writable `search-5.db` wrapper
// ---------------------------------------------------------------------------

struct SearchIndexWriter {
    conn: Connection,
    has_fts: bool,
}

impl SearchIndexWriter {
    fn open_or_recover(
        state_dir: &Path,
        remove_obsolete_on_recover: bool,
    ) -> Result<(Self, bool, usize), &'static str> {
        let db_path = state_dir.join(SEARCH_INDEX_FILE);
        let existed_before = fs::symlink_metadata(&db_path).is_ok();
        match Self::connect(&db_path) {
            Ok(writer) => {
                let obsolete = if !existed_before && remove_obsolete_on_recover {
                    safe_remove_obsolete_indexes(state_dir)?
                } else {
                    0
                };
                Ok((writer, false, obsolete))
            }
            Err(OpenWriterErr::Damaged) => {
                safe_remove_db_files(state_dir, SEARCH_INDEX_FILE)?;
                let obsolete = if remove_obsolete_on_recover {
                    safe_remove_obsolete_indexes(state_dir)?
                } else {
                    0
                };
                let writer = Self::connect(&db_path).map_err(|_| "request_failed")?;
                Ok((writer, true, obsolete))
            }
            Err(OpenWriterErr::Io(code)) => Err(code),
        }
    }

    fn connect(db_path: &Path) -> Result<Self, OpenWriterErr> {
        // Ensure no symlink or reparse point is present before SQLite touches the path.
        let mut db_exists = false;
        let mut sidecar_exists = false;
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut name = db_path.as_os_str().to_owned();
            name.push(suffix);
            match fs::symlink_metadata(&name) {
                Ok(meta) => {
                    if is_symlink_or_reparse(&meta) || !meta.is_file() {
                        return Err(OpenWriterErr::Io("request_failed"));
                    }
                    if suffix.is_empty() {
                        db_exists = true;
                    } else {
                        sidecar_exists = true;
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(_) => return Err(OpenWriterErr::Io("request_failed")),
            }
        }
        if !db_exists && sidecar_exists {
            return Err(OpenWriterErr::Damaged);
        }

        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let conn = Connection::open_with_flags(db_path, flags).map_err(|err| {
            if is_sqlite_corrupt_or_notadb(&err) {
                OpenWriterErr::Damaged
            } else {
                OpenWriterErr::Io("request_failed")
            }
        })?;

        // Re-verify metadata on Windows where SQLITE_OPEN_NOFOLLOW does not block NTFS reparse points.
        match fs::symlink_metadata(db_path) {
            Ok(meta) if !is_symlink_or_reparse(&meta) && meta.is_file() => {}
            _ => return Err(OpenWriterErr::Io("request_failed")),
        }

        conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .map_err(|_| OpenWriterErr::Io("request_failed"))?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)
            .map_err(|_| OpenWriterErr::Io("request_failed"))?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)
            .map_err(|_| OpenWriterErr::Io("request_failed"))?;
        // Keep trusted_schema OFF until existing schema/triggers are fully verified.
        conn.execute_batch("PRAGMA trusted_schema = OFF;")
            .map_err(map_open_sqlite_err)?;

        let object_count: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))
            .map_err(map_open_sqlite_err)?;

        if object_count > 0 {
            let has_fts = validate_existing_schema(&conn)?;
            conn.execute_batch(&format!(
                "PRAGMA trusted_schema = ON; \
                 PRAGMA journal_mode = WAL; \
                 PRAGMA synchronous = NORMAL; \
                 {SEARCH_DB_CACHE_PRAGMAS}"
            ))
            .map_err(map_open_sqlite_err)?;
            return Ok(Self { conn, has_fts });
        }

        // Empty database: auto_vacuum must be set before the first table/page header is written.
        conn.execute_batch("PRAGMA auto_vacuum = INCREMENTAL;")
            .map_err(map_open_sqlite_err)?;
        let auto_vacuum = pragma_i64(&conn, "PRAGMA auto_vacuum").map_err(map_open_sqlite_err)?;
        if auto_vacuum != AUTO_VACUUM_INCREMENTAL {
            return Err(OpenWriterErr::Damaged);
        }
        conn.execute_batch(&format!(
            "PRAGMA trusted_schema = ON; \
             PRAGMA journal_mode = WAL; \
             PRAGMA synchronous = NORMAL; \
             {SEARCH_DB_CACHE_PRAGMAS}"
        ))
        .map_err(map_open_sqlite_err)?;

        let has_fts = in_transaction(&conn, || {
            conn.execute_batch(TABLES_SQL)?;
            let fts = match conn.execute_batch(FTS_SQL) {
                Ok(()) => true,
                Err(err) if is_missing_fts_module(&err) => false,
                Err(err) => return Err(err),
            };
            let mut put = conn.prepare("INSERT INTO meta (key, value) VALUES (?1, ?2)")?;
            put.execute(params!["format", INDEX_FORMAT])?;
            put.execute(params!["fts", if fts { "1" } else { "0" }])?;
            Ok(fts)
        })
        .map_err(map_open_sqlite_err)?;

        Ok(Self { conn, has_fts })
    }

    fn marks(&self) -> Result<HashMap<String, i64>, WriteOpErr> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT session_id, updated_at FROM source")
            .map_err(map_write_sqlite_err)?;
        let mut rows = stmt.query([]).map_err(map_write_sqlite_err)?;
        let mut out = HashMap::new();
        while let Some(row) = rows.next().map_err(map_write_sqlite_err)? {
            let sid: String = row.get(0).map_err(map_write_sqlite_err)?;
            let updated_at: i64 = row.get(1).map_err(map_write_sqlite_err)?;
            out.insert(sid, updated_at);
        }
        Ok(out)
    }

    fn build(&self) -> Result<Option<BuildProgress>, WriteOpErr> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT key, value FROM meta WHERE key IN ('build_done', 'build_total')",
            )
            .map_err(map_write_sqlite_err)?;
        let mut rows = stmt.query([]).map_err(map_write_sqlite_err)?;
        let mut done: Option<i64> = None;
        let mut total: Option<i64> = None;
        while let Some(row) = rows.next().map_err(map_write_sqlite_err)? {
            let key = row
                .get_ref(0)
                .map_err(map_write_sqlite_err)?
                .as_str()
                .map_err(|_| WriteOpErr::Damaged)?;
            let val = row
                .get_ref(1)
                .map_err(map_write_sqlite_err)?
                .as_str()
                .map_err(|_| WriteOpErr::Damaged)?;
            if let Ok(parsed) = val.parse::<i64>() {
                match key {
                    "build_done" => done = Some(parsed),
                    "build_total" => total = Some(parsed),
                    _ => {}
                }
            }
        }
        Ok(match (done, total) {
            (Some(done), Some(total)) => Some(BuildProgress { done, total }),
            _ => None,
        })
    }

    fn set_build(&self, progress: Option<BuildProgress>) -> Result<(), WriteOpErr> {
        in_transaction(&self.conn, || match progress {
            None => {
                let mut stmt = self.conn.prepare_cached(
                    "DELETE FROM meta WHERE key IN ('build_done', 'build_total')",
                )?;
                stmt.execute([])?;
                Ok(())
            }
            Some(p) => {
                let mut stmt = self.conn.prepare_cached(
                    "INSERT INTO meta (key, value) VALUES (?1, ?2) \
                     ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                )?;
                stmt.execute(params!["build_done", p.done.to_string()])?;
                stmt.execute(params!["build_total", p.total.to_string()])?;
                Ok(())
            }
        })
        .map_err(map_write_sqlite_err)
    }

    fn mark(&self, session_id: &str) -> Result<Option<i64>, WriteOpErr> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT updated_at FROM source WHERE session_id = ?1")
            .map_err(map_write_sqlite_err)?;
        stmt.query_row([session_id], |row| row.get(0))
            .optional()
            .map_err(map_write_sqlite_err)
    }

    fn remove(&self, session_ids: &[String]) -> Result<(usize, usize), WriteOpErr> {
        if session_ids.is_empty() {
            return Ok((0, 0));
        }
        in_transaction(&self.conn, || {
            let mut del_msg = self
                .conn
                .prepare_cached("DELETE FROM message WHERE session_id = ?1")?;
            let mut del_src = self
                .conn
                .prepare_cached("DELETE FROM source WHERE session_id = ?1")?;
            let mut deleted_msgs = 0usize;
            let mut deleted_srcs = 0usize;
            for sid in session_ids {
                deleted_msgs += del_msg.execute(params![sid.as_str()])?;
                deleted_srcs += del_src.execute(params![sid.as_str()])?;
            }
            Ok((deleted_msgs, deleted_srcs))
        })
        .map_err(map_write_sqlite_err)
    }

    fn clear_and_unmark(&self, session_id: &str) -> Result<usize, WriteOpErr> {
        in_transaction(&self.conn, || {
            let mut del_msg = self
                .conn
                .prepare_cached("DELETE FROM message WHERE session_id = ?1")?;
            let mut del_src = self
                .conn
                .prepare_cached("DELETE FROM source WHERE session_id = ?1")?;
            let deleted = del_msg.execute(params![session_id])?;
            del_src.execute(params![session_id])?;
            Ok(deleted)
        })
        .map_err(map_write_sqlite_err)
    }

    fn set_mark(&self, session_id: &str, updated_at: i64) -> Result<(), WriteOpErr> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "INSERT INTO source (session_id, updated_at) VALUES (?1, ?2) \
                 ON CONFLICT (session_id) DO UPDATE SET updated_at = excluded.updated_at",
            )
            .map_err(map_write_sqlite_err)?;
        stmt.execute(params![session_id, updated_at])
            .map_err(map_write_sqlite_err)?;
        Ok(())
    }

    fn upsert_batch(
        &self,
        session_id: &str,
        messages: &[ExtractedMessage],
    ) -> Result<(), WriteOpErr> {
        if messages.is_empty() {
            return Ok(());
        }
        in_transaction(&self.conn, || {
            let mut stmt = self.conn.prepare_cached(UPSERT_SQL)?;
            for msg in messages {
                let is_global: i64 = if msg.is_global { 1 } else { 0 };
                let stored_text = if msg.is_global { msg.text.as_str() } else { "" };
                let folded = fold_bulk(&msg.text, true);
                stmt.clear_bindings();
                stmt.raw_bind_parameter(1, session_id)?;
                stmt.raw_bind_parameter(2, msg.pos)?;
                stmt.raw_bind_parameter(3, msg.entry_id.as_str())?;
                stmt.raw_bind_parameter(4, msg.role)?;
                stmt.raw_bind_parameter(5, is_global)?;
                stmt.raw_bind_parameter(6, stored_text)?;
                stmt.raw_bind_parameter(7, folded.as_str())?;
                let mut rows = stmt.raw_query();
                while rows.next()?.is_some() {}
            }
            Ok(())
        })
        .map_err(map_write_sqlite_err)
    }

    fn reclaim_freelist_slices(&self, cancel: Option<&AtomicBool>) -> Result<(), WriteOpErr> {
        for _ in 0..MAX_RECLAIM_SLICES {
            if check_cancelled(cancel).is_err() {
                return Err(WriteOpErr::Cancelled);
            }
            let before =
                pragma_i64(&self.conn, "PRAGMA freelist_count").map_err(map_write_sqlite_err)?;
            if before <= 0 {
                break;
            }
            let sql = format!("PRAGMA incremental_vacuum({INCREMENTAL_VACUUM_PAGES})");
            drain_pragma(&self.conn, &sql).map_err(map_write_sqlite_err)?;
            let after =
                pragma_i64(&self.conn, "PRAGMA freelist_count").map_err(map_write_sqlite_err)?;
            if after <= 0 || after >= before {
                break;
            }
        }
        Ok(())
    }

    fn checkpoint_and_close(self) {
        let _ = drain_pragma(&self.conn, "PRAGMA wal_checkpoint(TRUNCATE)");
        let _ = drain_pragma(&self.conn, "PRAGMA shrink_memory");
        let _ = self.conn.close();
    }
}

fn map_open_sqlite_err(err: rusqlite::Error) -> OpenWriterErr {
    if is_sqlite_corrupt_or_notadb(&err) {
        OpenWriterErr::Damaged
    } else {
        OpenWriterErr::Io("request_failed")
    }
}

fn map_write_sqlite_err(err: rusqlite::Error) -> WriteOpErr {
    if is_sqlite_corrupt_or_notadb(&err) {
        WriteOpErr::Damaged
    } else {
        WriteOpErr::Failed
    }
}

fn validate_existing_schema(conn: &Connection) -> Result<bool, OpenWriterErr> {
    let mut format_ok = false;
    let mut fts_meta = false;
    {
        let mut stmt = conn
            .prepare("SELECT key, value FROM meta")
            .map_err(|_| OpenWriterErr::Damaged)?;
        let mut rows = stmt.query([]).map_err(map_open_sqlite_err)?;
        while let Some(row) = rows.next().map_err(map_open_sqlite_err)? {
            let key: String = row.get(0).map_err(|_| OpenWriterErr::Damaged)?;
            let val: String = row.get(1).map_err(|_| OpenWriterErr::Damaged)?;
            match key.as_str() {
                "format" => format_ok = val == INDEX_FORMAT,
                "fts" => fts_meta = val == "1",
                _ => {}
            }
        }
    }
    if !format_ok {
        return Err(OpenWriterErr::Damaged);
    }

    let auto_vacuum = pragma_i64(conn, "PRAGMA auto_vacuum").map_err(map_open_sqlite_err)?;
    if auto_vacuum != AUTO_VACUUM_INCREMENTAL {
        return Err(OpenWriterErr::Damaged);
    }

    conn.prepare("SELECT session_id, updated_at FROM source LIMIT 0")
        .map_err(|_| OpenWriterErr::Damaged)?;
    conn.prepare(
        "SELECT id, session_id, pos, entry_id, role, global, text, folded FROM message LIMIT 0",
    )
    .map_err(|_| OpenWriterErr::Damaged)?;

    let mut triggers: HashMap<String, String> = HashMap::new();
    let mut has_message_fts = false;
    let mut has_message_by_pos = false;
    {
        let mut stmt = conn
            .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master")
            .map_err(map_open_sqlite_err)?;
        let mut rows = stmt.query([]).map_err(map_open_sqlite_err)?;
        while let Some(row) = rows.next().map_err(map_open_sqlite_err)? {
            let kind: String = row.get(0).map_err(|_| OpenWriterErr::Damaged)?;
            let name: String = row.get(1).map_err(|_| OpenWriterErr::Damaged)?;
            let tbl_name: String = row.get(2).map_err(|_| OpenWriterErr::Damaged)?;
            let sql: Option<String> = row.get(3).map_err(|_| OpenWriterErr::Damaged)?;
            match kind.as_str() {
                "table" => {
                    let allowed = matches!(
                        name.as_str(),
                        "meta"
                            | "source"
                            | "message"
                            | "message_fts"
                            | "message_fts_data"
                            | "message_fts_idx"
                            | "message_fts_docsize"
                            | "message_fts_config"
                            | "message_fts_content"
                    );
                    if !allowed {
                        return Err(OpenWriterErr::Damaged);
                    }
                    if name == "message_fts" {
                        has_message_fts = true;
                    }
                }
                "index" => {
                    let allowed_tbl = matches!(
                        tbl_name.as_str(),
                        "meta"
                            | "source"
                            | "message"
                            | "message_fts"
                            | "message_fts_data"
                            | "message_fts_idx"
                            | "message_fts_docsize"
                            | "message_fts_config"
                            | "message_fts_content"
                    );
                    if !allowed_tbl {
                        return Err(OpenWriterErr::Damaged);
                    }
                    if name == "message_by_pos"
                        && tbl_name == "message"
                        && sql.as_deref().map(normalize_sql).as_deref()
                            == Some(
                                "CREATE UNIQUE INDEX message_by_pos ON message (session_id, pos)",
                            )
                    {
                        has_message_by_pos = true;
                    }
                }
                "trigger" => {
                    if tbl_name != "message" {
                        return Err(OpenWriterErr::Damaged);
                    }
                    let Some(raw_sql) = sql else {
                        return Err(OpenWriterErr::Damaged);
                    };
                    triggers.insert(name, normalize_sql(&raw_sql));
                }
                // Reject views or any unexpected SQLite schema objects.
                _ => return Err(OpenWriterErr::Damaged),
            }
        }
    }

    if !has_message_by_pos {
        return Err(OpenWriterErr::Damaged);
    }

    if fts_meta {
        if !has_message_fts || triggers.len() != EXPECTED_TRIGGERS.len() {
            return Err(OpenWriterErr::Damaged);
        }
        for &(name, expected_sql) in EXPECTED_TRIGGERS {
            if triggers.get(name).map(String::as_str) != Some(expected_sql) {
                return Err(OpenWriterErr::Damaged);
            }
        }
        match conn.prepare("SELECT 1 FROM message_fts LIMIT 0") {
            Ok(_) => Ok(true),
            Err(_) => Err(OpenWriterErr::Damaged),
        }
    } else {
        if has_message_fts || !triggers.is_empty() {
            return Err(OpenWriterErr::Damaged);
        }
        Ok(false)
    }
}

// ---------------------------------------------------------------------------
// Windowed extraction from `threads.db` into `SearchIndexWriter`
// ---------------------------------------------------------------------------

struct SessionIndexOutcome {
    messages_indexed: usize,
    deleted_rows: usize,
    indexed: bool,
    removed: bool,
}

fn read_thread_window_after(
    threads_conn: &Connection,
    schema: &ThreadsSchema,
    session_id: &str,
    after_pos: Option<i64>,
) -> Result<(Vec<ExtractedMessage>, Option<i64>, usize), WriteOpErr> {
    let sql = match (schema.has_json_zstd, after_pos.is_some()) {
        (true, false) => {
            "SELECT pos, json, json_zstd FROM entries \
             WHERE session_id = ?1 \
               AND kind IN ('user', 'agent', 'tool', 'thought', 'genui', 'decision') \
             ORDER BY pos ASC LIMIT ?2"
        }
        (true, true) => {
            "SELECT pos, json, json_zstd FROM entries \
             WHERE session_id = ?1 AND pos > ?2 \
               AND kind IN ('user', 'agent', 'tool', 'thought', 'genui', 'decision') \
             ORDER BY pos ASC LIMIT ?3"
        }
        (false, false) => {
            "SELECT pos, json FROM entries \
             WHERE session_id = ?1 \
               AND kind IN ('user', 'agent', 'tool', 'thought', 'genui', 'decision') \
             ORDER BY pos ASC LIMIT ?2"
        }
        (false, true) => {
            "SELECT pos, json FROM entries \
             WHERE session_id = ?1 AND pos > ?2 \
               AND kind IN ('user', 'agent', 'tool', 'thought', 'genui', 'decision') \
             ORDER BY pos ASC LIMIT ?3"
        }
    };
    let mut stmt = threads_conn
        .prepare_cached(sql)
        .map_err(|_| WriteOpErr::Failed)?;
    let mut rows = match after_pos {
        None => stmt
            .query(params![session_id, WINDOW])
            .map_err(|_| WriteOpErr::Failed)?,
        Some(pos) => stmt
            .query(params![session_id, pos, WINDOW])
            .map_err(|_| WriteOpErr::Failed)?,
    };
    let mut out = Vec::new();
    let mut last_pos = None;
    let mut scanned = 0usize;
    while let Some(row) = rows.next().map_err(|_| WriteOpErr::Failed)? {
        let pos: i64 = row.get(0).map_err(|_| WriteOpErr::Failed)?;
        last_pos = Some(pos);
        scanned += 1;
        // Damaged individual rows are skipped cleanly, matching `thread_storage.rs` +
        // `thread_messages_in` so a corrupt single entry never poisons index creation.
        let Ok(decoded) = read_column(row, 1, schema.has_json_zstd) else {
            continue;
        };
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&decoded) else {
            continue;
        };
        if !is_valid_searchable_entry(&map) {
            continue;
        }
        if let Some(indexed) = indexed_message_from_value(pos, &map, true) {
            out.push(indexed);
        }
    }
    Ok((out, last_pos, scanned))
}

fn index_session_windows(
    writer: &SearchIndexWriter,
    threads_conn: &Connection,
    schema: &ThreadsSchema,
    session_id: &str,
    excluded: &HashSet<String>,
    skip_if_current: bool,
    cancel: Option<&AtomicBool>,
) -> Result<SessionIndexOutcome, WriteOpErr> {
    if check_cancelled(cancel).is_err() {
        return Err(WriteOpErr::Cancelled);
    }
    if excluded.contains(session_id) {
        let (deleted_rows, removed_srcs) = writer.remove(&[session_id.to_owned()])?;
        return Ok(SessionIndexOutcome {
            messages_indexed: 0,
            deleted_rows,
            indexed: false,
            removed: removed_srcs > 0 || deleted_rows > 0,
        });
    }
    let Some(state) =
        read_thread_state(threads_conn, session_id).map_err(|_| WriteOpErr::Failed)?
    else {
        let (deleted_rows, removed_srcs) = writer.remove(&[session_id.to_owned()])?;
        return Ok(SessionIndexOutcome {
            messages_indexed: 0,
            deleted_rows,
            indexed: false,
            removed: removed_srcs > 0 || deleted_rows > 0,
        });
    };
    if skip_if_current && writer.mark(session_id)? == Some(state.updated_at) {
        return Ok(SessionIndexOutcome {
            messages_indexed: 0,
            deleted_rows: 0,
            indexed: false,
            removed: false,
        });
    }

    // Clear both message rows and the `source` mark atomically so mid-window cancellation
    // can never leave partial messages paired with a current `updated_at` mark.
    let deleted = writer.clear_and_unmark(session_id)?;
    let mut messages_indexed = 0usize;
    let mut after_pos: Option<i64> = None;
    loop {
        if check_cancelled(cancel).is_err() {
            return Err(WriteOpErr::Cancelled);
        }
        let (batch, last_pos, scanned) =
            read_thread_window_after(threads_conn, schema, session_id, after_pos)?;
        if !batch.is_empty() {
            writer.upsert_batch(session_id, &batch)?;
            messages_indexed += batch.len();
        }
        if scanned < WINDOW as usize {
            break;
        }
        let Some(next_cursor) = last_pos else {
            break;
        };
        if after_pos.is_some_and(|prev| next_cursor <= prev) {
            break;
        }
        after_pos = Some(next_cursor);
    }

    if check_cancelled(cancel).is_err() {
        return Err(WriteOpErr::Cancelled);
    }
    // Re-read authoritative updated_at after all windows complete, matching Indexer::read.
    let Some(final_state) =
        read_thread_state(threads_conn, session_id).map_err(|_| WriteOpErr::Failed)?
    else {
        let (extra_deleted, _) = writer.remove(&[session_id.to_owned()])?;
        return Ok(SessionIndexOutcome {
            messages_indexed: 0,
            deleted_rows: deleted + extra_deleted,
            indexed: false,
            removed: true,
        });
    };
    writer.set_mark(session_id, final_state.updated_at)?;
    Ok(SessionIndexOutcome {
        messages_indexed,
        deleted_rows: deleted,
        indexed: true,
        removed: false,
    })
}

// ---------------------------------------------------------------------------
// High-level profile-owned orchestration routines
// ---------------------------------------------------------------------------

fn run_reconcile_pass(
    writer: &SearchIndexWriter,
    threads_conn: Option<&Connection>,
    schema: Option<&ThreadsSchema>,
    thread_states: &HashMap<String, ThreadState>,
    excluded: &HashSet<String>,
    cancel: Option<&AtomicBool>,
) -> Result<(usize, usize, usize, usize), WriteOpErr> {
    let known = writer.marks()?;
    let removed_sessions: Vec<String> = known
        .keys()
        .filter(|sid| !thread_states.contains_key(sid.as_str()) || excluded.contains(sid.as_str()))
        .cloned()
        .collect();
    let sessions_removed = removed_sessions.len();
    let (mut deleted_rows, _) = writer.remove(&removed_sessions)?;

    let mut stale: Vec<(i64, String)> = Vec::new();
    for (sid, state) in thread_states {
        if excluded.contains(sid.as_str()) {
            continue;
        }
        if known.get(sid.as_str()).copied() != Some(state.updated_at) {
            stale.push((state.updated_at, sid.clone()));
        }
    }
    stale.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    if stale.is_empty() {
        if writer.build()?.is_some() {
            writer.set_build(None)?;
        }
        writer.reclaim_freelist_slices(cancel)?;
        return Ok((0, sessions_removed, 0, deleted_rows));
    }

    let Some(tconn) = threads_conn else {
        return Err(WriteOpErr::Failed);
    };
    let Some(tschema) = schema else {
        return Err(WriteOpErr::Failed);
    };

    let announce = stale.len() >= ANNOUNCE_FROM;
    let total = stale.len() as i64;
    if announce {
        writer.set_build(Some(BuildProgress { done: 0, total }))?;
    }

    let mut sessions_indexed = 0usize;
    let mut messages_indexed = 0usize;
    for (_, sid) in &stale {
        if check_cancelled(cancel).is_err() {
            return Err(WriteOpErr::Cancelled);
        }
        let outcome = index_session_windows(writer, tconn, tschema, sid, excluded, false, cancel)?;
        messages_indexed += outcome.messages_indexed;
        deleted_rows += outcome.deleted_rows;
        if outcome.indexed {
            sessions_indexed += 1;
        }
        if announce {
            writer.set_build(Some(BuildProgress {
                done: sessions_indexed as i64,
                total,
            }))?;
        }
    }

    if announce || writer.build()?.is_some() {
        writer.set_build(None)?;
    }
    writer.reclaim_freelist_slices(cancel)?;
    Ok((
        sessions_indexed,
        sessions_removed,
        messages_indexed,
        deleted_rows,
    ))
}

/// Reconciles `state/search-5.db` against an already-opened, pre-validated `threads.db` and
/// `ProfileCatalog`. Called by both [`reconcile_index`] and `service_owned` global search.
///
/// Precondition: caller has already validated profile ownership (`lock`), `catalog`, `threads.db`
/// schema, and `search-5.db` path symlink safety. Never returns `Err("needs_host")` after any
/// write side effect.
pub(super) fn reconcile_with_open_threads(
    lock: &ProfileLock,
    catalog: &ProfileCatalog,
    threads_conn: Option<&Connection>,
    schema: Option<&ThreadsSchema>,
    thread_states: &HashMap<String, ThreadState>,
    cancel: Option<&AtomicBool>,
) -> Result<IndexSyncReport, &'static str> {
    check_cancelled(cancel)?;
    let profile = validate_owned_profile(lock)?;
    let need_create = !thread_states.is_empty();
    let Some(state_dir) = validate_state_dir_for_write(profile, need_create)? else {
        return Ok(IndexSyncReport::default());
    };
    prevalidate_all_index_paths(&state_dir, true)?;
    if !need_create && !state_dir.join(SEARCH_INDEX_FILE).exists() {
        return Ok(IndexSyncReport::default());
    }

    let before_bytes = measure_index_bytes(&state_dir);
    let excluded = catalog.excluded_session_ids();

    let (mut writer, mut recovered, mut obsolete_removed) =
        SearchIndexWriter::open_or_recover(&state_dir, true)?;

    let pass = run_reconcile_pass(
        &writer,
        threads_conn,
        schema,
        thread_states,
        &excluded,
        cancel,
    );
    let (sessions_indexed, sessions_removed, messages_indexed, deleted_rows) = match pass {
        Ok(stats) => stats,
        Err(WriteOpErr::Damaged) if !recovered => {
            // Mid-write corruption on the derived index: close, recreate once, and retry.
            drop(writer);
            safe_remove_db_files(&state_dir, SEARCH_INDEX_FILE)?;
            obsolete_removed += safe_remove_obsolete_indexes(&state_dir)?;
            let (fresh, _, extra_obsolete) = SearchIndexWriter::open_or_recover(&state_dir, true)?;
            obsolete_removed += extra_obsolete;
            writer = fresh;
            recovered = true;
            match run_reconcile_pass(
                &writer,
                threads_conn,
                schema,
                thread_states,
                &excluded,
                cancel,
            ) {
                Ok(stats) => stats,
                Err(WriteOpErr::Cancelled) => {
                    writer.checkpoint_and_close();
                    return Err(ERR_CANCELLED);
                }
                Err(_) => {
                    writer.checkpoint_and_close();
                    return Err("request_failed");
                }
            }
        }
        Err(WriteOpErr::Cancelled) => {
            writer.checkpoint_and_close();
            return Err(ERR_CANCELLED);
        }
        Err(_) => {
            writer.checkpoint_and_close();
            return Err("request_failed");
        }
    };

    let has_fts = writer.has_fts;
    writer.checkpoint_and_close();
    let after_bytes = measure_index_bytes(&state_dir);

    Ok(IndexSyncReport {
        sessions_indexed,
        sessions_removed,
        messages_indexed,
        deleted_rows,
        obsolete_files_removed: obsolete_removed,
        recovered,
        has_fts,
        before_bytes,
        after_bytes,
    })
}

/// Prioritized single-session reconcile used by `sessionFind` (and direct incremental updates)
/// so active-session requests never block on unrelated unindexed sessions.
pub(super) fn reconcile_single_session_with_open_threads(
    lock: &ProfileLock,
    catalog: &ProfileCatalog,
    threads_conn: &Connection,
    schema: &ThreadsSchema,
    session_id: &str,
    cancel: Option<&AtomicBool>,
) -> Result<IndexSyncReport, &'static str> {
    check_cancelled(cancel)?;
    let profile = validate_owned_profile(lock)?;
    let Some(state_dir) = validate_state_dir_for_write(profile, true)? else {
        return Err(ERR_NEEDS_HOST);
    };
    prevalidate_all_index_paths(&state_dir, true)?;

    let before_bytes = measure_index_bytes(&state_dir);
    let excluded = catalog.excluded_session_ids();

    let (mut writer, mut recovered, mut obsolete_removed) =
        SearchIndexWriter::open_or_recover(&state_dir, true)?;

    let first = index_session_windows(
        &writer,
        threads_conn,
        schema,
        session_id,
        &excluded,
        true,
        cancel,
    );
    let outcome = match first {
        Ok(stats) => stats,
        Err(WriteOpErr::Damaged) if !recovered => {
            drop(writer);
            safe_remove_db_files(&state_dir, SEARCH_INDEX_FILE)?;
            obsolete_removed += safe_remove_obsolete_indexes(&state_dir)?;
            let (fresh, _, extra_obsolete) = SearchIndexWriter::open_or_recover(&state_dir, true)?;
            obsolete_removed += extra_obsolete;
            writer = fresh;
            recovered = true;
            match index_session_windows(
                &writer,
                threads_conn,
                schema,
                session_id,
                &excluded,
                true,
                cancel,
            ) {
                Ok(stats) => stats,
                Err(WriteOpErr::Cancelled) => {
                    writer.checkpoint_and_close();
                    return Err(ERR_CANCELLED);
                }
                Err(_) => {
                    writer.checkpoint_and_close();
                    return Err("request_failed");
                }
            }
        }
        Err(WriteOpErr::Cancelled) => {
            writer.checkpoint_and_close();
            return Err(ERR_CANCELLED);
        }
        Err(_) => {
            writer.checkpoint_and_close();
            return Err("request_failed");
        }
    };

    if outcome.deleted_rows > 0 {
        if let Err(WriteOpErr::Cancelled) = writer.reclaim_freelist_slices(cancel) {
            writer.checkpoint_and_close();
            return Err(ERR_CANCELLED);
        }
    }

    let has_fts = writer.has_fts;
    writer.checkpoint_and_close();
    let after_bytes = measure_index_bytes(&state_dir);

    Ok(IndexSyncReport {
        sessions_indexed: usize::from(outcome.indexed),
        sessions_removed: usize::from(outcome.removed),
        messages_indexed: outcome.messages_indexed,
        deleted_rows: outcome.deleted_rows,
        obsolete_files_removed: obsolete_removed,
        recovered,
        has_fts,
        before_bytes,
        after_bytes,
    })
}

/// Forces a clean recreation + reconcile of `state/search-5.db` after a latent read-time
/// corruption (such as damaged FTS5 shadow pages discovered during `MATCH`).
pub(super) fn recover_with_open_threads(
    lock: &ProfileLock,
    catalog: &ProfileCatalog,
    threads_conn: Option<&Connection>,
    schema: Option<&ThreadsSchema>,
    thread_states: &HashMap<String, ThreadState>,
    cancel: Option<&AtomicBool>,
) -> Result<IndexSyncReport, &'static str> {
    check_cancelled(cancel)?;
    let profile = validate_owned_profile(lock)?;
    let Some(state_dir) = validate_state_dir_for_write(profile, true)? else {
        return Err(ERR_NEEDS_HOST);
    };
    prevalidate_all_index_paths(&state_dir, true)?;

    let before_bytes = measure_index_bytes(&state_dir);
    let excluded = catalog.excluded_session_ids();

    safe_remove_db_files(&state_dir, SEARCH_INDEX_FILE)?;
    let obsolete_removed = safe_remove_obsolete_indexes(&state_dir)?;

    let db_path = state_dir.join(SEARCH_INDEX_FILE);
    let writer = SearchIndexWriter::connect(&db_path).map_err(|_| "request_failed")?;
    let pass = run_reconcile_pass(
        &writer,
        threads_conn,
        schema,
        thread_states,
        &excluded,
        cancel,
    );
    let (sessions_indexed, sessions_removed, messages_indexed, deleted_rows) = match pass {
        Ok(stats) => stats,
        Err(WriteOpErr::Cancelled) => {
            writer.checkpoint_and_close();
            return Err(ERR_CANCELLED);
        }
        Err(_) => {
            writer.checkpoint_and_close();
            return Err("request_failed");
        }
    };
    let has_fts = writer.has_fts;
    writer.checkpoint_and_close();
    let after_bytes = measure_index_bytes(&state_dir);

    Ok(IndexSyncReport {
        sessions_indexed,
        sessions_removed,
        messages_indexed,
        deleted_rows,
        obsolete_files_removed: obsolete_removed,
        recovered: true,
        has_fts,
        before_bytes,
        after_bytes,
    })
}

/// Forces clean recreation of `state/search-5.db` and re-indexes a single prioritized session
/// after a latent read-time corruption during `sessionFind`.
pub(super) fn recover_single_session_with_open_threads(
    lock: &ProfileLock,
    catalog: &ProfileCatalog,
    threads_conn: &Connection,
    schema: &ThreadsSchema,
    session_id: &str,
    cancel: Option<&AtomicBool>,
) -> Result<IndexSyncReport, &'static str> {
    check_cancelled(cancel)?;
    let profile = validate_owned_profile(lock)?;
    let Some(state_dir) = validate_state_dir_for_write(profile, true)? else {
        return Err(ERR_NEEDS_HOST);
    };
    prevalidate_all_index_paths(&state_dir, true)?;

    let before_bytes = measure_index_bytes(&state_dir);
    let excluded = catalog.excluded_session_ids();

    safe_remove_db_files(&state_dir, SEARCH_INDEX_FILE)?;
    let obsolete_removed = safe_remove_obsolete_indexes(&state_dir)?;

    let db_path = state_dir.join(SEARCH_INDEX_FILE);
    let writer = SearchIndexWriter::connect(&db_path).map_err(|_| "request_failed")?;
    let pass = index_session_windows(
        &writer,
        threads_conn,
        schema,
        session_id,
        &excluded,
        false,
        cancel,
    );
    let outcome = match pass {
        Ok(stats) => stats,
        Err(WriteOpErr::Cancelled) => {
            writer.checkpoint_and_close();
            return Err(ERR_CANCELLED);
        }
        Err(_) => {
            writer.checkpoint_and_close();
            return Err("request_failed");
        }
    };
    let has_fts = writer.has_fts;
    writer.checkpoint_and_close();
    let after_bytes = measure_index_bytes(&state_dir);

    Ok(IndexSyncReport {
        sessions_indexed: usize::from(outcome.indexed),
        sessions_removed: usize::from(outcome.removed),
        messages_indexed: outcome.messages_indexed,
        deleted_rows: outcome.deleted_rows,
        obsolete_files_removed: obsolete_removed,
        recovered: true,
        has_fts,
        before_bytes,
        after_bytes,
    })
}

/// Reconciles `state/search-5.db` against `state/threads.db` under exclusive [`ProfileLock`]
/// ownership: creates or recovers `search-5.db` if needed, prunes gone/excluded sessions,
/// indexes stale sessions newest-first in bounded windows, reclaims freed pages, and checkpoints.
pub(super) fn reconcile_index(
    lock: &ProfileLock,
    cancel: Option<&AtomicBool>,
) -> Result<IndexSyncReport, &'static str> {
    check_cancelled(cancel)?;
    let profile = validate_owned_profile(lock)?;
    let catalog = ProfileCatalog::load(profile)?;

    let threads_opt = open_threads_db(profile)?;
    let (threads_conn, schema, thread_states) = match threads_opt {
        Some(conn) => {
            let schema = inspect_threads_schema(&conn)?;
            let states = read_thread_states(&conn)?;
            (Some(conn), Some(schema), states)
        }
        None => (None, None, HashMap::new()),
    };

    reconcile_with_open_threads(
        lock,
        &catalog,
        threads_conn.as_ref(),
        schema.as_ref(),
        &thread_states,
        cancel,
    )
}

/// Reconciles a single session in `state/search-5.db` under exclusive [`ProfileLock`] ownership.
pub(super) fn reconcile_session(
    lock: &ProfileLock,
    session_id: &str,
    cancel: Option<&AtomicBool>,
) -> Result<IndexSyncReport, &'static str> {
    check_cancelled(cancel)?;
    if session_id.is_empty() || session_id.chars().any(char::is_control) {
        return Err("invalid_request");
    }
    let profile = validate_owned_profile(lock)?;
    let catalog = ProfileCatalog::load(profile)?;

    let Some(threads_conn) = open_threads_db(profile)? else {
        // No threads.db: if search-5.db exists, drop this session from it without creating a DB.
        let Some(state_dir) = validate_state_dir_for_write(profile, false)? else {
            return Ok(IndexSyncReport::default());
        };
        prevalidate_all_index_paths(&state_dir, false)?;
        if !state_dir.join(SEARCH_INDEX_FILE).exists() {
            return Ok(IndexSyncReport::default());
        }
        let before_bytes = measure_index_bytes(&state_dir);
        let (writer, recovered, obsolete_removed) =
            SearchIndexWriter::open_or_recover(&state_dir, false)?;
        let (deleted, removed_srcs) = match writer.remove(&[session_id.to_owned()]) {
            Ok(n) => n,
            Err(_) => {
                writer.checkpoint_and_close();
                return Err("request_failed");
            }
        };
        if deleted > 0 {
            let _ = writer.reclaim_freelist_slices(cancel);
        }
        let has_fts = writer.has_fts;
        writer.checkpoint_and_close();
        let after_bytes = measure_index_bytes(&state_dir);
        return Ok(IndexSyncReport {
            sessions_indexed: 0,
            sessions_removed: usize::from(removed_srcs > 0 || deleted > 0),
            messages_indexed: 0,
            deleted_rows: deleted,
            obsolete_files_removed: obsolete_removed,
            recovered,
            has_fts,
            before_bytes,
            after_bytes,
        });
    };
    let schema = inspect_threads_schema(&threads_conn)?;
    reconcile_single_session_with_open_threads(
        lock,
        &catalog,
        &threads_conn,
        &schema,
        session_id,
        cancel,
    )
}

/// Lossless online rebuild of `state/search-5.db` under exclusive [`ProfileLock`] ownership,
/// matching `Indexer::rebuild` and `live-admin-storage.ts` (`searchIndex` cleanup).
///
/// Pre-validates `ProfileCatalog`, `threads.db`, and symlink safety BEFORE removing any file.
/// Deletes `search-5.db` and obsolete `search-{1..4}.db` files/sidecars, recreates a fresh
/// incremental-vacuum FTS5 index, re-indexes all eligible sessions from `threads.db`, reclaims
/// freed pages, and checkpoints the WAL with `TRUNCATE`.
pub(super) fn rebuild_index(
    lock: &ProfileLock,
    cancel: Option<&AtomicBool>,
) -> Result<IndexSyncReport, &'static str> {
    check_cancelled(cancel)?;
    rebuild_owned_profile(validate_owned_profile(lock)?, cancel)
}

pub(in crate::desktop) fn rebuild_owned_profile(
    profile: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<IndexSyncReport, &'static str> {
    let catalog = ProfileCatalog::load(profile)?;

    let threads_opt = open_threads_db(profile)?;
    let (threads_conn, schema, thread_states) = match threads_opt {
        Some(conn) => {
            let schema = inspect_threads_schema(&conn)?;
            let states = read_thread_states(&conn)?;
            (Some(conn), Some(schema), states)
        }
        None => (None, None, HashMap::new()),
    };

    let Some(state_dir) = validate_state_dir_for_write(profile, true)? else {
        return Err(ERR_NEEDS_HOST);
    };
    prevalidate_all_index_paths(&state_dir, true)?;
    check_cancelled(cancel)?;

    let before_bytes = measure_index_bytes(&state_dir);
    let excluded = catalog.excluded_session_ids();

    // All pre-checks passed; from this point on never return `ERR_NEEDS_HOST`.
    safe_remove_db_files(&state_dir, SEARCH_INDEX_FILE)?;
    let obsolete_removed = safe_remove_obsolete_indexes(&state_dir)?;

    let db_path = state_dir.join(SEARCH_INDEX_FILE);
    let writer = SearchIndexWriter::connect(&db_path).map_err(|_| "request_failed")?;

    let pass = run_reconcile_pass(
        &writer,
        threads_conn.as_ref(),
        schema.as_ref(),
        &thread_states,
        &excluded,
        cancel,
    );
    let (sessions_indexed, sessions_removed, messages_indexed, deleted_rows) = match pass {
        Ok(stats) => stats,
        Err(WriteOpErr::Cancelled) => {
            writer.checkpoint_and_close();
            return Err(ERR_CANCELLED);
        }
        Err(_) => {
            writer.checkpoint_and_close();
            return Err("request_failed");
        }
    };

    let has_fts = writer.has_fts;
    writer.checkpoint_and_close();
    let after_bytes = measure_index_bytes(&state_dir);

    Ok(IndexSyncReport {
        sessions_indexed,
        sessions_removed,
        messages_indexed,
        deleted_rows,
        obsolete_files_removed: obsolete_removed,
        recovered: true,
        has_fts,
        before_bytes,
        after_bytes,
    })
}

/// Synchronizes search index exclusions and deleted sessions against an existing `search-5.db`
/// without creating a new index if none exists yet.
///
/// Intended to run after session archive/delete mutations or `bots.searchIncludeArchivedWork`
/// setting changes so excluded `bot_work` sessions are promptly purged and disk space reclaimed.
pub(super) fn sync_exclusions(lock: &ProfileLock) -> Result<IndexSyncReport, &'static str> {
    let profile = validate_owned_profile(lock)?;
    let catalog = ProfileCatalog::load(profile)?;

    let Some(state_dir) = validate_state_dir_for_write(profile, false)? else {
        return Ok(IndexSyncReport::default());
    };
    prevalidate_all_index_paths(&state_dir, false)?;
    if !state_dir.join(SEARCH_INDEX_FILE).exists() {
        return Ok(IndexSyncReport::default());
    }

    let threads_opt = open_threads_db(profile)?;
    let thread_states = match threads_opt.as_ref() {
        Some(conn) => {
            let _ = inspect_threads_schema(conn)?;
            read_thread_states(conn)?
        }
        None => HashMap::new(),
    };

    let before_bytes = measure_index_bytes(&state_dir);
    let excluded = catalog.excluded_session_ids();

    let (writer, recovered, obsolete_removed) =
        SearchIndexWriter::open_or_recover(&state_dir, false)?;
    let known = match writer.marks() {
        Ok(m) => m,
        Err(_) => {
            writer.checkpoint_and_close();
            return Err("request_failed");
        }
    };
    let to_remove: Vec<String> = known
        .keys()
        .filter(|sid| !thread_states.contains_key(sid.as_str()) || excluded.contains(sid.as_str()))
        .cloned()
        .collect();
    let sessions_removed = to_remove.len();
    let (deleted_rows, _) = match writer.remove(&to_remove) {
        Ok(n) => n,
        Err(_) => {
            writer.checkpoint_and_close();
            return Err("request_failed");
        }
    };
    if deleted_rows > 0 {
        let _ = writer.reclaim_freelist_slices(None);
    }
    let has_fts = writer.has_fts;
    writer.checkpoint_and_close();
    let after_bytes = measure_index_bytes(&state_dir);

    Ok(IndexSyncReport {
        sessions_indexed: 0,
        sessions_removed,
        messages_indexed: 0,
        deleted_rows,
        obsolete_files_removed: obsolete_removed,
        recovered,
        has_fts,
        before_bytes,
        after_bytes,
    })
}
