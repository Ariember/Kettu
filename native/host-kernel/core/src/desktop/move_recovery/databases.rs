use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::Value;

use super::fs_safe::{
    ERR_RECOVERY, ERR_RESTRICTED, ERR_STORAGE, ResultOf, check_regular_single_link,
    open_safe_regular_file, probe_rel_entry,
};
use super::rewrite::{PathMove, move_json, move_path};

pub(super) const DB_NAMES: &[&str] = &["threads.db", "usage.db", "bots.db"];

const DB_BUSY_WRITE_MS: u64 = 5_000;
const DB_BUSY_READ_MS: u64 = 2_000;
const PAGES_PER_ROW: u64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DbMoveError {
    PreCommit(&'static str),
    StuckForward(&'static str),
}

fn db_path_columns(db_name: &str) -> &'static [(&'static str, &'static str)] {
    match db_name {
        "threads.db" => &[
            ("artifacts", "project"),
            ("workflow_tasks", "project_path"),
            ("autofix_watches", "project_path"),
        ],
        "usage.db" => &[("usage", "project"), ("totals", "project")],
        _ => &[],
    }
}

fn db_merged_columns(db_name: &str) -> &'static [(&'static str, &'static str)] {
    match db_name {
        "usage.db" => &[("buckets", "project")],
        _ => &[],
    }
}

fn db_record_columns(db_name: &str) -> &'static [(&'static str, &'static str, &'static str)] {
    match db_name {
        "threads.db" => &[
            ("threads", "session_id", "session_json"),
            ("workflow_tasks", "task_id", "json"),
        ],
        "bots.db" => &[("requests", "id", "json")],
        _ => &[],
    }
}

fn is_safe_sql_ident(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn table_columns(conn: &Connection, table: &str) -> ResultOf<Vec<(String, i64)>> {
    if !is_safe_sql_ident(table) {
        return Err(ERR_RECOVERY);
    }
    let mut stmt = conn
        .prepare("SELECT name, pk FROM pragma_table_info(?1)")
        .map_err(|_| ERR_STORAGE)?;
    let mut rows = stmt.query(params![table]).map_err(|_| ERR_STORAGE)?;
    let mut cols = Vec::new();
    while let Some(row) = rows.next().map_err(|_| ERR_STORAGE)? {
        let col_name: String = row.get(0).map_err(|_| ERR_STORAGE)?;
        let pk: i64 = row.get(1).map_err(|_| ERR_STORAGE)?;
        cols.push((col_name, pk));
    }
    Ok(cols)
}

fn has_column(conn: &Connection, table: &str, col: &str) -> ResultOf<bool> {
    Ok(table_columns(conn, table)?
        .iter()
        .any(|(name, _)| name == col))
}

fn check_db_and_sidecars(
    profile: &Path,
    db_name: &str,
) -> ResultOf<Option<(PathBuf, fs::Metadata)>> {
    let Some((db_path, meta)) = probe_rel_entry(profile, &["state", db_name])? else {
        return Ok(None);
    };
    check_regular_single_link(&db_path, &meta)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let side_name = format!("{db_name}{suffix}");
        if let Some((side_path, side_meta)) = probe_rel_entry(profile, &["state", &side_name])? {
            check_regular_single_link(&side_path, &side_meta)?;
            if suffix == "-journal" && side_meta.len() > 0 {
                return Err(ERR_RECOVERY);
            }
        }
    }
    Ok(Some((db_path, meta)))
}

fn open_db_ro(profile: &Path, db_name: &str) -> ResultOf<Option<(PathBuf, Connection)>> {
    let Some((db_path, meta)) = check_db_and_sidecars(profile, db_name)? else {
        return Ok(None);
    };
    let _guard = open_safe_regular_file(&db_path, &meta)?;
    drop(_guard);
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&db_path, flags).map_err(|_| ERR_STORAGE)?;
    conn.busy_timeout(Duration::from_millis(DB_BUSY_READ_MS))
        .map_err(|_| ERR_STORAGE)?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| ERR_STORAGE)?;
    Ok(Some((db_path, conn)))
}

fn open_db_rw(profile: &Path, db_name: &str) -> ResultOf<Option<Connection>> {
    let Some((db_path, meta)) = check_db_and_sidecars(profile, db_name)? else {
        return Ok(None);
    };
    let _guard = open_safe_regular_file(&db_path, &meta)?;
    drop(_guard);
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&db_path, flags).map_err(|_| ERR_STORAGE)?;
    conn.busy_timeout(Duration::from_millis(DB_BUSY_WRITE_MS))
        .map_err(|_| ERR_STORAGE)?;
    conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA trusted_schema = OFF;")
        .map_err(|_| ERR_STORAGE)?;
    Ok(Some(conn))
}

