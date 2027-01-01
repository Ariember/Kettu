//! Symlink-safe filesystem and SQLite storage helpers for Bots.
//!
//! Never follows symlinks or Windows reparse points (including NTFS directory
//! junctions and mount points), bounds all file reads, and returns explicit
//! domain errors on containment, version, or storage corruption failures.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::tz::TimeZone;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::desktop::account::store::{check_store_file, write_file_atomic};

use super::project::{
    PageCursor, StoredBotChat, StoredBotRequest, StoredHandoffView, is_bot_id, is_valid_memory_id,
    page_of, parse_bot_chat, parse_handoff_view, parse_handoff_view_with_running,
    parse_stored_request, request_cursor, same_local_day,
};

pub(crate) const MAX_SMALL_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_ROLE_BYTES: usize = 4 * 1024 * 1024;
const MAX_BOTS_DB_VERSION: i64 = 1;
const MAX_SESSIONS_VERSION: i64 = 1;
const MAX_RUNNING_SESSIONS_VERSION: i64 = 1;
const MAX_EXTERNAL_ACCOUNTS_VERSION: i64 = 1;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 200;

/// Mirrors `src/agent-host/bots/bot-records.ts`.
const BOT_REQUESTS_LOADED: i64 = 100;
const RECENT_REQUESTS_MS: i64 = 48 * 60 * 60 * 1000;
/// `Number.MAX_SAFE_INTEGER` used as initial descending page cursor in `db.ts`.
const CURSOR_START_AT: i64 = 9_007_199_254_740_991;

pub(crate) struct LoadedBotDir {
    pub(crate) id: String,
    pub(crate) raw_json: Value,
}

pub(crate) struct RoleSnapshot {
    pub(crate) markdown: String,
    pub(crate) hash: String,
}

pub(crate) struct LoadedBotRecords {
    pub(crate) saved_chats: HashMap<String, Vec<StoredBotChat>>,
    pub(crate) requests: Vec<StoredBotRequest>,
    pub(crate) tails: HashMap<String, PageCursor>,
}

// ---------------------------------------------------------------------------
// Symlink / reparse-point safe filesystem primitives
// ---------------------------------------------------------------------------

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
        && !segment.chars().any(char::is_control)
}

pub(crate) fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err("operation_restricted");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

pub(crate) fn ensure_safe_state_dir(profile: &Path) -> Result<PathBuf, &'static str> {
    if !validate_profile_root(profile)? {
        fs::create_dir_all(profile).map_err(|_| "request_failed")?;
        if !validate_profile_root(profile)? {
            return Err("operation_restricted");
        }
    }
    let state_dir = profile.join("state");
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::create_dir(&state_dir).map_err(|_| "request_failed")?;
            let meta = fs::symlink_metadata(&state_dir).map_err(|_| "request_failed")?;
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(_) => return Err("request_failed"),
    }
    Ok(state_dir)
}

pub(crate) fn write_bot_json_atomic(
    profile: &Path,
    bot_id: &str,
    doc: &Value,
) -> Result<(), &'static str> {
    if !is_bot_id(bot_id) {
        return Err("invalid_request");
    }
    if !validate_profile_root(profile)? {
        return Err("not_found");
    }
    let Some(bot_dir) = resolve_safe_path(profile, &["bots", bot_id], true)? else {
        return Err("not_found");
    };
    let file = bot_dir.join("bot.json");
    check_store_file(&file)?;
    let mut text = serde_json::to_string_pretty(doc).map_err(|_| "request_failed")?;
    text.push('\n');
    write_file_atomic(&file, text.as_bytes())
}

