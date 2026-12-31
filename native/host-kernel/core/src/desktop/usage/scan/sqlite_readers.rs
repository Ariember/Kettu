//! Read-only SQLite log readers for OpenCode, Kilo, ZCode, Devin, MiniMax, Goose, and Hermes.
//! Mirrors `native/host-kernel/src/usage_stats/sqlite_readers.rs` and
//! `src/agent-host/usage/readers/{opencode,kilo,zcode,devin,minimax,goose,hermes}.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::db::{FileCursor, FileCursorInput, UsageRowInput, UsageStore};
use super::super::locations::join_platform;
use super::super::pricing::{normalize_model, resolve_zcode_input_tokens};
use super::stream::{file_mtime_ns, parse_iso_ms, sha1_hex_16};

const BUSY_TIMEOUT_MS: u64 = 1000;
const SQLITE_BUSY: i32 = 5;
const SQLITE_LOCKED: i32 = 6;

fn is_sqlite_busy(err: &rusqlite::Error) -> bool {
    match err {
        rusqlite::Error::SqliteFailure(ffi_err, _) => {
            let primary = ffi_err.extended_code & 0xff;
            primary == SQLITE_BUSY || primary == SQLITE_LOCKED
        }
        _ => false,
    }
}

fn open_readonly_ext_db(path: &str) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")?;
    Ok(conn)
}

fn stat_sqlite_file(file: &str) -> Result<Option<(u64, i128)>, ()> {
    let db_meta = match fs::metadata(file) {
        Ok(m) => m,
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(_) => return Err(()),
    };
    if !db_meta.is_file() {
        return Ok(None);
    }
    let db_size = db_meta.len();
    let db_mtime = file_mtime_ns(&db_meta);

    let wal_path = format!("{file}-wal");
    let wal_meta = match fs::metadata(&wal_path) {
        Ok(m) => Some(m),
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => None,
        Err(_) => return Err(()),
    };
    let (latest_size, latest_mtime) = match wal_meta {
        Some(wal) => {
            let ws = wal.len();
            let wm = file_mtime_ns(&wal);
            if ws > 0 && wm > db_mtime {
                (ws, wm)
            } else {
                (db_size, db_mtime)
            }
        }
        None => (db_size, db_mtime),
    };
    Ok(Some((latest_size, latest_mtime)))
}

fn val_text(val: ValueRef<'_>) -> Option<String> {
    match val {
        ValueRef::Text(bytes) => String::from_utf8(bytes.to_vec()).ok(),
        _ => None,
    }
}

fn val_trimmed_text(val: ValueRef<'_>) -> Option<String> {
    val_text(val).and_then(|s| {
        let t = s.trim();
        (!t.is_empty()).then(|| t.to_owned())
    })
}

fn val_i64(val: ValueRef<'_>) -> Option<i64> {
    match val {
        ValueRef::Integer(i) => Some(i),
        ValueRef::Real(f) if f.is_finite() && f.fract() == 0.0 => Some(f as i64),
        _ => None,
    }
}

fn val_f64(val: ValueRef<'_>) -> Option<f64> {
    match val {
        ValueRef::Integer(i) => Some(i as f64),
        ValueRef::Real(f) if f.is_finite() => Some(f),
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes).ok()?.trim();
            if s.is_empty() {
                return None;
            }
            let n = s.parse::<f64>().ok()?;
            n.is_finite().then_some(n)
        }
        _ => None,
    }
}

fn val_pos_i64(val: ValueRef<'_>) -> i64 {
    match val_f64(val) {
        Some(n) if n > 0.0 => n.trunc() as i64,
        _ => 0,
    }
}

fn table_columns(conn: &Connection, table: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let sql = format!("PRAGMA table_info({table})");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return out;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return out;
    };
    while let Ok(Some(row)) = rows.next() {
        if let Ok(name) = row.get::<_, String>(1)
            && !name.is_empty()
        {
            out.insert(name.to_ascii_lowercase());
        }
    }
    out
}

fn cursor_id_of(base_agent: &str, agent_id: &str, id: &str) -> String {
    if agent_id == base_agent {
        id.to_owned()
    } else {
        format!("{agent_id}:{id}")
    }
}

// ---------------------------------------------------------------------------
// OpenCode & Kilo SQLite reader
// ---------------------------------------------------------------------------

struct OpenCodeLayout {
    sessions: &'static str,
    messages: &'static str,
    typed: bool,
}

const OPENCODE_LAYOUT_2: OpenCodeLayout = OpenCodeLayout {
    sessions: "session_v2",
    messages: "session_message",
    typed: true,
};

const OPENCODE_LAYOUT_1: OpenCodeLayout = OpenCodeLayout {
    sessions: "session",
    messages: "message",
    typed: false,
};

struct OpenCodeSessionInfo {
    id: String,
    directory: Option<String>,
    updated: i64,
    created: Option<i64>,
}

fn read_opencode_watermark(state: Option<&str>) -> Option<i64> {
    let val: Value = serde_json::from_str(state?).ok()?;
    let n = val.get("updated")?.as_f64()?;
    n.is_finite().then_some(n.trunc() as i64)
}

