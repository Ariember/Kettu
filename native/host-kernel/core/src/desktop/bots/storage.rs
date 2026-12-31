//! Symlink-safe read-only filesystem and SQLite storage readers for Bots.
//!
//! Never writes to disk, never follows symlinks or Windows reparse points
//! (including NTFS directory junctions and mount points), bounds all file reads,
//! and fails closed with `Err("needs_host")` on any ambiguity or tampering.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::project::{
    PageCursor, StoredBotChat, StoredBotRequest, StoredHandoffView, is_bot_id, is_valid_memory_id,
    parse_bot_chat, parse_handoff_view, parse_stored_request,
};
use super::{ColdBotRecord, NEEDS_HOST};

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
        return Err(NEEDS_HOST);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(NEEDS_HOST),
    }
}

fn resolve_safe_path(
    profile: &Path,
    parts: &[&str],
    expect_dir: bool,
) -> Result<Option<PathBuf>, &'static str> {
    if parts.is_empty() {
        return Err(NEEDS_HOST);
    }
    let mut cur = profile.to_path_buf();
    for (idx, part) in parts.iter().enumerate() {
        if !is_safe_segment(part) {
            return Err(NEEDS_HOST);
        }
        cur.push(part);
        let is_last = idx + 1 == parts.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(NEEDS_HOST);
                }
                if is_last {
                    if expect_dir && !meta.is_dir() {
                        return Err(NEEDS_HOST);
                    }
                    if !expect_dir && !meta.is_file() {
                        return Err(NEEDS_HOST);
                    }
                } else if !meta.is_dir() {
                    return Err(NEEDS_HOST);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(NEEDS_HOST),
        }
    }
    Ok(Some(cur))
}

fn open_regular_file_nofollow(path: &Path, max_bytes: usize) -> Result<File, &'static str> {
    let meta = fs::symlink_metadata(path).map_err(|_| NEEDS_HOST)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err(NEEDS_HOST);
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

    let file = opts.open(path).map_err(|_| NEEDS_HOST)?;
    let opened = file.metadata().map_err(|_| NEEDS_HOST)?;
    if is_symlink_or_reparse(&opened) || !opened.is_file() || opened.len() > max_bytes as u64 {
        return Err(NEEDS_HOST);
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
    limited.read_to_end(&mut buf).map_err(|_| NEEDS_HOST)?;
    if buf.len() > max_bytes {
        return Err(NEEDS_HOST);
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
    String::from_utf8(bytes).map(Some).map_err(|_| NEEDS_HOST)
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
        .map_err(|_| NEEDS_HOST)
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
                    return Err(NEEDS_HOST);
                }
                if suffix == "-journal" && meta.len() > 0 {
                    return Err(NEEDS_HOST);
                }
                if suffix == "-wal" && meta.len() > 0 {
                    wal = true;
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(NEEDS_HOST),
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
            .ok_or(NEEDS_HOST)?
            .replace('%', "%25")
            .replace('?', "%3f")
            .replace('#', "%23");
        #[cfg(windows)]
        let escaped = escaped.replace('\\', "/");
        let uri = format!("file:{escaped}?immutable=1");
        Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)
    }
    .map_err(|_| NEEDS_HOST)?;

    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| NEEDS_HOST)?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| NEEDS_HOST)?;

    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| NEEDS_HOST)?;
    if version < 0 || version > max_user_version {
        return Err(NEEDS_HOST);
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
        .map_err(|_| NEEDS_HOST)?;
    Ok(found.is_some())
}

// ---------------------------------------------------------------------------
// Bot directories, ROLE.md, and memory counts
// ---------------------------------------------------------------------------

/// Checks whether `<profile>/bots` exists as a non-symlink real directory.
pub(crate) fn probe_bots_root(profile: &Path) -> Result<bool, &'static str> {
    Ok(resolve_safe_path(profile, &["bots"], true)?.is_some())
}