fn resolve_safe_path(
    profile: &Path,
    parts: &[&str],
    expect_dir: bool,
) -> Result<Option<PathBuf>, &'static str> {
    if parts.is_empty() {
        return Err("operation_restricted");
    }
    let mut cur = profile.to_path_buf();
    for (idx, part) in parts.iter().enumerate() {
        if !is_safe_segment(part) {
            return Err("operation_restricted");
        }
        cur.push(part);
        let is_last = idx + 1 == parts.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
                if is_last {
                    if expect_dir && !meta.is_dir() {
                        return Err("operation_restricted");
                    }
                    if !expect_dir && !meta.is_file() {
                        return Err("operation_restricted");
                    }
                } else if !meta.is_dir() {
                    return Err("operation_restricted");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(Some(cur))
}

fn open_regular_file_nofollow(path: &Path, max_bytes: usize) -> Result<File, &'static str> {
    let meta = fs::symlink_metadata(path).map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err("operation_restricted");
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT so any raced symlink/reparse point is
        // opened as itself and rejected by the post-open metadata check below.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    let file = opts.open(path).map_err(|_| "request_failed")?;
    let opened = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&opened) || !opened.is_file() || opened.len() > max_bytes as u64 {
        return Err("operation_restricted");
    }
    Ok(file)
}

fn read_safe_bytes(
    profile: &Path,
    parts: &[&str],
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, &'static str> {
    let Some(path) = resolve_safe_path(profile, parts, false)? else {
        return Ok(None);
    };
    let file = open_regular_file_nofollow(&path, max_bytes)?;
    let mut buf = Vec::new();
    let mut limited = file.take((max_bytes as u64).saturating_add(1));
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() > max_bytes {
        return Err("operation_restricted");
    }
    Ok(Some(buf))
}

fn read_safe_text(
    profile: &Path,
    parts: &[&str],
    max_bytes: usize,
) -> Result<Option<String>, &'static str> {
    let Some(bytes) = read_safe_bytes(profile, parts, max_bytes)? else {
        return Ok(None);
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "request_failed")
}

pub(crate) fn read_safe_json(
    profile: &Path,
    parts: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some(bytes) = read_safe_bytes(profile, parts, max_bytes)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "request_failed")
}

fn open_readonly_sqlite(
    profile: &Path,
    parts: &[&str],
    max_user_version: i64,
) -> Result<Option<Connection>, &'static str> {
    let Some(path) = resolve_safe_path(profile, parts, false)? else {
        return Ok(None);
    };

    let mut wal = false;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(&name) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_file() {
                    return Err("operation_restricted");
                }
                if suffix == "-journal" && meta.len() > 0 {
                    return Err("request_failed");
                }
                if suffix == "-wal" && meta.len() > 0 {
                    wal = true;
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err("request_failed"),
        }
    }

    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = if wal {
        Connection::open_with_flags(&path, flags)
    } else {
        let escaped = path
            .to_str()
            .ok_or("operation_restricted")?
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23");
        #[cfg(windows)]
        let escaped = escaped.replace('\\', "/");
        let uri = format!("file:{escaped}?immutable=1");
        Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)
    }
    .map_err(|_| "request_failed")?;

    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| "request_failed")?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| "request_failed")?;

    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| "request_failed")?;
    if version < 0 || version > max_user_version {
        return Err("unsupported_version");
    }

    Ok(Some(conn))
}

fn sqlite_table_exists(conn: &Connection, table: &str) -> Result<bool, &'static str> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            rusqlite::params![table],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    Ok(found.is_some())
}

// ---------------------------------------------------------------------------
// Bot directories, ROLE.md, and memory counts
// ---------------------------------------------------------------------------

/// Checks whether `<profile>/bots` exists as a non-symlink real directory.
pub(crate) fn probe_bots_root(profile: &Path) -> Result<bool, &'static str> {
    Ok(resolve_safe_path(profile, &["bots"], true)?.is_some())
}

/// Loads raw `bot.json` for a single bot directory under `<profile>/bots`.
pub(crate) fn load_bot_dir(
    profile: &Path,
    bot_id: &str,
) -> Result<Option<LoadedBotDir>, &'static str> {
    if !is_bot_id(bot_id) {
        return Err("invalid_request");
    }
    let Some(raw_json) =
        read_safe_json(profile, &["bots", bot_id, "bot.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(None);
    };
    Ok(Some(LoadedBotDir {
        id: bot_id.to_owned(),
        raw_json,
    }))
}

