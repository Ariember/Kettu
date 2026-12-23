//! Async read-only SQLite log readers executed on Tokio's blocking pool:
//! OpenCode database scanner, ZCode database scanner, and Antigravity
//! `conversation_summaries.db` workspace map and subagent descendant discovery.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use napi::bindgen_prelude::{Env, Error, PromiseRaw, Result};
use napi_derive::napi;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::Value;

use crate::process_status::os_error_code;
use crate::usage_records::common::{
    NativeUsageRow, file_mtime_ns, io_code_description, normalize_model, parse_iso_ms,
};
use crate::usage_stats::discovery::{
    AGY_APP_DATA_DIRS, is_safe_agy_app_data_dir, is_safe_agy_session_id,
    is_sqlite_ready_for_read_sync, stat_sqlite_with_wal_sync,
};
use crate::usage_stats::pricing::resolve_zcode_input_tokens_core;

const BUSY_TIMEOUT_MS: u64 = 1000;
const AGY_BUSY_TIMEOUT_MS: u64 = 150;
const AGY_SQLITE_RETRIES: usize = 1;
const SQLITE_BUSY: i32 = 5;
const SQLITE_LOCKED: i32 = 6;
const MAX_WORKSPACE_INHERIT_DEPTH: usize = 16;
const MAX_SUBAGENT_DEPTH: usize = 8;
const SUMMARY_CACHE_LIMIT: usize = 16;

fn is_missing_io(err: &std::io::Error) -> bool {
    matches!(os_error_code(err), "ENOENT" | "ENOTDIR")
}

fn is_sqlite_busy(err: &rusqlite::Error) -> bool {
    match err {
        rusqlite::Error::SqliteFailure(ffi_err, _) => {
            let primary = ffi_err.extended_code & 0xff;
            primary == SQLITE_BUSY || primary == SQLITE_LOCKED
        }
        _ => false,
    }
}

fn sqlite_reason(err: &rusqlite::Error) -> String {
    match err {
        rusqlite::Error::SqliteFailure(ffi_err, _) => ffi_err.to_string(),
        rusqlite::Error::SqlInputError { error, .. } => error.to_string(),
        _ => "SQLite operation failed".to_string(),
    }
}

fn open_readonly(file: &str, timeout_ms: u64) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(file, flags)?;
    conn.busy_timeout(Duration::from_millis(timeout_ms))?;
    Ok(conn)
}

fn val_text(val: ValueRef<'_>) -> Option<String> {
    match val {
        ValueRef::Text(bytes) => String::from_utf8(bytes.to_vec()).ok(),
        _ => None,
    }
}