/// Loads raw `bot.json` files for every `bot-*` directory under `<profile>/bots`.
pub(crate) fn load_bot_dirs(profile: &Path) -> Result<Vec<LoadedBotDir>, &'static str> {
    let Some(dir) = resolve_safe_path(profile, &["bots"], true)? else {
        return Ok(Vec::new());
    };
    let entries = fs::read_dir(&dir).map_err(|_| NEEDS_HOST)?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| NEEDS_HOST)?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            return Err(NEEDS_HOST);
        };
        if !is_safe_segment(name) {
            return Err(NEEDS_HOST);
        }
        let child_path = dir.join(name);
        let meta = fs::symlink_metadata(&child_path).map_err(|_| NEEDS_HOST)?;
        if is_symlink_or_reparse(&meta) {
            // Refuse any symlink or reparse point inside `bots/`.
            return Err(NEEDS_HOST);
        }
        if is_bot_id(name) {
            if !meta.is_dir() {
                return Err(NEEDS_HOST);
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
        return Err(NEEDS_HOST);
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
        return Err(NEEDS_HOST);
    }
    let Some(dir) = resolve_safe_path(profile, &["memory", "bots", bot_id], true)? else {
        return Ok(0);
    };
    let entries = fs::read_dir(&dir).map_err(|_| NEEDS_HOST)?;
    let mut count = 0usize;
    for entry in entries {
        let entry = entry.map_err(|_| NEEDS_HOST)?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            return Err(NEEDS_HOST);
        };
        let meta = fs::symlink_metadata(dir.join(name)).map_err(|_| NEEDS_HOST)?;
        if is_symlink_or_reparse(&meta) {
            return Err(NEEDS_HOST);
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
// Fail-closed runtime, channels, external, quarantine, and handoff checks
// ---------------------------------------------------------------------------

pub(crate) fn check_fail_closed_runtime_state(profile: &Path) -> Result<(), &'static str> {
    // Unreadable quarantine files require Node `UnreadableEntries` recovery.
    if resolve_safe_path(profile, &["state", "bots-requests-unreadable.json"], false)?.is_some()
        || resolve_safe_path(profile, &["state", "bots-handoffs-unreadable.json"], false)?.is_some()
    {
        return Err(NEEDS_HOST);
    }

    // Active running sessions cannot be reflected in cold mode.
    if let Some(val) = read_safe_json(
        profile,
        &["state", "running-sessions.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        let obj = val.as_object().ok_or(NEEDS_HOST)?;
        let version = obj
            .get("version")
            .and_then(Value::as_i64)
            .ok_or(NEEDS_HOST)?;
        if !(1..=MAX_RUNNING_SESSIONS_VERSION).contains(&version) {
            return Err(NEEDS_HOST);
        }
        let sessions = obj
            .get("sessions")
            .and_then(Value::as_array)
            .ok_or(NEEDS_HOST)?;
        if !sessions.is_empty() {
            return Err(NEEDS_HOST);
        }
    }

    // External Bot accounts require live connection status (`externalState`).
    if let Some(val) = read_safe_json(
        profile,
        &["external", "accounts.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        let obj = val.as_object().ok_or(NEEDS_HOST)?;
        if let Some(version) = obj.get("version").and_then(Value::as_i64)
            && version > MAX_EXTERNAL_ACCOUNTS_VERSION
        {
            return Err(NEEDS_HOST);
        }
        let accounts = obj
            .get("accounts")
            .and_then(Value::as_array)
            .ok_or(NEEDS_HOST)?;
        if !accounts.is_empty() {
            return Err(NEEDS_HOST);
        }
    }

    // Pending Bot runtime coordinator state requires live BotManager recovery.
    if let Some(val) = read_safe_json(
        profile,
        &["state", "bots-runtime.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        check_bots_runtime_idle(&val)?;
    }

    // Outbound remote handoffs require live RemoteHub tracking.
    if let Some(val) = read_safe_json(
        profile,
        &["state", "bots-remote-handoffs.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        let obj = val.as_object().ok_or(NEEDS_HOST)?;
        if let Some(version) = obj.get("version").and_then(Value::as_i64)
            && version > 1
        {
            return Err(NEEDS_HOST);
        }
        if obj
            .get("outbound")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty())
        {
            return Err(NEEDS_HOST);
        }
    }

    // Channel configs / per-Bot channel connections require live channel manager.
    if let Some(val) = read_safe_json(
        profile,
        &["state", "bots-channels.json"],
        MAX_SMALL_JSON_BYTES,
    )? {
        check_bots_channels_idle(&val)?;
    }

    Ok(())
}

fn check_bots_runtime_idle(val: &Value) -> Result<(), &'static str> {
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > 1
    {
        return Err(NEEDS_HOST);
    }

    let map_has_non_empty_array = |key: &str| -> bool {
        obj.get(key).and_then(Value::as_object).is_some_and(|map| {
            map.values()
                .any(|v| v.as_array().is_some_and(|arr| !arr.is_empty()))
        })
    };
    let array_non_empty = |key: &str| -> bool {
        obj.get(key)
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty())
    };

    if map_has_non_empty_array("pendingReports")
        || map_has_non_empty_array("channelReplies")
        || map_has_non_empty_array("channelWaiting")
        || map_has_non_empty_array("mainTurnQueues")
        || map_has_non_empty_array("memoryProposals")
        || map_has_non_empty_array("pausedCalls")
        || array_non_empty("mainTurnArmed")
        || array_non_empty("chatTurnArmed")
        || array_non_empty("siblingOpeningTurns")
        || array_non_empty("heldCleanups")
    {
        return Err(NEEDS_HOST);
    }

    if let Some(ws) = obj.get("webhookSessions").and_then(Value::as_object) {
        if !ws.is_empty() {
            return Err(NEEDS_HOST);
        }
    }

    Ok(())
}

fn check_bots_channels_idle(val: &Value) -> Result<(), &'static str> {
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(NEEDS_HOST)?;
    if version != 2 && version != 3 {
        return Err(NEEDS_HOST);
    }

    if let Some(configs) = obj.get("configs").and_then(Value::as_object) {
        for cfg in configs.values() {
            let Some(rec) = cfg.as_object() else {
                continue;
            };
            if rec.get("enabled").and_then(Value::as_bool) == Some(true)
                || rec
                    .get("defaultBotId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            {
                return Err(NEEDS_HOST);
            }
        }
    }

    if let Some(connections) = obj.get("connections").and_then(Value::as_object) {
        if !connections.is_empty() {
            return Err(NEEDS_HOST);
        }
    }

    Ok(())
}

/// Loads ended handoff history from `state/bots-handoffs.json`.
/// Fails closed if any in-flight handoff exists.
pub(crate) fn load_handoff_history(profile: &Path) -> Result<Vec<StoredHandoffView>, &'static str> {
    let Some(val) = read_safe_json(
        profile,
        &["state", "bots-handoffs.json"],
        MAX_SMALL_JSON_BYTES,
    )?
    else {
        return Ok(Vec::new());
    };
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && version > 1
    {
        return Err(NEEDS_HOST);
    }
    if obj
        .get("handoffs")
        .and_then(Value::as_array)
        .is_some_and(|arr| !arr.is_empty())
    {
        return Err(NEEDS_HOST);
    }
    let mut history = Vec::new();
    if let Some(raw_history) = obj.get("history").and_then(Value::as_array) {
        for item in raw_history {
            if let Some(view) = parse_handoff_view(item) {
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
                .map_err(|_| NEEDS_HOST)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| NEEDS_HOST)?;
            for row in rows {
                let (owner, json_text) = row.map_err(|_| NEEDS_HOST)?;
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
            let mut db_ids_all: HashMap<String, i64> = HashMap::new();

            // Check whether `bots-requests.json` has any entry newer than or
            // absent from `bots.db`; if so, fail closed so Node migrates it.
            if let Some(ref val) = file_json {
                let obj = val.as_object().ok_or(NEEDS_HOST)?;
                if let Some(version) = obj.get("version").and_then(Value::as_i64)
                    && version > 1
                {
                    return Err(NEEDS_HOST);
                }
                let file_reqs = obj
                    .get("requests")
                    .and_then(Value::as_array)
                    .ok_or(NEEDS_HOST)?;
                if !file_reqs.is_empty() {
                    let mut id_stmt = conn
                        .prepare("SELECT id, updated_at FROM requests")
                        .map_err(|_| NEEDS_HOST)?;
                    let id_rows = id_stmt
                        .query_map([], |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                        })
                        .map_err(|_| NEEDS_HOST)?;
                    for row in id_rows {
                        let (id, updated_at) = row.map_err(|_| NEEDS_HOST)?;
                        db_ids_all.insert(id, updated_at);
                    }
                    for raw_item in file_reqs {
                        let req = parse_stored_request(raw_item).ok_or(NEEDS_HOST)?;
                        match db_ids_all.get(&req.id) {
                            Some(&db_updated) if db_updated >= req.updated_at => {}
                            _ => return Err(NEEDS_HOST),
                        }
                    }
                }
            }

            // Mirror `BotRecordsDb::requestWindow(perBot = 100, since = now - 48h)`.
            let mut bot_stmt = conn
                .prepare("SELECT DISTINCT bot_id FROM requests")
                .map_err(|_| NEEDS_HOST)?;
            let bot_ids: Vec<String> = bot_stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|_| NEEDS_HOST)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| NEEDS_HOST)?;

            let mut page_stmt = conn
                .prepare(
                    "SELECT id, created_at, json FROM requests \
                     WHERE bot_id = ?1 AND (created_at, id) < (?2, ?3) \
                     ORDER BY created_at DESC, id DESC LIMIT ?4",
                )
                .map_err(|_| NEEDS_HOST)?;

            for bot_id in bot_ids {
                let page_rows: Vec<(String, i64, String)> = page_stmt
                    .query_map(
                        rusqlite::params![bot_id, CURSOR_START_AT, "", BOT_REQUESTS_LOADED + 1],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .map_err(|_| NEEDS_HOST)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| NEEDS_HOST)?;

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
                .map_err(|_| NEEDS_HOST)?;
            let open_rows = open_stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| NEEDS_HOST)?;
            for row in open_rows {
                let (id, json_text) = row.map_err(|_| NEEDS_HOST)?;
                let parsed_val: Value = serde_json::from_str(&json_text).map_err(|_| NEEDS_HOST)?;
                let req = parse_stored_request(&parsed_val).ok_or(NEEDS_HOST)?;
                requests_by_id.insert(id, req);
            }

            let since = now_ms.saturating_sub(RECENT_REQUESTS_MS);
            let mut since_stmt = conn
                .prepare("SELECT id, json FROM requests WHERE created_at >= ?1")
                .map_err(|_| NEEDS_HOST)?;
            let since_rows = since_stmt
                .query_map(rusqlite::params![since], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| NEEDS_HOST)?;
            for row in since_rows {
                let (id, json_text) = row.map_err(|_| NEEDS_HOST)?;
                if let Ok(parsed_val) = serde_json::from_str::<Value>(&json_text)
                    && let Some(req) = parse_stored_request(&parsed_val)
                {
                    requests_by_id.insert(id, req);
                }
            }
        }
    } else if let Some(val) = file_json {
        // Pure legacy JSON ledger (no `bots.db` yet).
        let obj = val.as_object().ok_or(NEEDS_HOST)?;
        if let Some(version) = obj.get("version").and_then(Value::as_i64)
            && version > 1
        {
            return Err(NEEDS_HOST);
        }
        let file_reqs = obj
            .get("requests")
            .and_then(Value::as_array)
            .ok_or(NEEDS_HOST)?;
        for raw_item in file_reqs {
            let req = parse_stored_request(raw_item).ok_or(NEEDS_HOST)?;
            requests_by_id.insert(req.id.clone(), req);
        }
    }

    Ok(LoadedBotRecords {
        saved_chats,
        requests: requests_by_id.into_values().collect(),
        tails,
    })
}