/// Loads raw `bot.json` files for every `bot-*` directory under `<profile>/bots`.
pub(crate) fn load_bot_dirs(profile: &Path) -> Result<Vec<LoadedBotDir>, &'static str> {
    let Some(dir) = resolve_safe_path(profile, &["bots"], true)? else {
        return Ok(Vec::new());
    };
    let entries = fs::read_dir(&dir).map_err(|_| "request_failed")?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| "request_failed")?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            return Err("operation_restricted");
        };
        if !is_safe_segment(name) {
            return Err("operation_restricted");
        }
        let child_path = dir.join(name);
        let meta = fs::symlink_metadata(&child_path).map_err(|_| "request_failed")?;
        if is_symlink_or_reparse(&meta) {
            return Err("operation_restricted");
        }
        if is_bot_id(name) {
            if !meta.is_dir() {
                return Err("operation_restricted");
            }
            names.push(name.to_owned());
        }
    }
    names.sort();

    let mut out = Vec::with_capacity(names.len());
    for id in names {
        let Some(raw_json) =
            read_safe_json(profile, &["bots", &id, "bot.json"], MAX_SMALL_JSON_BYTES)?
        else {
            continue;
        };
        out.push(LoadedBotDir { id, raw_json });
    }
    Ok(out)
}

pub(crate) fn read_role_snapshot(
    profile: &Path,
    bot_id: &str,
) -> Result<RoleSnapshot, &'static str> {
    if !is_bot_id(bot_id) {
        return Err("invalid_request");
    }
    let raw = read_safe_text(profile, &["bots", bot_id, "ROLE.md"], MAX_ROLE_BYTES)?;
    let text = raw.unwrap_or_default();
    let hash = sha256_hex(text.as_bytes());
    Ok(RoleSnapshot {
        markdown: text,
        hash,
    })
}

pub(crate) fn read_memory_count(profile: &Path, bot_id: &str) -> Result<usize, &'static str> {
    if !is_bot_id(bot_id) {
        return Err("invalid_request");
    }
    let Some(dir) = resolve_safe_path(profile, &["memory", "bots", bot_id], true)? else {
        return Ok(0);
    };
    let entries = fs::read_dir(&dir).map_err(|_| "request_failed")?;
    let mut count = 0usize;
    for entry in entries {
        let entry = entry.map_err(|_| "request_failed")?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            return Err("operation_restricted");
        };
        let meta = fs::symlink_metadata(dir.join(name)).map_err(|_| "request_failed")?;
        if is_symlink_or_reparse(&meta) {
            return Err("operation_restricted");
        }
        if !meta.is_file() {
            continue;
        }
        if name.eq_ignore_ascii_case("MEMORY.md") {
            continue;
        }
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        if is_valid_memory_id(stem) {
            count += 1;
        }
    }
    Ok(count)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(hex_nibble((b >> 4) & 0x0f));
        out.push(hex_nibble(b & 0x0f));
    }
    out
}

fn hex_nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + (n - 10)) as char,
        _ => '0',
    }
}

// ---------------------------------------------------------------------------
// Storage integrity, runtime webhook counts, and handoff history
// ---------------------------------------------------------------------------

