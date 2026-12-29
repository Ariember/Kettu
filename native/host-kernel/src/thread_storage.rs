//! Per-connection views keep mixed legacy and v20 thread rows readable on the native paths.

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn blob_path(root: Option<&Path>, hash: &str, size: i64) -> Option<PathBuf> {
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let shard = root?.join(&hash[..2]);
    if !shard.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let path = shard.join(hash);
    let meta = path.symlink_metadata().ok()?;
    (meta.is_file() && meta.len() == u64::try_from(size).ok()?).then_some(path)
}

pub(crate) fn configure(db: &Connection, blobs_dir: Option<String>) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8;
    db.create_scalar_function(
        c"kettu_entry_json",
        1,
        flags | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let compressed = ctx.get_raw(0).as_blob()?;
            // A damaged row must be skipped by the same validators that handle malformed legacy JSON.
            let json = zstd::stream::decode_all(compressed)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .filter(|text| serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok());
            Ok(json.unwrap_or_else(|| "null".to_owned()))
        },
    )?;
    let root = blobs_dir.map(PathBuf::from);
    let check_root = root.clone();
    db.create_scalar_function(
        c"kettu_has_blob",
        2,
        flags | FunctionFlags::SQLITE_DIRECTONLY,
        move |ctx| {
            Ok(blob_path(check_root.as_deref(), ctx.get_raw(0).as_str()?, ctx.get(1)?).is_some())
        },
    )?;
    db.create_scalar_function(
        c"kettu_read_blob",
        2,
        flags | FunctionFlags::SQLITE_DIRECTONLY,
        move |ctx| {
            let hash = ctx.get_raw(0).as_str()?;
            let data = blob_path(root.as_deref(), hash, ctx.get(1)?)
                .and_then(|path| std::fs::read(path).ok())
                .filter(|bytes| format!("{:x}", Sha256::digest(bytes)) == hash);
            Ok(data)
        },
    )?;
    // Project only the requested rows. The query planner pushes the session and position
    // bounds through the views, including when the worker indexes one message window.
    db.execute_batch(
        "CREATE TEMP VIEW kettu_thread_entries AS
            SELECT session_id, pos, turn, entry_id, kind,
            CASE WHEN json_zstd IS NULL THEN json ELSE kettu_entry_json(json_zstd) END AS json
            FROM main.entries;
         CREATE TEMP VIEW kettu_thread_entries_by_kind AS
            SELECT session_id, pos, turn, entry_id, kind,
            CASE WHEN json_zstd IS NULL THEN json ELSE kettu_entry_json(json_zstd) END AS json
            FROM main.entries INDEXED BY entries_by_kind;",
    )
}