// ---------------------------------------------------------------------------
// Session reconciliation guard (`state/sessions.json`)
// ---------------------------------------------------------------------------

struct SessionMeta {
    archived: bool,
    unread: bool,
    bot_id: Option<String>,
    bot_role: Option<String>,
}

/// Ensures no Bot references a dangling, archived, or unread chat session that
/// `BotManager::reconcileMainSessions()` or `BotMoves::bringBack()` must fix.
pub(crate) fn validate_bot_sessions_state(
    profile: &Path,
    bots: &[ColdBotRecord],
) -> Result<(), &'static str> {
    let mut referenced_sessions = false;
    let bot_ids: HashSet<&str> = bots.iter().map(|b| b.bot.id.as_str()).collect();
    for item in bots {
        if item.bot.main_session_id.is_some()
            || item.bot.chats.iter().any(|c| c.session_id.is_some())
        {
            referenced_sessions = true;
            break;
        }
    }

    let sessions_json = read_safe_json(profile, &["state", "sessions.json"], MAX_JSON_BYTES)?;
    let Some(val) = sessions_json else {
        // If Bots reference sessions that are not in `sessions.json`, Node must
        // reconcile dangling session pointers.
        if referenced_sessions {
            return Err(NEEDS_HOST);
        }
        return Ok(());
    };

    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if let Some(version) = obj.get("version").and_then(Value::as_i64)
        && !(1..=MAX_SESSIONS_VERSION).contains(&version)
    {
        return Err(NEEDS_HOST);
    }
    let sessions_arr = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;

    let mut by_id: HashMap<String, SessionMeta> = HashMap::new();
    for item in sessions_arr {
        let Some(rec) = item.as_object() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        let archived = rec.get("archivedAt").is_some_and(|v| !v.is_null());
        let unread = rec.get("unread").and_then(Value::as_bool) == Some(true);
        let bot_obj = rec.get("bot").and_then(Value::as_object);
        let bot_id = bot_obj
            .and_then(|b| b.get("botId"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let bot_role = bot_obj
            .and_then(|b| b.get("role"))
            .and_then(Value::as_str)
            .map(str::to_owned);

        // If a session carries moved-away Bot state for one of our local Bots,
        // `BotMoves::bringBack()` must run in Node.
        if let Some(b) = bot_obj {
            if b.get("away").is_some_and(|v| !v.is_null())
                && bot_id.as_deref().is_some_and(|bid| bot_ids.contains(bid))
            {
                return Err(NEEDS_HOST);
            }
        }

        by_id.insert(
            id.to_owned(),
            SessionMeta {
                archived,
                unread,
                bot_id,
                bot_role,
            },
        );
    }

    for item in bots {
        if let Some(main_sid) = item.bot.main_session_id.as_deref() {
            let Some(meta) = by_id.get(main_sid) else {
                return Err(NEEDS_HOST);
            };
            if meta.archived
                || meta.bot_id.as_deref() != Some(item.bot.id.as_str())
                || meta.bot_role.as_deref() == Some("work")
            {
                return Err(NEEDS_HOST);
            }
        }
        for chat in &item.bot.chats {
            let Some(sid) = chat.session_id.as_deref() else {
                continue;
            };
            let Some(meta) = by_id.get(sid) else {
                return Err(NEEDS_HOST);
            };
            if !chat.archived && (meta.archived || meta.unread) {
                return Err(NEEDS_HOST);
            }
            if meta.bot_id.as_deref() != Some(item.bot.id.as_str()) {
                return Err(NEEDS_HOST);
            }
        }
    }

    Ok(())
}