pub(crate) fn check_storage_integrity(profile: &Path) -> Result<(), &'static str> {
    // Unreadable quarantine files indicate storage corruption requiring repair.
    if resolve_safe_path(profile, &["state", "bots-requests-unreadable.json"], false)?.is_some()
        || resolve_safe_path(profile, &["state", "bots-handoffs-unreadable.json"], false)?.is_some()
    {
        return Err("request_failed");
    }

    if let Some(val) = read_safe_json(
        profile,
        &["state", "running-sessions.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        let obj = val.as_object().ok_or("request_failed")?;
        let version = obj
            .get("version")
            .and_then(Value::as_i64)
            .ok_or("request_failed")?;
        if !(1..=MAX_RUNNING_SESSIONS_VERSION).contains(&version) {
            return Err("unsupported_version");
        }
        obj.get("sessions")
            .and_then(Value::as_array)
            .ok_or("request_failed")?;
    }

    if let Some(val) = read_safe_json(
        profile,
        &["external", "accounts.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        let obj = val.as_object().ok_or("request_failed")?;
        if let Some(version) = obj.get("version").and_then(Value::as_i64)
            && version > MAX_EXTERNAL_ACCOUNTS_VERSION
        {
            return Err("unsupported_version");
        }
        obj.get("accounts")
            .and_then(Value::as_array)
            .ok_or("request_failed")?;
    }

    if let Some(val) = read_safe_json(
        profile,
        &["state", "bots-runtime.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        let obj = val.as_object().ok_or("request_failed")?;
        if let Some(version) = obj.get("version").and_then(Value::as_i64)
            && version > 1
        {
            return Err("unsupported_version");
        }
    }

    if let Some(val) = read_safe_json(
        profile,
        &["state", "bots-remote-handoffs.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        let obj = val.as_object().ok_or("request_failed")?;
        if let Some(version) = obj.get("version").and_then(Value::as_i64)
            && version > 1
        {
            return Err("unsupported_version");
        }
    }

    if let Some(val) = read_safe_json(
        profile,
        &["state", "bots-channels.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        let obj = val.as_object().ok_or("request_failed")?;
        let version = obj
            .get("version")
            .and_then(Value::as_i64)
            .ok_or("request_failed")?;
        if version != 2 && version != 3 {
            return Err("unsupported_version");
        }
    }

    Ok(())
}

/// Counts today's webhook follow-ups and queued calls per Bot from `bots-runtime.json`.
pub(crate) fn load_webhook_today_counts(
    profile: &Path,
    now_ms: i64,
    tz: &TimeZone,
) -> Result<(HashMap<String, usize>, HashMap<String, usize>), &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "bots-runtime.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok((HashMap::new(), HashMap::new()));
    };
    let obj = val.as_object().ok_or("request_failed")?;
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > 1
    {
        return Err("unsupported_version");
    }
    let mut today_by_bot: HashMap<String, usize> = HashMap::new();
    let mut queued_by_bot: HashMap<String, usize> = HashMap::new();
    let Some(ws) = obj.get("webhookSessions").and_then(Value::as_object) else {
        return Ok((today_by_bot, queued_by_bot));
    };
    for (bot_id, state) in ws {
        if !is_bot_id(bot_id) {
            continue;
        }
        let Some(rec) = state.as_object() else {
            continue;
        };
        let mut today = 0usize;
        let mut queued = 0usize;
        if let Some(follow) = rec.get("followUps").and_then(Value::as_object)
            && let Some(at) = follow.get("at").and_then(Value::as_i64)
            && let Some(count) = follow.get("count").and_then(Value::as_u64)
            && same_local_day(at, now_ms, tz)
        {
            today = today.saturating_add(count.min(usize::MAX as u64) as usize);
        }
        if let Some(sessions) = rec.get("sessions").and_then(Value::as_array) {
            for slot in sessions {
                if let Some(waiting) = slot.get("waiting").and_then(Value::as_array) {
                    queued = queued.saturating_add(waiting.len());
                    for call in waiting {
                        if let Some(at) = call.get("at").and_then(Value::as_i64)
                            && same_local_day(at, now_ms, tz)
                        {
                            today = today.saturating_add(1);
                        }
                    }
                }
            }
        }
        if today > 0 {
            today_by_bot.insert(bot_id.clone(), today);
        }
        if queued > 0 {
            queued_by_bot.insert(bot_id.clone(), queued);
        }
    }
    Ok((today_by_bot, queued_by_bot))
}

/// Loads active and ended handoffs from `state/bots-handoffs.json`.
pub(crate) fn load_handoff_history(profile: &Path) -> Result<Vec<StoredHandoffView>, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "bots-handoffs.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(Vec::new());
    };
    let obj = val.as_object().ok_or("request_failed")?;
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > 1
    {
        return Err("unsupported_version");
    }
    let mut seen_ids = HashSet::new();
    let mut history = Vec::new();
    if let Some(raw_active) = obj.get("handoffs").and_then(Value::as_array) {
        for item in raw_active {
            if let Some(view) = parse_handoff_view_with_running(item, true)
                && seen_ids.insert(view.id.clone())
            {
                history.push(view);
            }
        }
    }
    if let Some(raw_history) = obj.get("history").and_then(Value::as_array) {
        for item in raw_history {
            if let Some(view) = parse_handoff_view(item)
                && seen_ids.insert(view.id.clone())
            {
                history.push(view);
            }
        }
    }
    history.sort_by(|a, b| {
        let a_at = a.ended_at.unwrap_or(a.created_at);
        let b_at = b.ended_at.unwrap_or(b.created_at);
        b_at.cmp(&a_at)
    });
    history.truncate(200);
    Ok(history)
}