fn is_made(conn: &Connection, move_id: &str) -> ResultOf<bool> {
    if table_columns(conn, "project_moves")?.is_empty() {
        return Ok(false);
    }
    let mut stmt = conn
        .prepare("SELECT 1 FROM project_moves WHERE id = ?1 LIMIT 1")
        .map_err(|_| ERR_STORAGE)?;
    let mut rows = stmt.query(params![move_id]).map_err(|_| ERR_STORAGE)?;
    Ok(rows.next().map_err(|_| ERR_STORAGE)?.is_some())
}

/// Returns true if any state database already recorded `move_id`.
pub(super) fn any_db_made(profile: &Path, move_id: &str) -> ResultOf<bool> {
    for &db_name in DB_NAMES {
        let Some((_, conn)) = open_db_ro(profile, db_name)? else {
            continue;
        };
        if is_made(&conn, move_id)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn collect_db_path_moves(
    conn: &Connection,
    columns: &[(&str, &str)],
    mv: &PathMove,
) -> ResultOf<HashMap<String, String>> {
    let mut out = HashMap::new();
    for &(table, col) in columns {
        if !has_column(conn, table, col)? {
            continue;
        }
        let sql = format!("SELECT DISTINCT {col} FROM {table}");
        let mut stmt = conn.prepare(&sql).map_err(|_| ERR_STORAGE)?;
        let mut rows = stmt.query([]).map_err(|_| ERR_STORAGE)?;
        while let Some(row) = rows.next().map_err(|_| ERR_STORAGE)? {
            let Ok(val) = row.get::<_, String>(0) else {
                continue;
            };
            if out.contains_key(&val) {
                continue;
            }
            if let Some(to) = move_path(&val, mv)
                && to != val
            {
                out.insert(val, to);
            }
        }
    }
    Ok(out)
}

fn apply_db_move(conn: &Connection, db_name: &str, move_id: &str, mv: &PathMove) -> ResultOf<()> {
    let mut updated = Vec::new();
    for &(t, c) in db_path_columns(db_name) {
        if has_column(conn, t, c)? {
            updated.push((t, c));
        }
    }
    let mut merged = Vec::new();
    for &(t, c) in db_merged_columns(db_name) {
        if has_column(conn, t, c)? {
            merged.push((t, c));
        }
    }
    let all_cols: Vec<(&str, &str)> = updated.iter().chain(merged.iter()).copied().collect();
    let moves = collect_db_path_moves(conn, &all_cols, mv)?;

    if !moves.is_empty() {
        conn.execute_batch(
            "CREATE TEMP TABLE path_moves (was TEXT PRIMARY KEY, now TEXT NOT NULL) WITHOUT ROWID",
        )
        .map_err(|_| ERR_STORAGE)?;
        {
            let mut ins = conn
                .prepare("INSERT INTO temp.path_moves (was, now) VALUES (?1, ?2)")
                .map_err(|_| ERR_STORAGE)?;
            for (was, now) in &moves {
                ins.execute(params![was, now]).map_err(|_| ERR_STORAGE)?;
            }
        }
        for &(table, col) in &updated {
            let sql = format!(
                "UPDATE {table} SET {col} = (SELECT now FROM temp.path_moves WHERE was = {table}.{col}) \
                 WHERE {col} IN (SELECT was FROM temp.path_moves)"
            );
            conn.execute_batch(&sql).map_err(|_| ERR_STORAGE)?;
        }
        for &(table, col) in &merged {
            let info = table_columns(conn, table)?;
            if info.iter().any(|(n, _)| !is_safe_sql_ident(n)) {
                return Err(ERR_RESTRICTED);
            }
            let all_names: Vec<&str> = info.iter().map(|(n, _)| n.as_str()).collect();
            let mut pk_pairs: Vec<(&str, i64)> = info
                .iter()
                .filter(|(_, pk)| *pk > 0)
                .map(|(n, pk)| (n.as_str(), *pk))
                .collect();
            pk_pairs.sort_by_key(|&(_, pk)| pk);
            let pk_names: Vec<&str> = pk_pairs.into_iter().map(|(n, _)| n).collect();
            let sum_names: Vec<&str> = info
                .iter()
                .filter(|(_, pk)| *pk == 0)
                .map(|(n, _)| n.as_str())
                .collect();
            if pk_names.is_empty() {
                return Err(ERR_RECOVERY);
            }
            let select_cols = all_names
                .iter()
                .map(|&c| {
                    if c == col {
                        format!("now AS {col}")
                    } else {
                        c.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let all_joined = all_names.join(", ");
            let pk_joined = pk_names.join(", ");
            let conflict_clause = if sum_names.is_empty() {
                format!("ON CONFLICT ({pk_joined}) DO NOTHING")
            } else {
                let updates = sum_names
                    .iter()
                    .map(|c| format!("{c} = {c} + excluded.{c}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("ON CONFLICT ({pk_joined}) DO UPDATE SET {updates}")
            };
            let sql = format!(
                "CREATE TEMP TABLE merged_rows AS \
                 SELECT {select_cols} FROM {table} JOIN temp.path_moves ON was = {col}; \
                 DELETE FROM {table} WHERE {col} IN (SELECT was FROM temp.path_moves); \
                 INSERT INTO {table} ({all_joined}) SELECT {all_joined} FROM temp.merged_rows WHERE true {conflict_clause}; \
                 DROP TABLE temp.merged_rows;"
            );
            conn.execute_batch(&sql).map_err(|_| ERR_STORAGE)?;
        }
        conn.execute_batch("DROP TABLE temp.path_moves")
            .map_err(|_| ERR_STORAGE)?;
    }

    for &(table, key_col, json_col) in db_record_columns(db_name) {
        if !has_column(conn, table, json_col)? || !has_column(conn, table, key_col)? {
            continue;
        }
        let select_sql = format!("SELECT {key_col}, {json_col} FROM {table}");
        let mut updates: Vec<(SqlValue, String)> = Vec::new();
        {
            let mut stmt = conn.prepare(&select_sql).map_err(|_| ERR_STORAGE)?;
            let mut rows = stmt.query([]).map_err(|_| ERR_STORAGE)?;
            while let Some(row) = rows.next().map_err(|_| ERR_STORAGE)? {
                let key_val: SqlValue = row.get(0).map_err(|_| ERR_STORAGE)?;
                let Ok(raw_json) = row.get::<_, String>(1) else {
                    continue;
                };
                let Ok(parsed) = serde_json::from_str::<Value>(&raw_json) else {
                    continue;
                };
                if let Some(moved) = move_json(&parsed, mv) {
                    let encoded = serde_json::to_string(&moved).map_err(|_| ERR_STORAGE)?;
                    updates.push((key_val, encoded));
                }
            }
        }
        if !updates.is_empty() {
            let update_sql = format!("UPDATE {table} SET {json_col} = ?1 WHERE {key_col} = ?2");
            let mut stmt = conn.prepare(&update_sql).map_err(|_| ERR_STORAGE)?;
            for (key_val, encoded) in updates {
                stmt.execute(params![encoded, key_val])
                    .map_err(|_| ERR_STORAGE)?;
            }
        }
    }

    conn.execute_batch("CREATE TABLE IF NOT EXISTS project_moves (id TEXT PRIMARY KEY NOT NULL)")
        .map_err(|_| ERR_STORAGE)?;
    conn.execute(
        "INSERT INTO project_moves (id) VALUES (?1)",
        params![move_id],
    )
    .map_err(|_| ERR_STORAGE)?;
    Ok(())
}

/// Applies `move_id` to every state database that does not yet have it.
/// Prepares all `BEGIN IMMEDIATE` transactions before committing any database.
pub(super) fn move_databases(
    profile: &Path,
    move_id: &str,
    mv: &PathMove,
) -> Result<(), DbMoveError> {
    let mut open: Vec<Connection> = Vec::new();
    let mut begun = false;

    for &db_name in DB_NAMES {
        let conn = match open_db_rw(profile, db_name) {
            Ok(Some(c)) => c,
            Ok(None) => continue,
            Err(code) => {
                rollback_all(open);
                return Err(if begun {
                    DbMoveError::StuckForward(ERR_RECOVERY)
                } else {
                    DbMoveError::PreCommit(code)
                });
            }
        };
        if conn.execute_batch("BEGIN IMMEDIATE").is_err() {
            rollback_all(open);
            return Err(if begun {
                DbMoveError::StuckForward(ERR_RECOVERY)
            } else {
                DbMoveError::PreCommit(ERR_STORAGE)
            });
        }
        match is_made(&conn, move_id) {
            Ok(true) => {
                begun = true;
                let _ = conn.execute_batch("ROLLBACK");
                drop(conn);
                continue;
            }
            Ok(false) => {}
            Err(code) => {
                let _ = conn.execute_batch("ROLLBACK");
                rollback_all(open);
                return Err(if begun {
                    DbMoveError::StuckForward(ERR_RECOVERY)
                } else {
                    DbMoveError::PreCommit(code)
                });
            }
        }
        if let Err(code) = apply_db_move(&conn, db_name, move_id, mv) {
            let _ = conn.execute_batch("ROLLBACK");
            rollback_all(open);
            return Err(if begun {
                DbMoveError::StuckForward(ERR_RECOVERY)
            } else {
                DbMoveError::PreCommit(code)
            });
        }
        open.push(conn);
    }

    let mut iter = open.into_iter();
    while let Some(conn) = iter.next() {
        if conn.execute_batch("COMMIT").is_err() {
            let _ = conn.execute_batch("ROLLBACK");
            drop(conn);
            rollback_all(iter.collect());
            let made = begun || any_db_made(profile, move_id).unwrap_or(true);
            return Err(if made {
                DbMoveError::StuckForward(ERR_RECOVERY)
            } else {
                DbMoveError::PreCommit(ERR_STORAGE)
            });
        }
        begun = true;
    }

    Ok(())
}

fn rollback_all(conns: Vec<Connection>) {
    for conn in conns {
        let _ = conn.execute_batch("ROLLBACK");
    }
}

fn count_rows_that_move(
    conn: &Connection,
    table: &str,
    col: &str,
    sum_col: Option<&str>,
    mv: &PathMove,
) -> ResultOf<u64> {
    if !has_column(conn, table, col)? {
        return Ok(0);
    }
    let moves = collect_db_path_moves(conn, &[(table, col)], mv)?;
    if moves.is_empty() {
        return Ok(0);
    }
    let agg = match sum_col {
        Some(c) => format!("TOTAL({c})"),
        None => "COUNT(*)".to_owned(),
    };
    let sql = format!("SELECT {agg} FROM {table} WHERE {col} = ?1");
    let mut stmt = conn.prepare(&sql).map_err(|_| ERR_STORAGE)?;
    let mut total = 0u64;
    for was in moves.keys() {
        let count: f64 = stmt
            .query_row(params![was], |r| r.get(0))
            .map_err(|_| ERR_STORAGE)?;
        if count.is_finite() && count > 0.0 {
            total = total.saturating_add(count as u64);
        }
    }
    Ok(total)
}

fn estimate_db_bytes(conn: &Connection, db_name: &str, mv: &PathMove) -> ResultOf<u64> {
    let page_size: u64 = conn
        .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
        .map(|n| if n > 0 { n as u64 } else { 4096 })
        .unwrap_or(4096);
    let mut rows: u64 = 0;
    let mut bytes: u64 = 0;
    for &(table, col) in db_path_columns(db_name)
        .iter()
        .chain(db_merged_columns(db_name).iter())
    {
        if table == "usage" && has_column(conn, "buckets", "project")? {
            rows = rows.saturating_add(count_rows_that_move(
                conn,
                "buckets",
                "project",
                Some("rows"),
                mv,
            )?);
        } else {
            rows = rows.saturating_add(count_rows_that_move(conn, table, col, None, mv)?);
        }
    }
    for &(table, _, col) in db_record_columns(db_name) {
        if !has_column(conn, table, col)? {
            continue;
        }
        let sql = format!("SELECT COUNT(*), TOTAL(octet_length({col})) FROM {table}");
        let (n, sz): (i64, f64) = conn
            .query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|_| ERR_STORAGE)?;
        if n > 0 {
            rows = rows.saturating_add(n as u64);
        }
        if sz.is_finite() && sz > 0.0 {
            bytes = bytes.saturating_add(sz as u64);
        }
    }
    Ok(rows
        .saturating_mul(PAGES_PER_ROW)
        .saturating_mul(page_size)
        .saturating_add(bytes))
}

pub(super) fn database_room(profile: &Path, mv: &PathMove) -> ResultOf<u64> {
    let mut room = 0u64;
    for &db_name in DB_NAMES {
        let Some((db_path, conn)) = open_db_ro(profile, db_name)? else {
            continue;
        };
        let db_size = fs::symlink_metadata(&db_path).map(|m| m.len()).unwrap_or(0);
        let est = estimate_db_bytes(&conn, db_name, mv)?;
        room = room.saturating_add(est.min(db_size).saturating_mul(2));
        let wal_name = format!("{db_name}-wal");
        if let Some((_, wal_meta)) = probe_rel_entry(profile, &["state", &wal_name])? {
            room = room.saturating_add(wal_meta.len());
        }
    }
    Ok(room)
}