fn val_trimmed_text(val: ValueRef<'_>) -> Option<String> {
    val_text(val).and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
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

fn val_pos_count(val: ValueRef<'_>) -> f64 {
    match val_f64(val) {
        Some(n) if n > 0.0 => n.trunc(),
        _ => 0.0,
    }
}

fn parse_zcode_timestamp(val: ValueRef<'_>) -> Option<f64> {
    match val {
        ValueRef::Integer(i) if i > 0 => {
            let f = i as f64;
            Some(if f < 1e12 { (f * 1000.0).trunc() } else { f })
        }
        ValueRef::Real(f) if f.is_finite() && f > 0.0 => Some(if f < 1e12 {
            (f * 1000.0).trunc()
        } else {
            f.trunc()
        }),
        ValueRef::Text(bytes) => {
            let trimmed = std::str::from_utf8(bytes).ok()?.trim();
            if trimmed.is_empty() {
                return None;
            }
            let is_num = {
                let mut saw_dot = false;
                let mut saw_digit = false;
                let mut ok = true;
                for &b in trimmed.as_bytes() {
                    if b.is_ascii_digit() {
                        saw_digit = true;
                    } else if b == b'.' && !saw_dot && saw_digit {
                        saw_dot = true;
                    } else {
                        ok = false;
                        break;
                    }
                }
                ok && saw_digit && !trimmed.ends_with('.')
            };
            if is_num {
                let f = trimmed.parse::<f64>().ok()?;
                if f.is_finite() && f > 0.0 {
                    return Some(if f < 1e12 {
                        (f * 1000.0).trunc()
                    } else {
                        f.trunc()
                    });
                }
            }
            parse_iso_ms(trimmed).map(|ms| ms as f64)
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Shared DB change stat helper (OpenCode & ZCode)
// ---------------------------------------------------------------------------

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeSqliteChange {
    pub file: String,
    pub size: f64,
    pub mtime_ns: String,
    pub bytes: f64,
}

fn stat_sqlite_files_sync(
    files: Vec<String>,
) -> std::result::Result<Vec<NativeSqliteChange>, String> {
    let mut out = Vec::new();
    for file in files {
        let db_meta = match fs::metadata(&file) {
            Ok(m) => m,
            Err(err) if is_missing_io(&err) => continue,
            Err(err) => {
                return Err(format!(
                    "Could not check database: {}",
                    io_code_description(os_error_code(&err))
                ));
            }
        };
        if !db_meta.is_file() {
            continue;
        }
        let db_size = db_meta.len();
        let db_mtime = file_mtime_ns(&db_meta);

        let wal_path = format!("{file}-wal");
        let wal_meta = match fs::metadata(&wal_path) {
            Ok(m) => Some(m),
            Err(err) if is_missing_io(&err) => None,
            Err(err) => {
                return Err(format!(
                    "Could not check database WAL: {}",
                    io_code_description(os_error_code(&err))
                ));
            }
        };
        let (newer_size, newer_mtime, wal_size) = match wal_meta {
            Some(wal) => {
                let ws = wal.len();
                let wm = file_mtime_ns(&wal);
                if ws > 0 && wm > db_mtime {
                    (ws, wm, ws)
                } else {
                    (db_size, db_mtime, ws)
                }
            }
            None => (db_size, db_mtime, 0),
        };
        out.push(NativeSqliteChange {
            file,
            size: newer_size as f64,
            mtime_ns: newer_mtime.to_string(),
            bytes: db_size.saturating_add(wal_size) as f64,
        });
    }
    Ok(out)
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeDbSessionBatch {
    pub session_id: String,
    pub incomplete: bool,
    pub rows: Vec<NativeUsageRow>,
}

// ---------------------------------------------------------------------------
// OpenCode SQLite reader (two-phase: list sessions, then scan changed sessions)
// ---------------------------------------------------------------------------

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeOpenCodeSessionInfo {
    pub id: String,
    pub directory: Option<String>,
    pub updated: f64,
    pub created: Option<f64>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeOpenCodeSessionsResult {
    pub layout: u32,
    pub busy: bool,
    pub sessions: Vec<NativeOpenCodeSessionInfo>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeOpenCodeScanRequest {
    pub file: String,
    pub agent_id: String,
    pub layout: u32,
    pub sessions: Vec<NativeOpenCodeSessionInfo>,
    pub key_prefix: Option<String>,
    pub skip_copied: Option<bool>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeOpenCodeScanResult {
    pub busy: bool,
    pub complete: bool,
    pub batches: Vec<NativeDbSessionBatch>,
    pub warnings: Vec<String>,
}

struct OpenCodeLayout {
    id: u32,
    sessions: &'static str,
    messages: &'static str,
    typed: bool,
}

const OPENCODE_LAYOUT_2: OpenCodeLayout = OpenCodeLayout {
    id: 2,
    sessions: "session_v2",
    messages: "session_message",
    typed: true,
};
const OPENCODE_LAYOUT_1: OpenCodeLayout = OpenCodeLayout {
    id: 1,
    sessions: "session",
    messages: "message",
    typed: false,
};

fn list_opencode_sessions_sync(
    file: &str,
) -> std::result::Result<NativeOpenCodeSessionsResult, String> {
    let conn = match open_readonly(file, BUSY_TIMEOUT_MS) {
        Ok(c) => c,
        Err(err) if is_sqlite_busy(&err) => {
            return Ok(NativeOpenCodeSessionsResult {
                layout: 0,
                busy: true,
                sessions: Vec::new(),
            });
        }
        Err(err) => return Err(sqlite_reason(&err)),
    };

    let mut tables = HashSet::new();
    {
        let mut stmt = match conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'") {
            Ok(s) => s,
            Err(err) if is_sqlite_busy(&err) => {
                return Ok(NativeOpenCodeSessionsResult {
                    layout: 0,
                    busy: true,
                    sessions: Vec::new(),
                });
            }
            Err(err) => return Err(sqlite_reason(&err)),
        };
        let mut rows = match stmt.query([]) {
            Ok(r) => r,
            Err(err) if is_sqlite_busy(&err) => {
                return Ok(NativeOpenCodeSessionsResult {
                    layout: 0,
                    busy: true,
                    sessions: Vec::new(),
                });
            }
            Err(err) => return Err(sqlite_reason(&err)),
        };
        loop {
            match rows.next() {
                Ok(Some(row)) => {
                    if let Ok(name) = row.get::<_, String>(0) {
                        tables.insert(name);
                    }
                }
                Ok(None) => break,
                Err(err) if is_sqlite_busy(&err) => {
                    return Ok(NativeOpenCodeSessionsResult {
                        layout: 0,
                        busy: true,
                        sessions: Vec::new(),
                    });
                }
                Err(err) => return Err(sqlite_reason(&err)),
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
        return Ok(NativeOpenCodeSessionsResult {
            layout: 0,
            busy: false,
            sessions: Vec::new(),
        });
    };

    let has_created = table_columns(&conn, layout.sessions).contains("time_created");

    let sql = format!(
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
        layout.messages
    );
    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(err) if is_sqlite_busy(&err) => {
            return Ok(NativeOpenCodeSessionsResult {
                layout: layout.id,
                busy: true,
                sessions: Vec::new(),
            });
        }
        Err(err) => return Err(sqlite_reason(&err)),
    };
    let mut rows = match stmt.query([]) {
        Ok(r) => r,
        Err(err) if is_sqlite_busy(&err) => {
            return Ok(NativeOpenCodeSessionsResult {
                layout: layout.id,
                busy: true,
                sessions: Vec::new(),
            });
        }
        Err(err) => return Err(sqlite_reason(&err)),
    };
    let mut sessions = Vec::new();
    loop {
        match rows.next() {
            Ok(Some(row)) => {
                let Some(id) = row.get_ref(0).ok().and_then(val_text) else {
                    continue;
                };
                let directory = row.get_ref(1).ok().and_then(val_text);
                let updated = row.get_ref(2).ok().and_then(val_i64).unwrap_or(0) as f64;
                let created = row.get_ref(3).ok().and_then(val_i64).map(|v| v as f64);
                sessions.push(NativeOpenCodeSessionInfo {
                    id,
                    directory,
                    updated,
                    created,
                });
            }
            Ok(None) => break,
            Err(err) if is_sqlite_busy(&err) => {
                return Ok(NativeOpenCodeSessionsResult {
                    layout: layout.id,
                    busy: true,
                    sessions: Vec::new(),
                });
            }
            Err(err) => return Err(sqlite_reason(&err)),
        }
    }

    Ok(NativeOpenCodeSessionsResult {
        layout: layout.id,
        busy: false,
        sessions,
    })
}

fn scan_opencode_sessions_sync(
    req: NativeOpenCodeScanRequest,
) -> std::result::Result<NativeOpenCodeScanResult, String> {
    if req.sessions.is_empty() {
        return Ok(NativeOpenCodeScanResult {
            busy: false,
            complete: true,
            batches: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let layout = if req.layout == 2 {
        &OPENCODE_LAYOUT_2
    } else {
        &OPENCODE_LAYOUT_1
    };
    let conn = match open_readonly(&req.file, BUSY_TIMEOUT_MS) {
        Ok(c) => c,
        Err(err) if is_sqlite_busy(&err) => {
            return Ok(NativeOpenCodeScanResult {
                busy: true,
                complete: false,
                batches: Vec::new(),
                warnings: Vec::new(),
            });
        }
        Err(err) => return Err(sqlite_reason(&err)),
    };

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
         WHERE session_id = ?{} AND json_valid(data)",
        if layout.typed { "type" } else { "NULL" },
        layout.messages,
        if layout.typed {
            " AND type IN ('assistant', 'compaction')"
        } else {
            ""
        }
    );
    let mut msg_stmt = conn.prepare(&msg_sql).map_err(|e| sqlite_reason(&e))?;

    let key_prefix = req.key_prefix.as_deref().unwrap_or("opencode");
    let skip_copied = req.skip_copied.unwrap_or(false);
    let mut complete = true;
    let mut batches = Vec::new();
    let mut warnings = Vec::new();

    for session in req.sessions {
        let mut usage_rows = Vec::new();
        let mut incomplete = false;
        let query_res = (|| -> rusqlite::Result<()> {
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
                        && (mc as f64) < session_created
                    {
                        continue;
                    }
                }
                let is_complete = if msg_type.as_deref() == Some("compaction") {
                    let status = row.get_ref(12).ok().and_then(val_text);
                    matches!(status.as_deref(), Some("completed") | Some("failed"))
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
                let input = row.get_ref(5).ok().and_then(val_i64).unwrap_or(0).max(0) as f64;
                let output = row.get_ref(6).ok().and_then(val_i64).unwrap_or(0).max(0) as f64;
                let reasoning = row.get_ref(7).ok().and_then(val_i64).unwrap_or(0).max(0) as f64;
                let cache_read = row.get_ref(8).ok().and_then(val_i64).unwrap_or(0).max(0) as f64;
                let cache_write = row.get_ref(9).ok().and_then(val_i64).unwrap_or(0).max(0) as f64;
                if input + output + reasoning + cache_read + cache_write == 0.0 {
                    continue;
                }
                let created = row.get_ref(10).ok().and_then(val_i64);
                let time_created = row.get_ref(2).ok().and_then(val_i64).unwrap_or(0);
                let at = match created {
                    Some(c) if c > 0 => c as f64,
                    _ => time_created as f64,
                };
                let model_raw = row
                    .get_ref(13)
                    .ok()
                    .and_then(val_text)
                    .or_else(|| row.get_ref(14).ok().and_then(val_text));
                usage_rows.push(NativeUsageRow {
                    key: format!("{key_prefix}:{}:{msg_id}", session.id),
                    source: "log".to_string(),
                    agent_id: req.agent_id.clone(),
                    session_id: Some(session.id.clone()),
                    project: session.directory.clone(),
                    model: normalize_model(model_raw.as_deref()),
                    at,
                    input,
                    output,
                    reasoning: Some(reasoning),
                    cache_read,
                    cache_write,
                    cache_write_hour: 0.0,
                    turn: 0,
                    cost: None,
                    copied: None,
                });
            }
            Ok(())
        })();

        if let Err(err) = query_res {
            if is_sqlite_busy(&err) {
                return Ok(NativeOpenCodeScanResult {
                    busy: true,
                    complete: false,
                    batches,
                    warnings,
                });
            }
            warnings.push(format!(
                "Session {} could not be read: {}",
                session.id,
                sqlite_reason(&err)
            ));
            complete = false;
            continue;
        }

        batches.push(NativeDbSessionBatch {
            session_id: session.id,
            incomplete,
            rows: usage_rows,
        });
    }

    Ok(NativeOpenCodeScanResult {
        busy: false,
        complete,
        batches,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// ZCode SQLite reader (two-phase: list session groups, then scan changed ones)
// ---------------------------------------------------------------------------

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeZCodeSessionGroup {
    pub session_id: String,
    pub watermark: String,
    pub running_count: f64,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeZCodeSessionsResult {
    pub has_model_usage: bool,
    pub busy: bool,
    pub groups: Vec<NativeZCodeSessionGroup>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeZCodeScanRequest {
    pub file: String,
    pub agent_id: String,
    pub fallback_at: f64,
    pub session_ids: Vec<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeZCodeScanResult {
    pub busy: bool,
    pub complete: bool,
    pub batches: Vec<NativeDbSessionBatch>,
    pub warnings: Vec<String>,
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

fn list_zcode_sessions_sync(file: &str) -> std::result::Result<NativeZCodeSessionsResult, String> {
    let conn = match open_readonly(file, BUSY_TIMEOUT_MS) {
        Ok(c) => c,
        Err(err) if is_sqlite_busy(&err) => {
            return Ok(NativeZCodeSessionsResult {
                has_model_usage: false,
                busy: true,
                groups: Vec::new(),
            });
        }
        Err(err) => return Err(sqlite_reason(&err)),
    };

    let usage_cols = table_columns(&conn, "model_usage");
    if !usage_cols.contains("id") {
        return Ok(NativeZCodeSessionsResult {
            has_model_usage: false,
            busy: false,
            groups: Vec::new(),
        });
    }

    let mut stmt = match conn.prepare(
        "SELECT COALESCE(session_id, '') AS session_id, \
           COUNT(*) AS cnt, \
           MAX(COALESCE(completed_at, started_at, '')) AS max_at, \
           SUM(CASE WHEN status = 'running' THEN 1 ELSE 0 END) AS running_cnt \
         FROM model_usage \
         GROUP BY COALESCE(session_id, '')",
    ) {
        Ok(s) => s,
        Err(err) if is_sqlite_busy(&err) => {
            return Ok(NativeZCodeSessionsResult {
                has_model_usage: true,
                busy: true,
                groups: Vec::new(),
            });
        }
        Err(err) => return Err(sqlite_reason(&err)),
    };
    let mut rows = match stmt.query([]) {
        Ok(r) => r,
        Err(err) if is_sqlite_busy(&err) => {
            return Ok(NativeZCodeSessionsResult {
                has_model_usage: true,
                busy: true,
                groups: Vec::new(),
            });
        }
        Err(err) => return Err(sqlite_reason(&err)),
    };
    let mut groups = Vec::new();
    loop {
        match rows.next() {
            Ok(Some(row)) => {
                let sid = row.get_ref(0).ok().and_then(val_text).unwrap_or_default();
                let cnt = row.get_ref(1).ok().map(val_pos_count).unwrap_or(0.0);
                let max_at = match row.get_ref(2) {
                    Ok(ValueRef::Text(b)) => String::from_utf8_lossy(b).into_owned(),
                    Ok(ValueRef::Integer(i)) => i.to_string(),
                    Ok(ValueRef::Real(f)) => f.to_string(),
                    _ => String::new(),
                };
                let running_count = row.get_ref(3).ok().map(val_pos_count).unwrap_or(0.0);
                groups.push(NativeZCodeSessionGroup {
                    session_id: sid,
                    watermark: format!("{}:{max_at}", cnt as i64),
                    running_count,
                });
            }
            Ok(None) => break,
            Err(err) if is_sqlite_busy(&err) => {
                return Ok(NativeZCodeSessionsResult {
                    has_model_usage: true,
                    busy: true,
                    groups: Vec::new(),
                });
            }
            Err(err) => return Err(sqlite_reason(&err)),
        }
    }

    Ok(NativeZCodeSessionsResult {
        has_model_usage: true,
        busy: false,
        groups,
    })
}

fn scan_zcode_sessions_sync(
    req: NativeZCodeScanRequest,
) -> std::result::Result<NativeZCodeScanResult, String> {
    if req.session_ids.is_empty() {
        return Ok(NativeZCodeScanResult {
            busy: false,
            complete: true,
            batches: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let conn = match open_readonly(&req.file, BUSY_TIMEOUT_MS) {
        Ok(c) => c,
        Err(err) if is_sqlite_busy(&err) => {
            return Ok(NativeZCodeScanResult {
                busy: true,
                complete: false,
                batches: Vec::new(),
                warnings: Vec::new(),
            });
        }
        Err(err) => return Err(sqlite_reason(&err)),
    };

    let usage_cols = table_columns(&conn, "model_usage");
    if !usage_cols.contains("id") {
        return Ok(NativeZCodeScanResult {
            busy: false,
            complete: true,
            batches: Vec::new(),
            warnings: Vec::new(),
        });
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
    let query_by_sid = format!("{select_head} WHERE u.session_id = ?");
    let query_empty_sid = format!("{select_head} WHERE u.session_id IS NULL OR u.session_id = ''");

    let mut stmt_by_sid = conn.prepare(&query_by_sid).map_err(|e| sqlite_reason(&e))?;
    let mut stmt_empty_sid = conn
        .prepare(&query_empty_sid)
        .map_err(|e| sqlite_reason(&e))?;

    let mut complete = true;
    let mut batches = Vec::new();
    let mut warnings = Vec::new();

    for sid in req.session_ids {
        let mut usage_rows = Vec::new();
        let mut has_running = false;
        let query_res = (|| -> rusqlite::Result<()> {
            let mut rows = if sid.is_empty() {
                stmt_empty_sid.query([])?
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
                let raw_input = row.get_ref(6).ok().map(val_pos_count).unwrap_or(0.0);
                let output = row.get_ref(7).ok().map(val_pos_count).unwrap_or(0.0);
                let cache_read = row.get_ref(8).ok().map(val_pos_count).unwrap_or(0.0);
                let cache_write = row.get_ref(9).ok().map(val_pos_count).unwrap_or(0.0);
                let reported_total = row
                    .get_ref(10)
                    .ok()
                    .and_then(val_f64)
                    .or_else(|| row.get_ref(11).ok().and_then(val_f64));
                let input = resolve_zcode_input_tokens_core(
                    raw_input,
                    output,
                    cache_read,
                    cache_write,
                    reported_total,
                );
                if input + output + cache_read + cache_write == 0.0 {
                    continue;
                }
                let at = row
                    .get_ref(5)
                    .ok()
                    .and_then(parse_zcode_timestamp)
                    .or_else(|| row.get_ref(4).ok().and_then(parse_zcode_timestamp))
                    .or_else(|| row.get_ref(13).ok().and_then(parse_zcode_timestamp))
                    .unwrap_or(req.fallback_at);
                let session_id = row.get_ref(1).ok().and_then(val_trimmed_text);
                let model =
                    normalize_model(row.get_ref(2).ok().and_then(val_trimmed_text).as_deref());
                let project = row.get_ref(12).ok().and_then(val_trimmed_text);

                usage_rows.push(NativeUsageRow {
                    key: format!("zcode:{id}"),
                    source: "log".to_string(),
                    agent_id: req.agent_id.clone(),
                    session_id,
                    project,
                    model,
                    at,
                    input,
                    output,
                    reasoning: None,
                    cache_read,
                    cache_write,
                    cache_write_hour: 0.0,
                    turn: 0,
                    cost: None,
                    copied: None,
                });
            }
            Ok(())
        })();

        if let Err(err) = query_res {
            if is_sqlite_busy(&err) {
                return Ok(NativeZCodeScanResult {
                    busy: true,
                    complete: false,
                    batches,
                    warnings,
                });
            }
            warnings.push(format!(
                "Session {} could not be read: {}",
                if sid.is_empty() { "(none)" } else { &sid },
                sqlite_reason(&err)
            ));
            complete = false;
            continue;
        }

        batches.push(NativeDbSessionBatch {
            session_id: sid,
            incomplete: has_running,
            rows: usage_rows,
        });
    }

    Ok(NativeZCodeScanResult {
        busy: false,
        complete,
        batches,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Antigravity conversation_summaries.db workspace map & descendant discovery
// ---------------------------------------------------------------------------

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub(crate) fn decode_workspace_uri(raw: &str, is_windows: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"file://") {
        let after = &trimmed[7..];
        let slash = after.find('/')?;
        let host = &after[..slash];
        let raw_path = &after[slash..];
        let path_only = raw_path.split(['?', '#']).next().unwrap_or(raw_path);
        let mut pathname = percent_decode(path_only)?;
        if is_windows {
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return Some(format!("\\\\{host}{}", pathname.replace('/', "\\")));
            }
            let pb = pathname.as_bytes();
            if pb.len() >= 3 && pb[0] == b'/' && pb[1].is_ascii_alphabetic() && pb[2] == b':' {
                pathname.remove(0);
            }
            let out = pathname.replace('/', "\\");
            return (!out.is_empty()).then_some(out);
        }
        return (!pathname.is_empty()).then_some(pathname);
    }
    Some(trimmed.to_string())
}

pub(crate) fn parse_workspace_uris(raw: &str, is_windows: bool) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(text) {
        if let Some(arr) = parsed.as_array() {
            for item in arr {
                if let Some(s) = item.as_str()
                    && let Some(decoded) = decode_workspace_uri(s, is_windows)
                {
                    return Some(decoded);
                }
            }
            return None;
        }
        if let Some(s) = parsed.as_str() {
            return decode_workspace_uri(s, is_windows);
        }
    }
    decode_workspace_uri(text, is_windows)
}

pub(super) fn with_agy_readonly<T, F>(
    db_file: &Path,
    mut run: F,
) -> std::result::Result<Option<T>, String>
where
    F: FnMut(&Connection) -> rusqlite::Result<T>,
{
    if !is_sqlite_ready_for_read_sync(db_file) {
        return Ok(None);
    }
    let path_str = db_file.to_string_lossy();
    for attempt in 0..=AGY_SQLITE_RETRIES {
        match open_readonly(&path_str, AGY_BUSY_TIMEOUT_MS).and_then(|conn| run(&conn)) {
            Ok(val) => return Ok(Some(val)),
            Err(err) if attempt < AGY_SQLITE_RETRIES && is_sqlite_busy(&err) => continue,
            Err(err) => return Err(sqlite_reason(&err)),
        }
    }
    Ok(None)
}

#[derive(Clone)]
struct CachedWorkspaceMap {
    stat_sig: String,
    entries: HashMap<String, String>,
}

struct LruMap<V> {
    order: Vec<String>,
    map: HashMap<String, V>,
    limit: usize,
}

impl<V: Clone> LruMap<V> {
    fn new(limit: usize) -> Self {
        Self {
            order: Vec::new(),
            map: HashMap::new(),
            limit,
        }
    }

    fn get(&mut self, key: &str) -> Option<V> {
        let val = self.map.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            let k = self.order.remove(pos);
            self.order.push(k);
        }
        Some(val)
    }

    fn insert(&mut self, key: String, val: V) {
        if let Some(pos) = self.order.iter().position(|k| k == &key) {
            self.order.remove(pos);
        }
        self.order.push(key.clone());
        self.map.insert(key, val);
        while self.order.len() > self.limit {
            let oldest = self.order.remove(0);
            self.map.remove(&oldest);
        }
    }

    fn remove(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.map.remove(key);
    }
}

static WORKSPACE_CACHE: OnceLock<Mutex<LruMap<CachedWorkspaceMap>>> = OnceLock::new();

fn workspace_cache() -> &'static Mutex<LruMap<CachedWorkspaceMap>> {
    WORKSPACE_CACHE.get_or_init(|| Mutex::new(LruMap::new(SUMMARY_CACHE_LIMIT)))
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeAgyWorkspacesResult {
    pub workspaces: HashMap<String, String>,
    pub warnings: Vec<String>,
}

fn read_antigravity_workspaces_sync(
    roots: Vec<String>,
    platform: &str,
) -> NativeAgyWorkspacesResult {
    let is_windows = platform == "win32";
    let mut map: HashMap<String, String> = HashMap::new();
    let mut warnings = Vec::new();

    for root in roots {
        let db_file = Path::new(&root).join("conversation_summaries.db");
        let db_str = db_file.to_string_lossy().into_owned();
        let cache_key = format!("{platform}\0{db_str}");
        let info = match stat_sqlite_with_wal_sync(&db_file) {
            Ok(Some(i)) => i,
            Ok(None) => {
                if let Ok(mut cache) = workspace_cache().lock() {
                    cache.remove(&cache_key);
                }
                continue;
            }
            Err(err) => {
                warnings.push(format!(
                    "Could not read {db_str}: {}",
                    io_code_description(os_error_code(&err))
                ));
                continue;
            }
        };
        let stat_sig = info.signature();
        if let Ok(mut cache) = workspace_cache().lock()
            && let Some(cached) = cache.get(&cache_key)
            && cached.stat_sig == stat_sig
        {
            for (id, project) in cached.entries {
                map.entry(id).or_insert(project);
            }
            continue;
        }

        let read_res = with_agy_readonly(&db_file, |conn| {
            let mut next: HashMap<String, String> = HashMap::new();
            let mut parents: HashMap<String, String> = HashMap::new();

            let primary = conn.prepare(
                "SELECT conversation_id, workspace_uris, parent_conversation_id \
                 FROM conversation_summaries",
            );
            match primary {
                Ok(mut stmt) => {
                    let mut rows = stmt.query([])?;
                    while let Some(row) = rows.next()? {
                        let id = row
                            .get_ref(0)
                            .ok()
                            .and_then(val_trimmed_text)
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if id.is_empty() {
                            continue;
                        }
                        if !next.contains_key(&id)
                            && let Some(raw_uris) = row.get_ref(1).ok().and_then(val_text)
                            && let Some(project) = parse_workspace_uris(&raw_uris, is_windows)
                        {
                            next.insert(id.clone(), project);
                        }
                        if let Some(pid) = row
                            .get_ref(2)
                            .ok()
                            .and_then(val_trimmed_text)
                            .map(|s| s.to_ascii_lowercase())
                            && pid != id
                        {
                            parents.entry(id).or_insert(pid);
                        }
                    }
                }
                Err(_) => {
                    let mut stmt = conn.prepare(
                        "SELECT conversation_id, workspace_uris \
                         FROM conversation_summaries \
                         WHERE workspace_uris IS NOT NULL AND workspace_uris != ''",
                    )?;
                    let mut rows = stmt.query([])?;
                    while let Some(row) = rows.next()? {
                        let id = row
                            .get_ref(0)
                            .ok()
                            .and_then(val_trimmed_text)
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if id.is_empty() || next.contains_key(&id) {
                            continue;
                        }
                        if let Some(raw_uris) = row.get_ref(1).ok().and_then(val_text)
                            && let Some(project) = parse_workspace_uris(&raw_uris, is_windows)
                        {
                            next.insert(id, project);
                        }
                    }
                }
            }

            if let Ok(mut stmt) =
                conn.prepare("SELECT conversation_id, parent_id FROM conversation_parents")
                && let Ok(mut rows) = stmt.query([])
            {
                while let Ok(Some(row)) = rows.next() {
                    let id = row
                        .get_ref(0)
                        .ok()
                        .and_then(val_trimmed_text)
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    let pid = row
                        .get_ref(1)
                        .ok()
                        .and_then(val_trimmed_text)
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if !id.is_empty() && !pid.is_empty() && pid != id {
                        parents.entry(id).or_insert(pid);
                    }
                }
            }

            let child_ids: Vec<String> = parents.keys().cloned().collect();
            for id in child_ids {
                if next.contains_key(&id) {
                    continue;
                }
                let mut visited = HashSet::new();
                visited.insert(id.clone());
                let mut cur = parents.get(&id).cloned();
                for _ in 0..MAX_WORKSPACE_INHERIT_DEPTH {
                    let Some(parent) = cur else {
                        break;
                    };
                    if visited.contains(&parent) {
                        break;
                    }
                    if let Some(inherited) = next.get(&parent).cloned() {
                        next.insert(id.clone(), inherited);
                        break;
                    }
                    visited.insert(parent.clone());
                    cur = parents.get(&parent).cloned();
                }
            }
            Ok(next)
        });

        match read_res {
            Ok(Some(entries)) => {
                if let Ok(mut cache) = workspace_cache().lock() {
                    cache.insert(
                        cache_key,
                        CachedWorkspaceMap {
                            stat_sig,
                            entries: entries.clone(),
                        },
                    );
                }
                for (id, project) in entries {
                    map.entry(id).or_insert(project);
                }
            }
            Ok(None) => {}
            Err(msg) => {
                warnings.push(format!("Could not read {db_str}: {msg}"));
            }
        }
    }

    NativeAgyWorkspacesResult {
        workspaces: map,
        warnings,
    }
}

#[derive(Clone)]
struct SummaryChildRecord {
    id: String,
    norm_id: String,
    app_data_dir: Option<String>,
    project: Option<String>,
}

#[derive(Clone)]
struct CachedSummaryIndex {
    stat_sig: String,
    children_by_parent: HashMap<String, Vec<SummaryChildRecord>>,
    meta_by_id: HashMap<String, (Option<String>, Option<String>)>,
}

static SUMMARY_INDEX_CACHE: OnceLock<Mutex<LruMap<CachedSummaryIndex>>> = OnceLock::new();

fn summary_index_cache() -> &'static Mutex<LruMap<CachedSummaryIndex>> {
    SUMMARY_INDEX_CACHE.get_or_init(|| Mutex::new(LruMap::new(SUMMARY_CACHE_LIMIT)))
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeAgyDescendantsRequest {
    pub home: String,
    pub platform: String,
    pub exclude_session_ids: Vec<String>,
    pub parent_session_ids: Option<Vec<String>>,
    pub child_session_ids: Option<Vec<String>>,
    pub include_descendants: Option<bool>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeAgyDescendant {
    pub id: String,
    pub norm_id: String,
    pub app_data_dir: Option<String>,
    pub project: Option<String>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeAgyDescendantsResult {
    pub descendants: Vec<NativeAgyDescendant>,
    pub warnings: Vec<String>,
}

fn read_summary_child_index(
    db_file: &Path,
    fallback_app_data_dir: &str,
    platform: &str,
    warnings: &mut Vec<String>,
) -> Option<CachedSummaryIndex> {
    let is_windows = platform == "win32";
    let db_str = db_file.to_string_lossy().into_owned();
    let cache_key = format!("{platform}\0{db_str}");
    let info = match stat_sqlite_with_wal_sync(db_file) {
        Ok(Some(i)) => i,
        Ok(None) => {
            if let Ok(mut cache) = summary_index_cache().lock() {
                cache.remove(&cache_key);
            }
            return None;
        }
        Err(err) => {
            warnings.push(format!(
                "Could not stat {db_str}: {}",
                io_code_description(os_error_code(&err))
            ));
            return None;
        }
    };
    let stat_sig = info.signature();
    if let Ok(mut cache) = summary_index_cache().lock()
        && let Some(cached) = cache.get(&cache_key)
        && cached.stat_sig == stat_sig
    {
        return Some(cached);
    }

    let read_res = with_agy_readonly(db_file, |conn| {
        let cols = table_columns(conn, "conversation_summaries");
        let mut children_by_parent: HashMap<String, Vec<SummaryChildRecord>> = HashMap::new();
        let mut meta_by_id: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
        let mut seen_pairs: HashSet<String> = HashSet::new();

        let mut push_child = |parent_raw: &str,
                              child_raw: &str,
                              app_data_dir: Option<String>,
                              project: Option<String>| {
            let parent_id = parent_raw.trim().to_ascii_lowercase();
            let child_id = child_raw.trim();
            let norm_child = child_id.to_ascii_lowercase();
            if parent_id.is_empty()
                || child_id.is_empty()
                || norm_child == parent_id
                || !is_safe_agy_session_id(child_id)
            {
                return;
            }
            let pair_key = format!("{parent_id}\0{norm_child}");
            if !seen_pairs.insert(pair_key) {
                return;
            }
            children_by_parent
                .entry(parent_id)
                .or_default()
                .push(SummaryChildRecord {
                    id: child_id.to_string(),
                    norm_id: norm_child,
                    app_data_dir: app_data_dir.or_else(|| Some(fallback_app_data_dir.to_string())),
                    project,
                });
        };

        if cols.contains("conversation_id") {
            let select_cols = [
                "conversation_id",
                if cols.contains("parent_conversation_id") {
                    "parent_conversation_id"
                } else {
                    "'' AS parent_conversation_id"
                },
                if cols.contains("app_data_dir") {
                    "app_data_dir"
                } else {
                    "'' AS app_data_dir"
                },
                if cols.contains("workspace_uris") {
                    "workspace_uris"
                } else {
                    "'' AS workspace_uris"
                },
            ]
            .join(", ");
            let mut stmt =
                conn.prepare(&format!("SELECT {select_cols} FROM conversation_summaries"))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let Some(id) = row.get_ref(0).ok().and_then(val_trimmed_text) else {
                    continue;
                };
                if !is_safe_agy_session_id(&id) {
                    continue;
                }
                let norm_id = id.to_ascii_lowercase();
                let raw_dir = row
                    .get_ref(2)
                    .ok()
                    .and_then(val_trimmed_text)
                    .unwrap_or_default();
                let app_data_dir = if is_safe_agy_app_data_dir(&raw_dir) {
                    raw_dir
                } else {
                    fallback_app_data_dir.to_string()
                };
                let project = row
                    .get_ref(3)
                    .ok()
                    .and_then(val_text)
                    .and_then(|s| parse_workspace_uris(&s, is_windows));
                meta_by_id
                    .entry(norm_id)
                    .or_insert_with(|| (Some(app_data_dir.clone()), project.clone()));
                if let Some(parent_id) = row.get_ref(1).ok().and_then(val_trimmed_text) {
                    push_child(&parent_id, &id, Some(app_data_dir), project);
                }
            }
        }

        if let Ok(mut stmt) =
            conn.prepare("SELECT conversation_id, parent_id FROM conversation_parents")
            && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                let Some(id) = row.get_ref(0).ok().and_then(val_trimmed_text) else {
                    continue;
                };
                let Some(parent_id) = row.get_ref(1).ok().and_then(val_trimmed_text) else {
                    continue;
                };
                if !is_safe_agy_session_id(&id) {
                    continue;
                }
                let meta = meta_by_id.get(&id.to_ascii_lowercase()).cloned();
                let (app_dir, proj) = match meta {
                    Some((a, p)) => (a.or_else(|| Some(fallback_app_data_dir.to_string())), p),
                    None => (Some(fallback_app_data_dir.to_string()), None),
                };
                push_child(&parent_id, &id, app_dir, proj);
            }
        }

        Ok(CachedSummaryIndex {
            stat_sig: stat_sig.clone(),
            children_by_parent,
            meta_by_id,
        })
    });

    match read_res {
        Ok(Some(entry)) => {
            if let Ok(mut cache) = summary_index_cache().lock() {
                cache.insert(cache_key, entry.clone());
            }
            Some(entry)
        }
        Ok(None) => None,
        Err(msg) => {
            warnings.push(format!("Could not read {db_str}: {msg}"));
            None
        }
    }
}

fn discover_antigravity_descendants_sync(
    req: NativeAgyDescendantsRequest,
) -> NativeAgyDescendantsResult {
    let mut warnings = Vec::new();
    let mut excluded: HashSet<String> = HashSet::new();
    for id in &req.exclude_session_ids {
        let norm = id.trim().to_ascii_lowercase();
        if !norm.is_empty() {
            excluded.insert(norm);
        }
    }

    let mut targets: Vec<NativeAgyDescendant> = Vec::new();
    let mut target_idx: HashMap<String, usize> = HashMap::new();
    let mut add_target = |targets: &mut Vec<NativeAgyDescendant>, child: NativeAgyDescendant| {
        if excluded.contains(&child.norm_id) || !is_safe_agy_session_id(&child.id) {
            return;
        }
        if let Some(&idx) = target_idx.get(&child.norm_id) {
            let existing = &mut targets[idx];
            if existing.app_data_dir.is_none() && child.app_data_dir.is_some() {
                existing.app_data_dir = child.app_data_dir;
            }
            if existing.project.is_none() && child.project.is_some() {
                existing.project = child.project;
            }
        } else {
            let idx = targets.len();
            target_idx.insert(child.norm_id.clone(), idx);
            targets.push(child);
        }
    };

    let include_descendants = req.include_descendants != Some(false);
    let mut seeds: Vec<String> = Vec::new();
    let mut seed_set: HashSet<String> = HashSet::new();
    if let Some(parents) = &req.parent_session_ids {
        for id in parents {
            let norm = id.trim().to_ascii_lowercase();
            if !norm.is_empty() && seed_set.insert(norm.clone()) {
                seeds.push(norm);
            }
        }
    }
    if let Some(children) = &req.child_session_ids {
        for raw in children {
            let id = raw.trim();
            if id.is_empty() || !is_safe_agy_session_id(id) {
                continue;
            }
            let norm_id = id.to_ascii_lowercase();
            add_target(
                &mut targets,
                NativeAgyDescendant {
                    id: id.to_string(),
                    norm_id: norm_id.clone(),
                    app_data_dir: None,
                    project: None,
                },
            );
            if include_descendants && seed_set.insert(norm_id.clone()) {
                seeds.push(norm_id);
            }
        }
    }

    if targets.is_empty() && (!include_descendants || seeds.is_empty()) {
        return NativeAgyDescendantsResult {
            descendants: Vec::new(),
            warnings,
        };
    }

    let gemini_dir = Path::new(&req.home).join(".gemini");
    let mut indices: Vec<CachedSummaryIndex> = Vec::new();
    for &dir in AGY_APP_DATA_DIRS {
        let db_file = gemini_dir.join(dir).join("conversation_summaries.db");
        if let Some(index) = read_summary_child_index(&db_file, dir, &req.platform, &mut warnings) {
            indices.push(index);
        }
    }

    for child in &mut targets {
        for index in &indices {
            if let Some((app_dir, proj)) = index.meta_by_id.get(&child.norm_id) {
                if child.app_data_dir.is_none() && app_dir.is_some() {
                    child.app_data_dir = app_dir.clone();
                }
                if child.project.is_none() && proj.is_some() {
                    child.project = proj.clone();
                }
            }
        }
    }

    if include_descendants && !seeds.is_empty() && !indices.is_empty() {
        let mut visited: HashSet<String> = seeds.iter().cloned().collect();
        let mut frontier = seeds;
        for _ in 0..MAX_SUBAGENT_DEPTH {
            if frontier.is_empty() {
                break;
            }
            let mut next_frontier = Vec::new();
            for parent_id in &frontier {
                for index in &indices {
                    let Some(children) = index.children_by_parent.get(parent_id) else {
                        continue;
                    };
                    for child in children {
                        if excluded.contains(&child.norm_id) {
                            continue;
                        }
                        add_target(
                            &mut targets,
                            NativeAgyDescendant {
                                id: child.id.clone(),
                                norm_id: child.norm_id.clone(),
                                app_data_dir: child.app_data_dir.clone(),
                                project: child.project.clone(),
                            },
                        );
                        if visited.insert(child.norm_id.clone()) {
                            next_frontier.push(child.norm_id.clone());
                        }
                    }
                }
            }
            frontier = next_frontier;
        }
    }

    NativeAgyDescendantsResult {
        descendants: targets,
        warnings,
    }
}

// ---------------------------------------------------------------------------
// Async N-API entry points
// ---------------------------------------------------------------------------

#[napi]
pub fn usage_stat_sqlite_files<'env>(
    env: &'env Env,
    files: Vec<String>,
) -> Result<PromiseRaw<'env, Vec<NativeSqliteChange>>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || stat_sqlite_files_sync(files))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:SQLite file stat failed"))?
            .map_err(Error::from_reason)
    })
}

#[napi]
pub fn usage_list_opencode_sessions<'env>(
    env: &'env Env,
    file: String,
) -> Result<PromiseRaw<'env, NativeOpenCodeSessionsResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || list_opencode_sessions_sync(&file))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:OpenCode session listing failed"))?
            .map_err(Error::from_reason)
    })
}

#[napi]
pub fn usage_scan_opencode_sessions<'env>(
    env: &'env Env,
    request: NativeOpenCodeScanRequest,
) -> Result<PromiseRaw<'env, NativeOpenCodeScanResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || scan_opencode_sessions_sync(request))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:OpenCode session scan failed"))?
            .map_err(Error::from_reason)
    })
}

#[napi]
pub fn usage_list_zcode_sessions<'env>(
    env: &'env Env,
    file: String,
) -> Result<PromiseRaw<'env, NativeZCodeSessionsResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || list_zcode_sessions_sync(&file))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:ZCode session listing failed"))?
            .map_err(Error::from_reason)
    })
}

#[napi]
pub fn usage_scan_zcode_sessions<'env>(
    env: &'env Env,
    request: NativeZCodeScanRequest,
) -> Result<PromiseRaw<'env, NativeZCodeScanResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || scan_zcode_sessions_sync(request))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:ZCode session scan failed"))?
            .map_err(Error::from_reason)
    })
}

#[napi]
pub fn usage_read_antigravity_workspaces<'env>(
    env: &'env Env,
    roots: Vec<String>,
    platform: String,
) -> Result<PromiseRaw<'env, NativeAgyWorkspacesResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || read_antigravity_workspaces_sync(roots, &platform))
            .await
            .map_err(|_| Error::from_reason("USAGE_ERR:EIO:Antigravity workspace scan failed"))
    })
}

#[napi]
pub fn usage_discover_antigravity_descendants<'env>(
    env: &'env Env,
    request: NativeAgyDescendantsRequest,
) -> Result<PromiseRaw<'env, NativeAgyDescendantsResult>> {
    env.spawn_future(async move {
        tokio::task::spawn_blocking(move || discover_antigravity_descendants_sync(request))
            .await
            .map_err(|_| {
                Error::from_reason("USAGE_ERR:EIO:Antigravity descendant discovery failed")
            })
    })
}