// ---------------------------------------------------------------------------
// Bot records (`state/bots.db`) and fallback `state/bots-requests.json`
// ---------------------------------------------------------------------------

pub(crate) fn load_requests(profile: &Path, now_ms: i64) -> Result<LoadedBotRecords, &'static str> {
    let db = open_readonly_sqlite(profile, &["state", "bots.db"], MAX_BOTS_DB_VERSION)?;
    let file_json = read_safe_json(profile, &["state", "bots-requests.json"], MAX_JSON_BYTES)?;

    let mut saved_chats: HashMap<String, Vec<StoredBotChat>> = HashMap::new();
    let mut requests_by_id: HashMap<String, StoredBotRequest> = HashMap::new();
    let mut tails: HashMap<String, PageCursor> = HashMap::new();

    if let Some(conn) = db {
        if sqlite_table_exists(&conn, "lists")? {
            let mut stmt = conn
                .prepare("SELECT owner, json FROM lists WHERE kind = 'chat' ORDER BY owner, seq")
                .map_err(|_| "request_failed")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| "request_failed")?;
            for row in rows {
                let (owner, json_text) = row.map_err(|_| "request_failed")?;
                if !is_bot_id(&owner) {
                    continue;
                }
                if let Ok(parsed_val) = serde_json::from_str::<Value>(&json_text)
                    && let Some(chat) = parse_bot_chat(&parsed_val)
                {
                    saved_chats.entry(owner).or_default().push(chat);
                }
            }
        }

        if sqlite_table_exists(&conn, "requests")? {
            // Mirror `BotRecordsDb::requestWindow(perBot = 100, since = now - 48h)`.
            let mut bot_stmt = conn
                .prepare("SELECT DISTINCT bot_id FROM requests")
                .map_err(|_| "request_failed")?;
            let bot_ids: Vec<String> = bot_stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|_| "request_failed")?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "request_failed")?;

            let mut page_stmt = conn
                .prepare(
                    "SELECT id, created_at, json FROM requests \
                     WHERE bot_id = ?1 AND (created_at, id) < (?2, ?3) \
                     ORDER BY created_at DESC, id DESC LIMIT ?4",
                )
                .map_err(|_| "request_failed")?;

            for bot_id in bot_ids {
                let page_rows: Vec<(String, i64, String)> = page_stmt
                    .query_map(
                        rusqlite::params![bot_id, CURSOR_START_AT, "", BOT_REQUESTS_LOADED + 1],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .map_err(|_| "request_failed")?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| "request_failed")?;

                let limit = BOT_REQUESTS_LOADED as usize;
                for (id, _at, json_text) in page_rows.iter().take(limit) {
                    if let Ok(parsed_val) = serde_json::from_str::<Value>(json_text)
                        && let Some(req) = parse_stored_request(&parsed_val)
                    {
                        requests_by_id.insert(id.clone(), req);
                    }
                }
                if page_rows.len() > limit
                    && let Some((last_id, last_at, _)) = page_rows.get(limit - 1)
                {
                    tails.insert(
                        bot_id,
                        PageCursor {
                            at: (*last_at).max(0) as u64,
                            id: last_id.clone(),
                        },
                    );
                }
            }

            let mut open_stmt = conn
                .prepare("SELECT id, json FROM requests WHERE open = 1")
                .map_err(|_| "request_failed")?;
            let open_rows = open_stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| "request_failed")?;
            for row in open_rows {
                let (id, json_text) = row.map_err(|_| "request_failed")?;
                let parsed_val: Value =
                    serde_json::from_str(&json_text).map_err(|_| "request_failed")?;
                let req = parse_stored_request(&parsed_val).ok_or("request_failed")?;
                requests_by_id.insert(id, req);
            }

            let since = now_ms.saturating_sub(RECENT_REQUESTS_MS);
            let mut since_stmt = conn
                .prepare("SELECT id, json FROM requests WHERE created_at >= ?1")
                .map_err(|_| "request_failed")?;
            let since_rows = since_stmt
                .query_map(rusqlite::params![since], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| "request_failed")?;
            for row in since_rows {
                let (id, json_text) = row.map_err(|_| "request_failed")?;
                if let Ok(parsed_val) = serde_json::from_str::<Value>(&json_text)
                    && let Some(req) = parse_stored_request(&parsed_val)
                {
                    requests_by_id.insert(id, req);
                }
            }
        }

        // Overlay any newer fallback entries from `state/bots-requests.json`.
        if let Some(val) = file_json {
            merge_fallback_requests(&val, &mut requests_by_id)?;
        }
    } else if let Some(val) = file_json {
        merge_fallback_requests(&val, &mut requests_by_id)?;
    }

    Ok(LoadedBotRecords {
        saved_chats,
        requests: requests_by_id.into_values().collect(),
        tails,
    })
}