fn scan_opencode_db(
    store: &mut UsageStore,
    file: &str,
    base_agent: &str,
    agent_id: &str,
    skip_copied: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let conn = match open_readonly_ext_db(file) {
        Ok(c) => c,
        Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
        Err(_) => return Ok((false, true)),
    };

    let mut tables = HashSet::new();
    {
        let Ok(mut stmt) = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        else {
            return Ok((false, true));
        };
        let Ok(mut rows) = stmt.query([]) else {
            return Ok((false, true));
        };
        loop {
            match rows.next() {
                Ok(Some(r)) => {
                    if let Ok(name) = r.get::<_, String>(0) {
                        tables.insert(name);
                    }
                }
                Ok(None) => break,
                Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
                Err(_) => return Ok((false, true)),
            }
        }
    }

    let layout = if tables.contains(OPENCODE_LAYOUT_2.sessions)
        && tables.contains(OPENCODE_LAYOUT_2.messages)
    {
        &OPENCODE_LAYOUT_2
    } else if tables.contains(OPENCODE_LAYOUT_1.sessions)
        && tables.contains(OPENCODE_LAYOUT_1.messages)
    {
        &OPENCODE_LAYOUT_1
    } else {
        return Ok((true, false));
    };

    let has_created = table_columns(&conn, layout.sessions).contains("time_created");
    let list_sql = format!(
        "SELECT s.id, s.directory, \
           MAX(s.time_updated, COALESCE(MAX(m.time_updated), s.time_updated)) AS updated, \
           {} AS created \
         FROM {} s \
         LEFT JOIN {} m ON m.session_id = s.id \
         GROUP BY s.id",
        if has_created {
            "s.time_created"
        } else {
            "NULL"
        },
        layout.sessions,
        layout.messages,
    );

    let mut sessions = Vec::new();
    {
        let mut stmt = match conn.prepare(&list_sql) {
            Ok(s) => s,
            Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
            Err(_) => return Ok((false, true)),
        };
        let mut rows = match stmt.query([]) {
            Ok(r) => r,
            Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
            Err(_) => return Ok((false, true)),
        };
        loop {
            match rows.next() {
                Ok(Some(row)) => {
                    let Some(id) = row.get_ref(0).ok().and_then(val_text) else {
                        continue;
                    };
                    let directory = row.get_ref(1).ok().and_then(val_text);
                    let updated = row.get_ref(2).ok().and_then(val_i64).unwrap_or(0);
                    let created = row.get_ref(3).ok().and_then(val_i64);
                    sessions.push(OpenCodeSessionInfo {
                        id,
                        directory,
                        updated,
                        created,
                    });
                }
                Ok(None) => break,
                Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
                Err(_) => return Ok((false, true)),
            }
        }
    }

    let mut changed = Vec::new();
    let mut prev_states: HashMap<String, Option<String>> = HashMap::new();
    for session in sessions {
        let cid = cursor_id_of(base_agent, agent_id, &format!("{file}#{}", session.id));
        let stored = store.cursor(&cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        let prev_wm = read_opencode_watermark(cursor.as_ref().and_then(|c| c.state.as_deref()));
        if prev_wm.is_some_and(|w| session.updated <= w) {
            continue;
        }
        prev_states.insert(session.id.clone(), cursor.and_then(|c| c.state));
        changed.push(session);
    }

    if changed.is_empty() {
        return Ok((true, false));
    }

    let msg_sql = format!(
        "SELECT id, {} AS type, time_created, \
           json_extract(data, '$.role') AS role, \
           json_type(data, '$.tokens') AS tokens, \
           json_extract(data, '$.tokens.input') AS input, \
           json_extract(data, '$.tokens.output') AS output, \
           json_extract(data, '$.tokens.reasoning') AS reasoning, \
           json_extract(data, '$.tokens.cache.read') AS cache_read, \
           json_extract(data, '$.tokens.cache.write') AS cache_write, \
           json_extract(data, '$.time.created') AS created, \
           json_extract(data, '$.time.completed') AS completed, \
           json_extract(data, '$.status') AS status, \
           json_extract(data, '$.modelID') AS model_id, \
           CASE json_type(data, '$.model') \
             WHEN 'text' THEN json_extract(data, '$.model') \
             WHEN 'object' THEN json_extract(data, '$.model.id') \
           END AS model \
         FROM {} \
         WHERE session_id = ?1{} AND json_valid(data)",
        if layout.typed { "type" } else { "NULL" },
        layout.messages,
        if layout.typed {
            " AND type IN ('assistant', 'compaction')"
        } else {
            ""
        },
    );
    let mut msg_stmt = match conn.prepare(&msg_sql) {
        Ok(s) => s,
        Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
        Err(_) => return Ok((false, true)),
    };

    let mut complete = true;
    for session in changed {
        let mut usage_rows = Vec::new();
        let mut incomplete = false;
        let res = (|| -> rusqlite::Result<()> {
            let mut rows = msg_stmt.query(params![&session.id])?;
            while let Some(row) = rows.next()? {
                let msg_type = row.get_ref(1).ok().and_then(val_text);
                let role = row.get_ref(3).ok().and_then(val_text);
                if !layout.typed && role.as_deref() != Some("assistant") {
                    continue;
                }
                if matches!(row.get_ref(4), Ok(ValueRef::Null)) {
                    continue;
                }
                if skip_copied && let Some(session_created) = session.created {
                    let msg_created = row
                        .get_ref(10)
                        .ok()
                        .and_then(val_i64)
                        .or_else(|| row.get_ref(2).ok().and_then(val_i64));
                    if let Some(mc) = msg_created
                        && mc < session_created
                    {
                        continue;
                    }
                }
                let is_complete = if msg_type.as_deref() == Some("compaction") {
                    let status = row.get_ref(12).ok().and_then(val_text);
                    matches!(status.as_deref(), Some("completed" | "failed"))
                } else {
                    !matches!(row.get_ref(11), Ok(ValueRef::Null))
                };
                if !is_complete {
                    incomplete = true;
                    continue;
                }
                let Some(msg_id) = row.get_ref(0).ok().and_then(val_text) else {
                    continue;
                };
                let input = row.get_ref(5).ok().and_then(val_i64).unwrap_or(0).max(0);
                let output = row.get_ref(6).ok().and_then(val_i64).unwrap_or(0).max(0);
                let reasoning = row.get_ref(7).ok().and_then(val_i64).unwrap_or(0).max(0);
                let cache_read = row.get_ref(8).ok().and_then(val_i64).unwrap_or(0).max(0);
                let cache_write = row.get_ref(9).ok().and_then(val_i64).unwrap_or(0).max(0);
                if input + output + reasoning + cache_read + cache_write == 0 {
                    continue;
                }
                let created = row.get_ref(10).ok().and_then(val_i64);
                let time_created = row.get_ref(2).ok().and_then(val_i64).unwrap_or(0);
                let at = match created {
                    Some(c) if c > 0 => c,
                    _ => time_created,
                };
                let model_raw = row
                    .get_ref(13)
                    .ok()
                    .and_then(val_text)
                    .or_else(|| row.get_ref(14).ok().and_then(val_text));
                usage_rows.push(UsageRowInput {
                    key: format!("{base_agent}:{}:{msg_id}", session.id),
                    source: "log".to_owned(),
                    agent_id: agent_id.to_owned(),
                    session_id: Some(session.id.clone()),
                    project: session.directory.clone(),
                    model: model_raw
                        .as_deref()
                        .map(normalize_model)
                        .unwrap_or_default(),
                    at,
                    input,
                    output,
                    reasoning: Some(reasoning),
                    cache_read,
                    cache_write,
                    cache_write_1h: 0,
                    turn: 0,
                    model_turn: None,
                    cost: None,
                    copied: false,
                    usage_unknown: false,
                });
            }
            Ok(())
        })();

        if let Err(err) = res {
            if is_sqlite_busy(&err) {
                return Ok((false, false));
            }
            complete = false;
            continue;
        }

        let cid = cursor_id_of(base_agent, agent_id, &format!("{file}#{}", session.id));
        let before = prev_states.get(&session.id).cloned().flatten();
        let next_state = if incomplete {
            before.clone()
        } else {
            Some(json!({ "updated": session.updated }).to_string())
        };
        if !usage_rows.is_empty() || next_state != before {
            let sess_cursor = FileCursorInput {
                id: cid,
                agent_id: agent_id.to_owned(),
                size: 0,
                mtime_ns: 0,
                offset: 0,
                tail: None,
                state: next_state,
            };
            store.write_batch(&usage_rows, Some(&sess_cursor), None, now_ms)?;
        }
    }

    Ok((complete, false))
}

pub(super) fn scan_opencode_store(
    store: &mut UsageStore,
    base_agent: &str,
    agent_id: &str,
    files: &[String],
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    for file in files {
        let Ok(Some((size, mtime_ns))) = stat_sqlite_file(file) else {
            continue;
        };
        found_any = true;
        let db_cid = cursor_id_of(base_agent, agent_id, file);
        let stored = store.cursor(&db_cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let (complete, errored) =
            scan_opencode_db(store, file, base_agent, agent_id, true, now_ms)?;
        if errored {
            had_error = true;
        } else if complete {
            let db_cursor = FileCursorInput {
                id: db_cid,
                agent_id: agent_id.to_owned(),
                size,
                mtime_ns,
                offset: 0,
                tail: None,
                state: None,
            };
            store.write_batch(&[], Some(&db_cursor), None, now_ms)?;
        }
    }
    Ok((found_any, had_error))
}

// ---------------------------------------------------------------------------
// ZCode SQLite reader
// ---------------------------------------------------------------------------

fn parse_zcode_timestamp(val: ValueRef<'_>) -> Option<i64> {
    match val {
        ValueRef::Integer(i) if i > 0 => {
            let f = i as f64;
            Some(if f < 1e12 {
                (f * 1000.0).trunc() as i64
            } else {
                i
            })
        }
        ValueRef::Real(f) if f.is_finite() && f > 0.0 => Some(if f < 1e12 {
            (f * 1000.0).trunc() as i64
        } else {
            f.trunc() as i64
        }),
        ValueRef::Text(bytes) => {
            let trimmed = std::str::from_utf8(bytes).ok()?.trim();
            if trimmed.is_empty() {
                return None;
            }
            let mut saw_dot = false;
            let mut saw_digit = false;
            let mut is_num = true;
            for &b in trimmed.as_bytes() {
                if b.is_ascii_digit() {
                    saw_digit = true;
                } else if b == b'.' && !saw_dot && saw_digit {
                    saw_dot = true;
                } else {
                    is_num = false;
                    break;
                }
            }
            if is_num
                && saw_digit
                && !trimmed.ends_with('.')
                && let Ok(f) = trimmed.parse::<f64>()
                && f.is_finite()
                && f > 0.0
            {
                return Some(if f < 1e12 {
                    (f * 1000.0).trunc() as i64
                } else {
                    f.trunc() as i64
                });
            }
            parse_iso_ms(trimmed)
        }
        _ => None,
    }
}

fn read_zcode_watermark(state: Option<&str>) -> Option<String> {
    let val: Value = serde_json::from_str(state?).ok()?;
    val.get("watermark")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn scan_zcode_db(
    store: &mut UsageStore,
    file: &str,
    agent_id: &str,
    fallback_at: i64,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let conn = match open_readonly_ext_db(file) {
        Ok(c) => c,
        Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
        Err(_) => return Ok((false, true)),
    };

    let usage_cols = table_columns(&conn, "model_usage");
    if !usage_cols.contains("id") {
        return Ok((true, false));
    }

    let mut groups = Vec::new();
    {
        let mut stmt = match conn.prepare(
            "SELECT COALESCE(session_id, '') AS session_id, \
               COUNT(*) AS cnt, \
               MAX(COALESCE(completed_at, started_at, '')) AS max_at, \
               SUM(CASE WHEN status = 'running' THEN 1 ELSE 0 END) AS running_cnt \
             FROM model_usage \
             GROUP BY COALESCE(session_id, '')",
        ) {
            Ok(s) => s,
            Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
            Err(_) => return Ok((false, true)),
        };
        let mut rows = match stmt.query([]) {
            Ok(r) => r,
            Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
            Err(_) => return Ok((false, true)),
        };
        loop {
            match rows.next() {
                Ok(Some(row)) => {
                    let sid = row.get_ref(0).ok().and_then(val_text).unwrap_or_default();
                    let cnt = row.get_ref(1).ok().map(val_pos_i64).unwrap_or(0);
                    let max_at = match row.get_ref(2) {
                        Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
                        Ok(ValueRef::Integer(i)) => i.to_string(),
                        Ok(ValueRef::Real(f)) => f.to_string(),
                        _ => String::new(),
                    };
                    let running_cnt = row.get_ref(3).ok().map(val_pos_i64).unwrap_or(0);
                    groups.push((sid, format!("{cnt}:{max_at}"), running_cnt));
                }
                Ok(None) => break,
                Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
                Err(_) => return Ok((false, true)),
            }
        }
    }

    let mut changed = Vec::new();
    let mut prev_states: HashMap<String, Option<String>> = HashMap::new();
    let mut watermarks: HashMap<String, String> = HashMap::new();
    for (sid, wm, running_cnt) in groups {
        let cid = cursor_id_of("zcode", agent_id, &format!("{file}#{sid}"));
        let stored = store.cursor(&cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        let prev_wm = read_zcode_watermark(cursor.as_ref().and_then(|c| c.state.as_deref()));
        if running_cnt == 0 && prev_wm.as_deref() == Some(wm.as_str()) {
            continue;
        }
        prev_states.insert(sid.clone(), cursor.and_then(|c| c.state));
        watermarks.insert(sid.clone(), wm);
        changed.push(sid);
    }

    if changed.is_empty() {
        return Ok((true, false));
    }

    let session_cols = table_columns(&conn, "session");
    let has_session = session_cols.contains("id");
    let has_directory = has_session && session_cols.contains("directory");
    let has_session_updated = has_session && session_cols.contains("time_updated");
    let col = |name: &str| -> String {
        if usage_cols.contains(name) {
            format!("u.{name}")
        } else {
            format!("NULL AS {name}")
        }
    };
    let select_head = format!(
        "SELECT {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {} AS directory, {} AS session_updated \
         FROM model_usage u {}",
        col("id"),
        col("session_id"),
        col("model_id"),
        col("status"),
        col("started_at"),
        col("completed_at"),
        col("input_tokens"),
        col("output_tokens"),
        col("cache_read_input_tokens"),
        col("cache_creation_input_tokens"),
        col("provider_total_tokens"),
        col("computed_total_tokens"),
        if has_directory { "s.directory" } else { "NULL" },
        if has_session_updated {
            "s.time_updated"
        } else {
            "NULL"
        },
        if has_session {
            "LEFT JOIN session s ON s.id = u.session_id"
        } else {
            ""
        },
    );
    let q_by_sid = format!("{select_head} WHERE u.session_id = ?1");
    let q_empty = format!("{select_head} WHERE u.session_id IS NULL OR u.session_id = ''");

    let mut stmt_by_sid = match conn.prepare(&q_by_sid) {
        Ok(s) => s,
        Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
        Err(_) => return Ok((false, true)),
    };
    let mut stmt_empty = match conn.prepare(&q_empty) {
        Ok(s) => s,
        Err(err) if is_sqlite_busy(&err) => return Ok((false, false)),
        Err(_) => return Ok((false, true)),
    };

    let mut complete = true;
    for sid in changed {
        let mut usage_rows = Vec::new();
        let mut has_running = false;
        let res = (|| -> rusqlite::Result<()> {
            let mut rows = if sid.is_empty() {
                stmt_empty.query([])?
            } else {
                stmt_by_sid.query(params![&sid])?
            };
            while let Some(row) = rows.next()? {
                let status = row.get_ref(3).ok().and_then(val_trimmed_text);
                if status
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("running"))
                {
                    has_running = true;
                    continue;
                }
                let Some(id) = row.get_ref(0).ok().and_then(val_trimmed_text) else {
                    continue;
                };
                let raw_input = row.get_ref(6).ok().map(val_pos_i64).unwrap_or(0);
                let output = row.get_ref(7).ok().map(val_pos_i64).unwrap_or(0);
                let cache_read = row.get_ref(8).ok().map(val_pos_i64).unwrap_or(0);
                let cache_write = row.get_ref(9).ok().map(val_pos_i64).unwrap_or(0);
                let reported_total = row
                    .get_ref(10)
                    .ok()
                    .and_then(val_f64)
                    .or_else(|| row.get_ref(11).ok().and_then(val_f64))
                    .map(|v| v.trunc() as i64);
                let input = resolve_zcode_input_tokens(
                    raw_input,
                    output,
                    cache_read,
                    cache_write,
                    reported_total,
                );
                if input + output + cache_read + cache_write == 0 {
                    continue;
                }
                let at = row
                    .get_ref(5)
                    .ok()
                    .and_then(parse_zcode_timestamp)
                    .or_else(|| row.get_ref(4).ok().and_then(parse_zcode_timestamp))
                    .or_else(|| row.get_ref(13).ok().and_then(parse_zcode_timestamp))
                    .unwrap_or(fallback_at);
                let session_id = row.get_ref(1).ok().and_then(val_trimmed_text);
                let model = row
                    .get_ref(2)
                    .ok()
                    .and_then(val_trimmed_text)
                    .as_deref()
                    .map(normalize_model)
                    .unwrap_or_default();
                let project = row.get_ref(12).ok().and_then(val_trimmed_text);
                usage_rows.push(UsageRowInput {
                    key: format!("zcode:{id}"),
                    source: "log".to_owned(),
                    agent_id: agent_id.to_owned(),
                    session_id,
                    project,
                    model,
                    at,
                    input,
                    output,
                    reasoning: None,
                    cache_read,
                    cache_write,
                    cache_write_1h: 0,
                    turn: 0,
                    model_turn: None,
                    cost: None,
                    copied: false,
                    usage_unknown: false,
                });
            }
            Ok(())
        })();

        if let Err(err) = res {
            if is_sqlite_busy(&err) {
                return Ok((false, false));
            }
            complete = false;
            continue;
        }

        let cid = cursor_id_of("zcode", agent_id, &format!("{file}#{sid}"));
        let before = prev_states.get(&sid).cloned().flatten();
        let wm = watermarks.get(&sid).map(String::as_str).unwrap_or("");
        let next_state = if has_running {
            before.clone()
        } else {
            Some(json!({ "watermark": wm }).to_string())
        };
        if !usage_rows.is_empty() || next_state != before {
            let sess_cursor = FileCursorInput {
                id: cid,
                agent_id: agent_id.to_owned(),
                size: 0,
                mtime_ns: 0,
                offset: 0,
                tail: None,
                state: next_state,
            };
            store.write_batch(&usage_rows, Some(&sess_cursor), None, now_ms)?;
        }
    }

    Ok((complete, false))
}

pub(super) fn scan_zcode(
    store: &mut UsageStore,
    agent_id: &str,
    files: &[String],
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    for file in files {
        let Ok(Some((size, mtime_ns))) = stat_sqlite_file(file) else {
            continue;
        };
        found_any = true;
        let db_cid = cursor_id_of("zcode", agent_id, file);
        let stored = store.cursor(&db_cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let fallback_at = (mtime_ns / 1_000_000) as i64;
        let (complete, errored) = scan_zcode_db(store, file, agent_id, fallback_at, now_ms)?;
        if errored {
            had_error = true;
        } else if complete {
            let db_cursor = FileCursorInput {
                id: db_cid,
                agent_id: agent_id.to_owned(),
                size,
                mtime_ns,
                offset: 0,
                tail: None,
                state: None,
            };
            store.write_batch(&[], Some(&db_cursor), None, now_ms)?;
        }
    }
    Ok((found_any, had_error))
}

// ---------------------------------------------------------------------------
// Devin SQLite reader (`sessions.db`)
// ---------------------------------------------------------------------------

const DEVIN_REQUESTS_SQL: &str = "
  SELECT s.id AS session, s.working_directory AS project, s.model AS session_model,
    n.created_at AS node_at,
    json_extract(n.chat_message, '$.message_id') AS message,
    json_extract(n.chat_message, '$.metadata.request_id') AS request,
    json_extract(n.chat_message, '$.metadata.generation_model') AS model,
    json_extract(n.chat_message, '$.metadata.created_at') AS at,
    json_extract(n.chat_message, '$.metadata.metrics.input_tokens') AS input,
    json_extract(n.chat_message, '$.metadata.metrics.output_tokens') AS output,
    json_extract(n.chat_message, '$.metadata.metrics.cache_read_tokens') AS cache_read,
    json_extract(n.chat_message, '$.metadata.metrics.cache_creation_tokens') AS cache_write
  FROM sessions s JOIN message_nodes n ON n.session_id = s.id
  WHERE s.last_activity_at >= ?1 AND json_valid(n.chat_message)
    AND json_type(n.chat_message, '$.metadata.metrics') = 'object'
  ORDER BY n.row_id
";

fn devin_model_of(name: Option<&str>) -> String {
    let norm = name.map(normalize_model).unwrap_or_default();
    for suffix in ["-minimal", "-low", "-medium", "-high", "-xhigh", "-max"] {
        if let Some(stripped) = norm.strip_suffix(suffix) {
            return stripped.to_owned();
        }
    }
    norm
}

pub(super) fn scan_devin(
    store: &mut UsageStore,
    agent_id: &str,
    files: &[String],
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let mut found_any = false;
    let mut had_error = false;
    for file in files {
        let Ok(Some((size, mtime_ns))) = stat_sqlite_file(file) else {
            continue;
        };
        found_any = true;
        let cid = cursor_id_of("devin", agent_id, file);
        let stored = store.cursor(&cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let since = cursor.as_ref().map(|c| c.offset as i64).unwrap_or(0);
        let conn = match open_readonly_ext_db(file) {
            Ok(c) => c,
            Err(err) if is_sqlite_busy(&err) => continue,
            Err(_) => {
                had_error = true;
                continue;
            }
        };
        let known: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE type = 'table' AND name IN ('sessions', 'message_nodes')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if known != 2 {
            let db_cursor = FileCursorInput {
                id: cid,
                agent_id: agent_id.to_owned(),
                size,
                mtime_ns,
                offset: 0,
                tail: None,
                state: None,
            };
            store.write_batch(&[], Some(&db_cursor), None, now_ms)?;
            continue;
        }
        let latest = conn
            .query_row("SELECT MAX(last_activity_at) FROM sessions", [], |r| {
                Ok(r.get_ref(0).ok().map(val_pos_i64).unwrap_or(0))
            })
            .unwrap_or(0);
        let from = if latest < since { 0 } else { since };

        let mut rows_by_key: HashMap<String, UsageRowInput> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        let query_ok = (|| -> rusqlite::Result<()> {
            let mut stmt = conn.prepare(DEVIN_REQUESTS_SQL)?;
            let mut q = stmt.query(params![from])?;
            while let Some(r) = q.next()? {
                let req_id = r.get_ref(5).ok().and_then(val_trimmed_text);
                let msg_id = r.get_ref(4).ok().and_then(val_trimmed_text);
                let Some(id) = req_id.or(msg_id) else {
                    continue;
                };
                let input = r.get_ref(8).ok().map(val_pos_i64).unwrap_or(0);
                let output = r.get_ref(9).ok().map(val_pos_i64).unwrap_or(0);
                let cache_read = r.get_ref(10).ok().map(val_pos_i64).unwrap_or(0);
                let cache_write = r.get_ref(11).ok().map(val_pos_i64).unwrap_or(0);
                if input + output + cache_read + cache_write == 0 {
                    continue;
                }
                let at = r
                    .get_ref(7)
                    .ok()
                    .and_then(val_trimmed_text)
                    .as_deref()
                    .and_then(parse_iso_ms)
                    .unwrap_or_else(|| r.get_ref(3).ok().map(val_pos_i64).unwrap_or(0) * 1000);
                let model = devin_model_of(
                    r.get_ref(6)
                        .ok()
                        .and_then(val_trimmed_text)
                        .or_else(|| r.get_ref(2).ok().and_then(val_trimmed_text))
                        .as_deref(),
                );
                let key = format!("devin:{id}");
                if !rows_by_key.contains_key(&key) {
                    order.push(key.clone());
                }
                rows_by_key.insert(
                    key.clone(),
                    UsageRowInput {
                        key,
                        source: "log".to_owned(),
                        agent_id: agent_id.to_owned(),
                        session_id: r.get_ref(0).ok().and_then(val_trimmed_text),
                        project: r.get_ref(1).ok().and_then(val_trimmed_text),
                        model,
                        at,
                        input,
                        output,
                        reasoning: None,
                        cache_read,
                        cache_write,
                        cache_write_1h: 0,
                        turn: 0,
                        model_turn: None,
                        cost: None,
                        copied: false,
                        usage_unknown: false,
                    },
                );
            }
            Ok(())
        })();

        if let Err(err) = query_ok {
            if !is_sqlite_busy(&err) {
                had_error = true;
            }
            continue;
        }
        let rows: Vec<UsageRowInput> = order
            .into_iter()
            .filter_map(|k| rows_by_key.remove(&k))
            .collect();
        let db_cursor = FileCursorInput {
            id: cid,
            agent_id: agent_id.to_owned(),
            size,
            mtime_ns,
            offset: latest.max(0) as u64,
            tail: None,
            state: None,
        };
        store.write_batch(&rows, Some(&db_cursor), None, now_ms)?;
    }
    Ok((found_any, had_error))
}

// ---------------------------------------------------------------------------
// Shared timestamp & path helpers for MiniMax, Goose, and Hermes
// ---------------------------------------------------------------------------

fn is_bare_sqlite_utc(raw: &str) -> bool {
    let b = raw.as_bytes();
    if b.len() < 16 {
        return false;
    }
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if !digits(0..4)
        || b[4] != b'-'
        || !digits(5..7)
        || b[7] != b'-'
        || !digits(8..10)
        || !matches!(b[10], b' ' | b'T')
        || !digits(11..13)
        || b[13] != b':'
        || !digits(14..16)
    {
        return false;
    }
    let rest = &b[16..];
    if rest.is_empty() {
        return true;
    }
    if rest.len() < 3 || rest[0] != b':' || !rest[1..3].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let frac = &rest[3..];
    frac.is_empty()
        || (frac.len() >= 2 && frac[0] == b'.' && frac[1..].iter().all(u8::is_ascii_digit))
}

fn parse_sqlite_timestamp(val: ValueRef<'_>) -> Option<i64> {
    if let Some(ms) = parse_zcode_timestamp(val) {
        return Some(ms);
    }
    let ValueRef::Text(bytes) = val else {
        return None;
    };
    let raw = std::str::from_utf8(bytes).ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    if is_bare_sqlite_utc(raw) {
        let mut normalized = raw.replace(' ', "T");
        if normalized.len() == 16 {
            normalized.push_str(":00");
        }
        normalized.push('Z');
        return parse_iso_ms(&normalized);
    }
    let replaced = raw.replace(' ', "T");
    parse_iso_ms(&replaced)
}

fn dedupe_db_paths(paths: Vec<String>, is_windows: bool) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for file in paths {
        let key = if is_windows {
            file.to_ascii_lowercase()
        } else {
            file.clone()
        };
        if seen.insert(key) {
            out.push(file);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// MiniMax Code SQLite reader (`runtime-state.sqlite`)
// ---------------------------------------------------------------------------

fn strip_minimax_provider_prefix(raw: &str) -> &str {
    let without_custom = raw.strip_prefix("custom_provider:").unwrap_or(raw);
    match without_custom.find('/') {
        Some(idx) => &without_custom[idx + 1..],
        None => without_custom,
    }
}

fn resolve_minimax_paths(roots: &[String], is_windows: bool) -> Vec<String> {
    let mut list = Vec::new();
    for raw in roots {
        if raw.ends_with(".sqlite") || raw.ends_with(".db") {
            list.push(raw.clone());
            continue;
        }
        let v2 = join_platform(
            &join_platform(&join_platform(raw, "v2", is_windows), "sqlite", is_windows),
            "runtime-state.sqlite",
            is_windows,
        );
        let sqlite_dir = join_platform(
            &join_platform(raw, "sqlite", is_windows),
            "runtime-state.sqlite",
            is_windows,
        );
        if Path::new(&v2).exists() {
            list.push(v2);
        } else if Path::new(&sqlite_dir).exists() {
            list.push(sqlite_dir);
        } else {
            list.push(join_platform(raw, "runtime-state.sqlite", is_windows));
        }
    }
    dedupe_db_paths(list, is_windows)
}

pub(super) fn scan_minimax(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let files = resolve_minimax_paths(roots, is_windows);
    let mut found_any = false;
    let mut had_error = false;

    for file in files {
        let Ok(Some((size, mtime_ns))) = stat_sqlite_file(&file) else {
            continue;
        };
        found_any = true;
        let cid = cursor_id_of("minimax", agent_id, &file);
        let stored = store.cursor(&cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }

        let conn = match open_readonly_ext_db(&file) {
            Ok(c) => c,
            Err(err) if is_sqlite_busy(&err) => continue,
            Err(_) => {
                had_error = true;
                continue;
            }
        };

        let mut tables = HashSet::new();
        {
            let Ok(mut stmt) = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
            else {
                had_error = true;
                continue;
            };
            let Ok(mut rows) = stmt.query([]) else {
                had_error = true;
                continue;
            };
            let mut read_err = false;
            loop {
                match rows.next() {
                    Ok(Some(r)) => {
                        if let Ok(name) = r.get::<_, String>(0) {
                            tables.insert(name);
                        }
                    }
                    Ok(None) => break,
                    Err(err) if is_sqlite_busy(&err) => {
                        read_err = true;
                        break;
                    }
                    Err(_) => {
                        had_error = true;
                        read_err = true;
                        break;
                    }
                }
            }
            if read_err {
                continue;
            }
        }
        if !tables.contains("local_runtime_token_usage") {
            continue;
        }
        let usage_cols = table_columns(&conn, "local_runtime_token_usage");
        if !usage_cols.contains("id") {
            continue;
        }
        let session_cols = if tables.contains("local_runtime_sessions") {
            table_columns(&conn, "local_runtime_sessions")
        } else {
            HashSet::new()
        };
        let has_session_join = session_cols.contains("session_id");
        let has_proj_ws = session_cols.contains("project_workspace_dir");
        let has_ws = session_cols.contains("workspace_dir");
        let col = |name: &str| -> String {
            if usage_cols.contains(name) {
                format!("u.{name}")
            } else {
                format!("NULL AS {name}")
            }
        };
        let project_select = if has_session_join && has_proj_ws && has_ws {
            "COALESCE(s.project_workspace_dir, s.workspace_dir) AS project_dir"
        } else if has_session_join && has_proj_ws {
            "s.project_workspace_dir AS project_dir"
        } else if has_session_join && has_ws {
            "s.workspace_dir AS project_dir"
        } else {
            "NULL AS project_dir"
        };
        let query = format!(
            "SELECT u.id, {}, {}, {}, {}, {}, {}, {}, {}, {}, {project_select} \
             FROM local_runtime_token_usage u {} \
             WHERE u.id > ?1 ORDER BY u.id ASC",
            col("session_id"),
            col("model"),
            col("ts"),
            col("input_tokens"),
            col("output_tokens"),
            col("reasoning_tokens"),
            col("cache_read_tokens"),
            col("cache_write_tokens"),
            col("cost_usd"),
            if has_session_join {
                "LEFT JOIN local_runtime_sessions s ON s.session_id = u.session_id"
            } else {
                ""
            },
        );

        let last_id = cursor.as_ref().map(|c| c.offset as i64).unwrap_or(0);
        let fallback_at = (mtime_ns / 1_000_000) as i64;
        let mut usage_rows = Vec::new();
        let mut max_id = last_id;

        let res = (|| -> rusqlite::Result<()> {
            let mut stmt = conn.prepare(&query)?;
            let mut q = stmt.query(params![last_id])?;
            while let Some(r) = q.next()? {
                let id = r.get_ref(0).ok().map(val_pos_i64).unwrap_or(0);
                if id > max_id {
                    max_id = id;
                }
                let input = r.get_ref(4).ok().map(val_pos_i64).unwrap_or(0);
                let output = r.get_ref(5).ok().map(val_pos_i64).unwrap_or(0);
                let reasoning = r.get_ref(6).ok().map(val_pos_i64).unwrap_or(0);
                let cache_read = r.get_ref(7).ok().map(val_pos_i64).unwrap_or(0);
                let cache_write = r.get_ref(8).ok().map(val_pos_i64).unwrap_or(0);
                if input == 0
                    && output == 0
                    && reasoning == 0
                    && cache_read == 0
                    && cache_write == 0
                {
                    continue;
                }
                let session_id = r.get_ref(1).ok().and_then(val_trimmed_text);
                let model = r
                    .get_ref(2)
                    .ok()
                    .and_then(val_trimmed_text)
                    .map(|raw| normalize_model(strip_minimax_provider_prefix(&raw)))
                    .unwrap_or_default();
                let cost = r.get_ref(9).ok().and_then(val_f64).filter(|&c| c > 0.0);
                let at = r
                    .get_ref(3)
                    .ok()
                    .and_then(parse_sqlite_timestamp)
                    .unwrap_or(fallback_at);
                usage_rows.push(UsageRowInput {
                    key: format!(
                        "minimax:{}:{id}",
                        session_id.as_deref().unwrap_or("unknown")
                    ),
                    source: "log".to_owned(),
                    agent_id: agent_id.to_owned(),
                    session_id,
                    project: r.get_ref(10).ok().and_then(val_trimmed_text),
                    model,
                    at,
                    input,
                    output,
                    reasoning: (reasoning > 0).then_some(reasoning),
                    cache_read,
                    cache_write,
                    cache_write_1h: 0,
                    turn: 0,
                    model_turn: None,
                    cost,
                    copied: false,
                    usage_unknown: false,
                });
            }
            Ok(())
        })();

        if let Err(err) = res {
            if !is_sqlite_busy(&err) {
                had_error = true;
            }
            continue;
        }
        let db_cursor = FileCursorInput {
            id: cid,
            agent_id: agent_id.to_owned(),
            size,
            mtime_ns,
            offset: max_id.max(0) as u64,
            tail: None,
            state: None,
        };
        store.write_batch(&usage_rows, Some(&db_cursor), None, now_ms)?;
    }

    Ok((found_any, had_error))
}

// ---------------------------------------------------------------------------
// Goose SQLite reader (`sessions.db`)
// ---------------------------------------------------------------------------

const GOOSE_STATE_VERSION: u32 = 1;
const GOOSE_CARRIED_FORWARD: &str = "carried_forward";
const GOOSE_SESSION_MODEL: &str = "CASE WHEN json_valid(s.model_config_json) \
    THEN json_extract(s.model_config_json, '$.model_name') END";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GooseState {
    v: u32,
    carried: BTreeMap<String, String>,
}

fn restore_goose_state(cursor: Option<&FileCursor>) -> Option<GooseState> {
    let raw = cursor?.state.as_deref()?;
    let val: Value = serde_json::from_str(raw).ok()?;
    let obj = val.as_object()?;
    if obj.get("v")?.as_u64()? != u64::from(GOOSE_STATE_VERSION) {
        return None;
    }
    let carried_obj = obj.get("carried")?.as_object()?;
    let mut carried = BTreeMap::new();
    for (k, v) in carried_obj {
        if let Some(s) = v.as_str() {
            carried.insert(k.clone(), s.to_owned());
        }
    }
    Some(GooseState {
        v: GOOSE_STATE_VERSION,
        carried,
    })
}

fn resolve_goose_paths(roots: &[String], is_windows: bool) -> Vec<String> {
    let mut list = Vec::new();
    for raw in roots {
        if raw.ends_with(".db") || raw.ends_with(".sqlite") {
            list.push(raw.clone());
            continue;
        }
        let s1 = join_platform(
            &join_platform(raw, "sessions", is_windows),
            "sessions.db",
            is_windows,
        );
        let s2 = join_platform(
            &join_platform(
                &join_platform(raw, "data", is_windows),
                "sessions",
                is_windows,
            ),
            "sessions.db",
            is_windows,
        );
        if Path::new(&s1).exists() {
            list.push(s1);
        } else if Path::new(&s2).exists() {
            list.push(s2);
        } else {
            list.push(join_platform(raw, "sessions.db", is_windows));
        }
    }
    dedupe_db_paths(list, is_windows)
}

fn read_goose_ledger_rows(
    conn: &Connection,
    session_cols: &HashSet<String>,
    last_id: i64,
    agent_id: &str,
    fallback_at: i64,
) -> rusqlite::Result<(Vec<UsageRowInput>, i64)> {
    let ledger_cols = table_columns(conn, "usage_ledger");
    let col = |name: &str| -> String {
        if ledger_cols.contains(name) {
            format!("u.{name}")
        } else {
            format!("NULL AS {name}")
        }
    };
    let session_model = if session_cols.contains("model_config_json") {
        GOOSE_SESSION_MODEL
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT u.id, u.session_id, {}, {}, {}, {}, {}, {}, {}, {}, {} AS working_dir, {session_model} AS session_model \
         FROM usage_ledger u \
         LEFT JOIN sessions s ON s.id = u.session_id \
         WHERE u.id > ?1 \
         ORDER BY u.id ASC",
        col("created_timestamp"),
        col("model"),
        col("input_tokens"),
        col("output_tokens"),
        col("cache_read_tokens"),
        col("cache_write_tokens"),
        col("cost"),
        col("cost_source"),
        if session_cols.contains("working_dir") {
            "s.working_dir"
        } else {
            "NULL"
        },
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut q = stmt.query(params![last_id])?;
    let mut rows = Vec::new();
    let mut max_id = last_id;
    while let Some(r) = q.next()? {
        let id = r.get_ref(0).ok().map(val_pos_i64).unwrap_or(0);
        if id > max_id {
            max_id = id;
        }
        let cost_source = r.get_ref(9).ok().and_then(val_trimmed_text);
        if cost_source.as_deref() == Some(GOOSE_CARRIED_FORWARD) {
            continue;
        }
        let Some(session_id) = r.get_ref(1).ok().and_then(val_trimmed_text) else {
            continue;
        };
        let total = r.get_ref(4).ok().map(val_pos_i64).unwrap_or(0);
        let output = r.get_ref(5).ok().map(val_pos_i64).unwrap_or(0);
        let cache_read = r.get_ref(6).ok().map(val_pos_i64).unwrap_or(0);
        let cache_write = r.get_ref(7).ok().map(val_pos_i64).unwrap_or(0);
        let input = total
            .saturating_sub(cache_read)
            .saturating_sub(cache_write)
            .max(0);
        if input + output + cache_read + cache_write == 0 {
            continue;
        }
        let raw_cost = r.get_ref(8).ok().and_then(val_f64);
        let cost = if cost_source.as_deref() == Some("provider_reported") {
            raw_cost.filter(|&c| c >= 0.0)
        } else {
            None
        };
        let model = r
            .get_ref(3)
            .ok()
            .and_then(val_trimmed_text)
            .or_else(|| r.get_ref(11).ok().and_then(val_trimmed_text))
            .as_deref()
            .map(normalize_model)
            .unwrap_or_default();
        let at = r
            .get_ref(2)
            .ok()
            .and_then(parse_sqlite_timestamp)
            .unwrap_or(fallback_at);
        rows.push(UsageRowInput {
            key: format!("goose:{session_id}:{id}"),
            source: "log".to_owned(),
            agent_id: agent_id.to_owned(),
            session_id: Some(session_id),
            project: r.get_ref(10).ok().and_then(val_trimmed_text),
            model,
            at,
            input,
            output,
            reasoning: None,
            cache_read,
            cache_write,
            cache_write_1h: 0,
            turn: 0,
            model_turn: None,
            cost,
            copied: false,
            usage_unknown: false,
        });
    }
    Ok((rows, max_id))
}

fn read_goose_carried_rows(
    conn: &Connection,
    session_cols: &HashSet<String>,
    has_ledger: bool,
    state: &GooseState,
    agent_id: &str,
    fallback_at: i64,
) -> rusqlite::Result<(Vec<UsageRowInput>, BTreeMap<String, String>)> {
    let acc_names = ["input", "output", "cache_read", "cache_write"];
    if !acc_names
        .iter()
        .any(|name| session_cols.contains(&format!("accumulated_{name}_tokens")))
    {
        return Ok((Vec::new(), BTreeMap::new()));
    }
    let acc = |name: &str| -> String {
        if session_cols.contains(&format!("accumulated_{name}_tokens")) {
            format!("COALESCE(s.accumulated_{name}_tokens, 0)")
        } else {
            "0".to_owned()
        }
    };
    let ledger = if has_ledger {
        format!(
            "LEFT JOIN ( \
               SELECT session_id, \
                 SUM(COALESCE(input_tokens, 0)) AS input, \
                 SUM(COALESCE(output_tokens, 0)) AS output, \
                 SUM(COALESCE(cache_read_tokens, 0)) AS cache_read, \
                 SUM(COALESCE(cache_write_tokens, 0)) AS cache_write \
               FROM usage_ledger \
               WHERE COALESCE(cost_source, '') != '{GOOSE_CARRIED_FORWARD}' \
               GROUP BY session_id \
             ) l ON l.session_id = s.id"
        )
    } else {
        String::new()
    };
    let used = |name: &str| -> String {
        if has_ledger {
            format!("COALESCE(l.{name}, 0)")
        } else {
            "0".to_owned()
        }
    };
    let opt = |name: &str| -> String {
        if session_cols.contains(name) {
            format!("s.{name}")
        } else {
            "NULL".to_owned()
        }
    };
    let sql = format!(
        "SELECT s.id, {} AS working_dir, {} AS created_at, {} AS updated_at, {} AS session_model, \
           MAX({} - {}, 0) AS input, \
           MAX({} - {}, 0) AS output, \
           MAX({} - {}, 0) AS cache_read, \
           MAX({} - {}, 0) AS cache_write \
         FROM sessions s {ledger}",
        opt("working_dir"),
        opt("created_at"),
        opt("updated_at"),
        if session_cols.contains("model_config_json") {
            GOOSE_SESSION_MODEL
        } else {
            "NULL"
        },
        acc("input"),
        used("input"),
        acc("output"),
        used("output"),
        acc("cache_read"),
        used("cache_read"),
        acc("cache_write"),
        used("cache_write"),
    );

    let mut stmt = conn.prepare(&sql)?;
    let mut q = stmt.query([])?;
    let mut rows = Vec::new();
    let mut carried = BTreeMap::new();
    while let Some(r) = q.next()? {
        let Some(session_id) = r.get_ref(0).ok().and_then(val_trimmed_text) else {
            continue;
        };
        let total = r.get_ref(5).ok().map(val_pos_i64).unwrap_or(0);
        let output = r.get_ref(6).ok().map(val_pos_i64).unwrap_or(0);
        let cache_read = r.get_ref(7).ok().map(val_pos_i64).unwrap_or(0);
        let cache_write = r.get_ref(8).ok().map(val_pos_i64).unwrap_or(0);
        let sig = format!("{total},{output},{cache_read},{cache_write}");
        let empty = total + output + cache_read + cache_write == 0;
        if !empty {
            carried.insert(session_id.clone(), sig.clone());
        }
        let before = state.carried.get(&session_id).map(String::as_str);
        if before == Some(sig.as_str()) || (empty && before.is_none()) {
            continue;
        }
        let at = r
            .get_ref(2)
            .ok()
            .and_then(parse_sqlite_timestamp)
            .or_else(|| r.get_ref(3).ok().and_then(parse_sqlite_timestamp))
            .unwrap_or(fallback_at);
        let model = r
            .get_ref(4)
            .ok()
            .and_then(val_trimmed_text)
            .as_deref()
            .map(normalize_model)
            .unwrap_or_default();
        rows.push(UsageRowInput {
            key: format!("goose:{session_id}:carried"),
            source: "log".to_owned(),
            agent_id: agent_id.to_owned(),
            session_id: Some(session_id),
            project: r.get_ref(1).ok().and_then(val_trimmed_text),
            model,
            at,
            input: total
                .saturating_sub(cache_read)
                .saturating_sub(cache_write)
                .max(0),
            output,
            reasoning: None,
            cache_read,
            cache_write,
            cache_write_1h: 0,
            turn: 0,
            model_turn: None,
            cost: None,
            copied: false,
            usage_unknown: false,
        });
    }
    Ok((rows, carried))
}

pub(super) fn scan_goose(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let files = resolve_goose_paths(roots, is_windows);
    let mut found_any = false;
    let mut had_error = false;

    for file in files {
        let Ok(Some((size, mtime_ns))) = stat_sqlite_file(&file) else {
            continue;
        };
        found_any = true;
        let cid = cursor_id_of("goose", agent_id, &file);
        let stored = store.cursor(&cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let conn = match open_readonly_ext_db(&file) {
            Ok(c) => c,
            Err(err) if is_sqlite_busy(&err) => continue,
            Err(_) => {
                had_error = true;
                continue;
            }
        };

        let res = (|| -> rusqlite::Result<Option<(Vec<UsageRowInput>, i64, GooseState)>> {
            let mut tables = HashSet::new();
            {
                let mut stmt =
                    conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
                let mut rows = stmt.query([])?;
                while let Some(r) = rows.next()? {
                    if let Ok(name) = r.get::<_, String>(0) {
                        tables.insert(name);
                    }
                }
            }
            if !tables.contains("sessions") {
                return Ok(None);
            }
            let session_cols = table_columns(&conn, "sessions");
            let has_ledger = tables.contains("usage_ledger");
            let fallback_at = (mtime_ns / 1_000_000) as i64;

            let mut state = restore_goose_state(cursor.as_ref());
            let mut last_id = if state.is_some() {
                cursor.as_ref().map(|c| c.offset as i64).unwrap_or(0)
            } else {
                0
            };
            if has_ledger && last_id > 0 {
                let top = conn
                    .query_row("SELECT MAX(id) FROM usage_ledger", [], |r| {
                        Ok(r.get_ref(0).ok().map(val_pos_i64).unwrap_or(0))
                    })
                    .unwrap_or(0);
                if top < last_id {
                    last_id = 0;
                    state = None;
                }
            }
            let state = state.unwrap_or(GooseState {
                v: GOOSE_STATE_VERSION,
                carried: BTreeMap::new(),
            });

            let (mut rows, max_id) = if has_ledger {
                read_goose_ledger_rows(&conn, &session_cols, last_id, agent_id, fallback_at)?
            } else {
                (Vec::new(), 0)
            };
            let (carried_rows, next_carried) = read_goose_carried_rows(
                &conn,
                &session_cols,
                has_ledger,
                &state,
                agent_id,
                fallback_at,
            )?;
            rows.extend(carried_rows);
            Ok(Some((
                rows,
                max_id,
                GooseState {
                    v: GOOSE_STATE_VERSION,
                    carried: next_carried,
                },
            )))
        })();

        match res {
            Ok(Some((rows, max_id, next_state))) => {
                let db_cursor = FileCursorInput {
                    id: cid,
                    agent_id: agent_id.to_owned(),
                    size,
                    mtime_ns,
                    offset: max_id.max(0) as u64,
                    tail: None,
                    state: serde_json::to_string(&next_state).ok(),
                };
                store.write_batch(&rows, Some(&db_cursor), None, now_ms)?;
            }
            Ok(None) => {}
            Err(err) => {
                if !is_sqlite_busy(&err) {
                    had_error = true;
                }
            }
        }
    }

    Ok((found_any, had_error))
}

// ---------------------------------------------------------------------------
// Hermes Agent SQLite reader (`state.db` + `profiles/*/state.db`)
// ---------------------------------------------------------------------------

const HERMES_STATE_VERSION: u32 = 1;
const HERMES_LEFTOVER_MARK: &str = "+";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HermesState {
    v: u32,
    sessions: BTreeMap<String, String>,
}

#[derive(Default, Clone, Copy)]
struct HermesCounts {
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    actual_cost: f64,
}

impl HermesCounts {
    fn is_empty(&self) -> bool {
        self.input + self.output + self.cache_read + self.cache_write == 0
    }

    fn format_key(&self) -> String {
        let cost_str = if self.actual_cost == 0.0 {
            "0".to_owned()
        } else {
            format!("{}", self.actual_cost)
        };
        format!(
            "{},{},{},{},{cost_str}",
            self.input, self.output, self.cache_read, self.cache_write
        )
    }
}

struct HermesModelUsage {
    route: String,
    model: Option<String>,
    first_seen: Option<i64>,
    cost_status: Option<String>,
    counts: HermesCounts,
}

struct HermesSession {
    id: String,
    cwd: Option<String>,
    model: Option<String>,
    started_at: Option<i64>,
    cost_status: Option<String>,
    counts: HermesCounts,
    usage: Vec<HermesModelUsage>,
}

fn hermes_model_of(raw: Option<&str>) -> String {
    match raw {
        Some(m) if !m.eq_ignore_ascii_case("unknown") => normalize_model(m),
        _ => String::new(),
    }
}

fn hermes_ms_of(val: ValueRef<'_>) -> Option<i64> {
    let f = val_f64(val)?;
    if f <= 0.0 {
        return None;
    }
    Some(if f < 1e12 {
        (f * 1000.0).trunc() as i64
    } else {
        f.trunc() as i64
    })
}

fn hermes_money(val: ValueRef<'_>) -> f64 {
    val_f64(val).filter(|&v| v > 0.0).unwrap_or(0.0)
}

fn restore_hermes_state(cursor: Option<&FileCursor>) -> HermesState {
    if let Some(raw) = cursor.and_then(|c| c.state.as_deref())
        && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw)
        && obj.get("v").and_then(Value::as_u64) == Some(u64::from(HERMES_STATE_VERSION))
        && let Some(sess_obj) = obj.get("sessions").and_then(Value::as_object)
    {
        let mut sessions = BTreeMap::new();
        for (k, v) in sess_obj {
            if let Some(s) = v.as_str() {
                sessions.insert(k.clone(), s.to_owned());
            }
        }
        return HermesState {
            v: HERMES_STATE_VERSION,
            sessions,
        };
    }
    HermesState {
        v: HERMES_STATE_VERSION,
        sessions: BTreeMap::new(),
    }
}

fn hermes_opt_ms_str(v: Option<i64>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "null".to_owned(),
    }
}

fn hermes_digest_of(session: &HermesSession) -> String {
    let mut parts = Vec::with_capacity(6 + session.usage.len() * 4);
    parts.push(session.id.clone());
    parts.push(session.cwd.clone().unwrap_or_default());
    parts.push(session.model.clone().unwrap_or_default());
    parts.push(hermes_opt_ms_str(session.started_at));
    parts.push(session.counts.format_key());
    parts.push(session.cost_status.clone().unwrap_or_default());

    let mut sorted: Vec<&HermesModelUsage> = session.usage.iter().collect();
    sorted.sort_by(|a, b| a.route.cmp(&b.route));
    for item in sorted {
        parts.push(item.route.clone());
        parts.push(item.counts.format_key());
        parts.push(item.cost_status.clone().unwrap_or_default());
        parts.push(hermes_opt_ms_str(item.first_seen));
    }
    let joined = parts.join("\n");
    sha1_hex_16(&[joined.as_bytes()])
}

fn hermes_row_of(
    key: String,
    session: &HermesSession,
    agent_id: &str,
    model: String,
    at: i64,
    counts: HermesCounts,
    cost_status: Option<&str>,
) -> UsageRowInput {
    let cost = if cost_status == Some("actual") && counts.actual_cost > 0.0 {
        Some(counts.actual_cost)
    } else {
        None
    };
    UsageRowInput {
        key,
        source: "log".to_owned(),
        agent_id: agent_id.to_owned(),
        session_id: Some(session.id.clone()),
        project: session.cwd.clone(),
        model,
        at,
        input: counts.input,
        output: counts.output,
        reasoning: None,
        cache_read: counts.cache_read,
        cache_write: counts.cache_write,
        cache_write_1h: 0,
        turn: 0,
        model_turn: None,
        cost,
        copied: false,
        usage_unknown: false,
    }
}

pub(super) fn read_hermes_db(
    conn: &Connection,
    agent_id: &str,
    fallback_at: i64,
    cursor: Option<&FileCursor>,
) -> rusqlite::Result<Option<(Vec<UsageRowInput>, String)>> {
    let mut tables = HashSet::new();
    {
        let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            if let Ok(name) = r.get::<_, String>(0) {
                tables.insert(name);
            }
        }
    }
    if !tables.contains("sessions") {
        return Ok(None);
    }

    let session_cols = table_columns(conn, "sessions");
    let scol = |name: &str| -> String {
        if session_cols.contains(name) {
            name.to_owned()
        } else {
            format!("NULL AS {name}")
        }
    };
    let mut sessions_map: HashMap<String, HermesSession> = HashMap::new();
    let mut session_order: Vec<String> = Vec::new();
    {
        let sql = format!(
            "SELECT id, {}, {}, {}, {}, {}, {}, {}, {}, {} FROM sessions",
            scol("cwd"),
            scol("model"),
            scol("started_at"),
            scol("input_tokens"),
            scol("output_tokens"),
            scol("cache_read_tokens"),
            scol("cache_write_tokens"),
            scol("actual_cost_usd"),
            scol("cost_status"),
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut q = stmt.query([])?;
        while let Some(r) = q.next()? {
            let Some(id) = r.get_ref(0).ok().and_then(val_trimmed_text) else {
                continue;
            };
            if !sessions_map.contains_key(&id) {
                session_order.push(id.clone());
            }
            sessions_map.insert(
                id.clone(),
                HermesSession {
                    id,
                    cwd: r.get_ref(1).ok().and_then(val_trimmed_text),
                    model: r.get_ref(2).ok().and_then(val_trimmed_text),
                    started_at: r.get_ref(3).ok().and_then(hermes_ms_of),
                    counts: HermesCounts {
                        input: r.get_ref(4).ok().map(val_pos_i64).unwrap_or(0),
                        output: r.get_ref(5).ok().map(val_pos_i64).unwrap_or(0),
                        cache_read: r.get_ref(6).ok().map(val_pos_i64).unwrap_or(0),
                        cache_write: r.get_ref(7).ok().map(val_pos_i64).unwrap_or(0),
                        actual_cost: r.get_ref(8).ok().map(hermes_money).unwrap_or(0.0),
                    },
                    cost_status: r.get_ref(9).ok().and_then(val_trimmed_text),
                    usage: Vec::new(),
                },
            );
        }
    }

    if tables.contains("session_model_usage") {
        let usage_cols = table_columns(conn, "session_model_usage");
        let route_col = |name: &str| -> String {
            if usage_cols.contains(name) {
                format!("COALESCE({name}, '')")
            } else {
                "''".to_owned()
            }
        };
        let ucol = |name: &str| -> String {
            if usage_cols.contains(name) {
                name.to_owned()
            } else {
                format!("NULL AS {name}")
            }
        };
        let sql = format!(
            "SELECT session_id, {}, {} AS provider, {} AS base_url, {} AS mode, {} AS task, \
               {}, {}, {}, {}, {}, {}, {} \
             FROM session_model_usage",
            ucol("model"),
            route_col("billing_provider"),
            route_col("billing_base_url"),
            route_col("billing_mode"),
            route_col("task"),
            ucol("input_tokens"),
            ucol("output_tokens"),
            ucol("cache_read_tokens"),
            ucol("cache_write_tokens"),
            ucol("actual_cost_usd"),
            ucol("cost_status"),
            ucol("first_seen"),
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut q = stmt.query([])?;
        while let Some(r) = q.next()? {
            let sid = r
                .get_ref(0)
                .ok()
                .and_then(val_trimmed_text)
                .unwrap_or_default();
            let Some(session) = sessions_map.get_mut(&sid) else {
                continue;
            };
            let raw_model = r.get_ref(1).ok().and_then(val_text).unwrap_or_default();
            let provider = r.get_ref(2).ok().and_then(val_text).unwrap_or_default();
            let base_url = r.get_ref(3).ok().and_then(val_text).unwrap_or_default();
            let mode = r.get_ref(4).ok().and_then(val_text).unwrap_or_default();
            let task = r.get_ref(5).ok().and_then(val_text).unwrap_or_default();
            let route = format!("{raw_model}|{provider}|{base_url}|{mode}|{task}");
            let trimmed_model = {
                let t = raw_model.trim();
                (!t.is_empty()).then(|| t.to_owned())
            };
            session.usage.push(HermesModelUsage {
                route,
                model: trimmed_model,
                first_seen: r.get_ref(12).ok().and_then(hermes_ms_of),
                cost_status: r.get_ref(11).ok().and_then(val_trimmed_text),
                counts: HermesCounts {
                    input: r.get_ref(6).ok().map(val_pos_i64).unwrap_or(0),
                    output: r.get_ref(7).ok().map(val_pos_i64).unwrap_or(0),
                    cache_read: r.get_ref(8).ok().map(val_pos_i64).unwrap_or(0),
                    cache_write: r.get_ref(9).ok().map(val_pos_i64).unwrap_or(0),
                    actual_cost: r.get_ref(10).ok().map(hermes_money).unwrap_or(0.0),
                },
            });
        }
    }

    let before = restore_hermes_state(cursor);
    let mut next = HermesState {
        v: HERMES_STATE_VERSION,
        sessions: BTreeMap::new(),
    };
    let mut rows = Vec::new();

    for sid in session_order {
        let Some(session) = sessions_map.get(&sid) else {
            continue;
        };
        let at = session.started_at.unwrap_or(fallback_at);
        let mut recorded = HermesCounts::default();
        for item in &session.usage {
            recorded.input += item.counts.input;
            recorded.output += item.counts.output;
            recorded.cache_read += item.counts.cache_read;
            recorded.cache_write += item.counts.cache_write;
            recorded.actual_cost += item.counts.actual_cost;
        }
        let leftover = HermesCounts {
            input: (session.counts.input - recorded.input).max(0),
            output: (session.counts.output - recorded.output).max(0),
            cache_read: (session.counts.cache_read - recorded.cache_read).max(0),
            cache_write: (session.counts.cache_write - recorded.cache_write).max(0),
            actual_cost: (session.counts.actual_cost - recorded.actual_cost).max(0.0),
        };
        let mut digest = hermes_digest_of(session);
        if !leftover.is_empty() {
            digest.push_str(HERMES_LEFTOVER_MARK);
        }
        next.sessions.insert(session.id.clone(), digest.clone());
        let previous = before.sessions.get(&session.id).map(String::as_str);
        if previous == Some(digest.as_str()) {
            continue;
        }
        for item in &session.usage {
            if item.counts.is_empty() {
                continue;
            }
            rows.push(hermes_row_of(
                format!("hermes:{}:{}", session.id, item.route),
                session,
                agent_id,
                hermes_model_of(item.model.as_deref()),
                item.first_seen.unwrap_or(at),
                item.counts,
                item.cost_status.as_deref(),
            ));
        }
        if !leftover.is_empty() || previous.is_some_and(|p| p.ends_with(HERMES_LEFTOVER_MARK)) {
            rows.push(hermes_row_of(
                format!("hermes:{}:session", session.id),
                session,
                agent_id,
                hermes_model_of(session.model.as_deref()),
                at,
                leftover,
                session.cost_status.as_deref(),
            ));
        }
    }

    let state_json = serde_json::to_string(&next)
        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(Box::new(err)))?;
    Ok(Some((rows, state_json)))
}

pub(super) fn scan_hermes(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    is_windows: bool,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    let files = dedupe_db_paths(roots.to_vec(), is_windows);
    let mut found_any = false;
    let mut had_error = false;

    for file in files {
        let Ok(Some((size, mtime_ns))) = stat_sqlite_file(&file) else {
            continue;
        };
        found_any = true;
        let cid = cursor_id_of("hermes", agent_id, &file);
        let stored = store.cursor(&cid)?;
        let cursor = stored.filter(|c| c.agent_id == agent_id);
        if cursor.as_ref().is_some_and(|c| c.unchanged(size, mtime_ns)) {
            continue;
        }
        let conn = match open_readonly_ext_db(&file) {
            Ok(c) => c,
            Err(err) if is_sqlite_busy(&err) => continue,
            Err(_) => {
                had_error = true;
                continue;
            }
        };
        let fallback_at = (mtime_ns / 1_000_000) as i64;
        match read_hermes_db(&conn, agent_id, fallback_at, cursor.as_ref()) {
            Ok(Some((rows, state_json))) => {
                let db_cursor = FileCursorInput {
                    id: cid,
                    agent_id: agent_id.to_owned(),
                    size,
                    mtime_ns,
                    offset: 0,
                    tail: None,
                    state: Some(state_json),
                };
                store.write_batch(&rows, Some(&db_cursor), None, now_ms)?;
            }
            Ok(None) => {}
            Err(err) => {
                if !is_sqlite_busy(&err) {
                    had_error = true;
                }
            }
        }
    }

    Ok((found_any, had_error))
}
