use super::*;
use crate::desktop::{entries::read_column, read_database};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

const MAX_SCAN_ENTRIES: usize = 10_000;
const MAX_SESSION_JSON_BYTES: usize = 4 * 1024 * 1024;

pub(super) const EMPTY_STORED_SESSION_JSON: &str = r#"{"title":null,"config":[],"commands":[],"usage":null,"subagent":null,"context":null,"sideChat":null,"speed":null,"lastRequest":null,"turnCache":null}"#;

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
            return Err(HOST);
        }
        return Ok(None);
    };
    if !db_meta.is_file() {
        return Err("host_start_failed");
    }
    if let Some((_, jmeta)) = journal_entry
        && jmeta.len() > 0
    {
        return Err(HOST);
    }
    Ok(Some((db_path, db_meta)))
}

pub(super) fn open_threads_read(profile: &Path) -> ResultOf<Option<Connection>> {
    let Some((db_path, db_meta)) = probe_threads_db(profile)? else {
        return Ok(None);
    };
    let _guard = open_safe_regular_file(&db_path, &db_meta)?;
    drop(_guard);
    let conn = read_database(&db_path)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| HOST)?;
    check_schema_version(&conn)?;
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
    let conn = Connection::open_with_flags(&db_path, flags).map_err(|_| HOST)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| HOST)?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| HOST)?;
    check_schema_version(&conn)?;
    Ok(Some(conn))
}

fn check_schema_version(conn: &Connection) -> ResultOf<()> {
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", params![], |row| row.get(0))
        .map_err(|_| HOST)?;
    if user_version != THREAD_DB_SCHEMA_VERSION {
        return Err(HOST);
    }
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
    .map_err(|_| HOST)
}

pub(super) fn entries_has_json_zstd(conn: &Connection) -> ResultOf<bool> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(entries)")
        .map_err(|_| HOST)?;
    let mut rows = stmt.query(params![]).map_err(|_| HOST)?;
    while let Some(row) = rows.next().map_err(|_| HOST)? {
        let name: String = row.get(1).map_err(|_| HOST)?;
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
        .map_err(|_| HOST)?;
    let Some(raw) = raw else {
        return Ok(());
    };
    if raw.len() > MAX_SESSION_JSON_BYTES {
        return Err(HOST);
    }
    let state: Value = serde_json::from_str(&raw).map_err(|_| HOST)?;
    if !state.is_object() || !state["sideChat"].is_null() || !state["swarm"].is_null() {
        return Err(HOST);
    }
    for queue in [&state["queue"], &state["pendingInterSession"]] {
        if !queue.is_null() && !queue.as_array().is_some_and(Vec::is_empty) {
            return Err("session_busy");
        }
    }
    Ok(())
}

/// Conservative check for `attachments/sent/` references in threads being deleted so sent
/// attachment reference counting delegates to Node when any sent copy could be affected.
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
        .map_err(|_| HOST)?;
    let entries_sql = if has_zstd {
        "SELECT json, json_zstd FROM entries WHERE session_id = ?1 AND kind = 'user'"
    } else {
        "SELECT json FROM entries WHERE session_id = ?1 AND kind = 'user'"
    };
    let mut entry_stmt = conn.prepare(entries_sql).map_err(|_| HOST)?;
    let mut aside_stmt = if has_set_aside {
        Some(
            conn.prepare("SELECT json FROM set_aside WHERE session_id = ?1")
                .map_err(|_| HOST)?,
        )
    } else {
        None
    };

    for sid in session_ids {
        if let Some(session_json) = thread_stmt
            .query_row([sid.as_str()], |r| r.get::<_, String>(0))
            .optional()
            .map_err(|_| HOST)?
            && session_json.contains("attachments")
        {
            return Ok(true);
        }
        let mut rows = entry_stmt.query([sid.as_str()]).map_err(|_| HOST)?;
        let mut count = 0usize;
        while let Some(row) = rows.next().map_err(|_| HOST)? {
            count += 1;
            if count > MAX_SCAN_ENTRIES {
                return Err(HOST);
            }
            let raw = read_column(row, 0, has_zstd)?;
            if raw.contains("attachments") {
                return Ok(true);
            }
        }
        if let Some(stmt) = aside_stmt.as_mut() {
            let mut aside_rows = stmt.query([sid.as_str()]).map_err(|_| HOST)?;
            while let Some(row) = aside_rows.next().map_err(|_| HOST)? {
                let raw: String = row.get(0).map_err(|_| HOST)?;
                if raw.contains("attachments") {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Removes all thread rows (and cascading entries, blobs, blob_refs, outline_titles, set_aside)
/// plus `origins` rows for `session_ids`, and safely prunes unreferenced external blob files.
pub(super) fn remove_threads(
    profile: &Path,
    conn: &mut Connection,
    session_ids: &[String],
) -> ResultOf<()> {
    if session_ids.is_empty() {
        return Ok(());
    }
    let has_blob_refs = table_exists(conn, "blob_refs").map_err(|_| FAILED)?;
    let has_origins = table_exists(conn, "origins").map_err(|_| FAILED)?;

    let mut external_hashes = HashSet::new();
    if has_blob_refs {
        let mut stmt = conn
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

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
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
    tx.commit().map_err(|_| FAILED)?;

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
        .map_err(|_| HOST)?;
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
        .map_err(|_| HOST)?;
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
            .map_err(|_| HOST)?;
        if has_aside.is_some() {
            return Err(HOST);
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
        .map_err(|_| HOST)?;
    let Some((agent_id, acp_session_id, raw_session_json, next_pos, updated_at)) = head else {
        return Ok(None);
    };
    if raw_session_json.len() > MAX_SESSION_JSON_BYTES {
        return Err(HOST);
    }
    let session_json: Value = serde_json::from_str(&raw_session_json).map_err(|_| HOST)?;
    if !session_json.is_object() {
        return Err(HOST);
    }
    let has_zstd = entries_has_json_zstd(conn)?;
    let sql = if has_zstd {
        "SELECT pos, entry_id, kind, json, json_zstd FROM entries \
         WHERE session_id = ?1 ORDER BY pos ASC"
    } else {
        "SELECT pos, entry_id, kind, json FROM entries \
         WHERE session_id = ?1 ORDER BY pos ASC"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| HOST)?;
    let mut rows = stmt.query([session_id]).map_err(|_| HOST)?;
    let mut count = 0;
    while let Some(row) = rows.next().map_err(|_| HOST)? {
        if count >= MAX_SCAN_ENTRIES {
            return Err(HOST);
        }
        count += 1;
        let pos: i64 = row.get(0).map_err(|_| HOST)?;
        let entry_id: String = row.get(1).map_err(|_| HOST)?;
        let kind: String = row.get(2).map_err(|_| HOST)?;
        let raw = read_column(row, 3, has_zstd)?;
        let value: Value = serde_json::from_str(&raw).map_err(|_| HOST)?;
        if !value.is_object() {
            return Err(HOST);
        }
        visit(StoredEntryRow {
            pos,
            entry_id,
            kind,
            value,
        }, next_pos)?;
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
        return Err(HOST);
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