fn merge_fallback_requests(
    val: &Value,
    requests_by_id: &mut HashMap<String, StoredBotRequest>,
) -> Result<(), &'static str> {
    let obj = val.as_object().ok_or("request_failed")?;
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > 1
    {
        return Err("unsupported_version");
    }
    let file_reqs = obj
        .get("requests")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    for raw_item in file_reqs {
        let req = parse_stored_request(raw_item).ok_or("request_failed")?;
        let keep = requests_by_id
            .get(&req.id)
            .is_none_or(|existing| req.updated_at > existing.updated_at);
        if keep {
            requests_by_id.insert(req.id.clone(), req);
        }
    }
    Ok(())
}

pub(crate) fn load_bot_requests_page(
    profile: &Path,
    bot_id: &str,
    before: Option<&PageCursor>,
    limit: usize,
) -> Result<(Vec<StoredBotRequest>, Option<PageCursor>), &'static str> {
    if !is_bot_id(bot_id) {
        return Err("invalid_request");
    }
    let db = open_readonly_sqlite(profile, &["state", "bots.db"], MAX_BOTS_DB_VERSION)?;
    let file_json = read_safe_json(profile, &["state", "bots-requests.json"], MAX_JSON_BYTES)?;
    let mut requests_by_id: HashMap<String, StoredBotRequest> = HashMap::new();

    if let Some(conn) = db
        && sqlite_table_exists(&conn, "requests")?
    {
        let mut stmt = conn
            .prepare("SELECT id, json FROM requests WHERE bot_id = ?1")
            .map_err(|_| "request_failed")?;
        let rows = stmt
            .query_map(rusqlite::params![bot_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| "request_failed")?;
        for row in rows {
            let (id, json_text) = row.map_err(|_| "request_failed")?;
            if let Ok(parsed_val) = serde_json::from_str::<Value>(&json_text)
                && let Some(req) = parse_stored_request(&parsed_val)
            {
                requests_by_id.insert(id, req);
            }
        }
    }

    if let Some(val) = file_json {
        let mut fallback = HashMap::new();
        merge_fallback_requests(&val, &mut fallback)?;
        for (id, req) in fallback {
            if req.bot_id != bot_id {
                continue;
            }
            let keep = requests_by_id
                .get(&id)
                .is_none_or(|existing| req.updated_at > existing.updated_at);
            if keep {
                requests_by_id.insert(id, req);
            }
        }
    }

    let all: Vec<StoredBotRequest> = requests_by_id.into_values().collect();
    Ok(page_of(&all, request_cursor, before, limit))
}

pub(crate) fn validate_sessions_index(profile: &Path) -> Result<(), &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)? else {
        return Ok(());
    };
    let obj = val.as_object().ok_or("request_failed")?;
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && !(1..=MAX_SESSIONS_VERSION).contains(&version)
    {
        return Err("unsupported_version");
    }
    obj.get("sessions")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    Ok(())
}
