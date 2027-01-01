use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};

use super::content::{parse_stored_anchor, serialize_comment_anchor};
use super::parse::SentThreadScope;
use super::state::{is_symlink_or_reparse, probe_rel_entry, put_content, remove_content_hashes};
use super::types::*;

const SQLITE_BUSY_TIMEOUT_MS: u64 = 500;
const MAX_DATA_DOC_BYTES: usize = 256 * 1024;
const MAX_DATA_TOTAL_BYTES: i64 = 16 * 1024 * 1024;

pub(crate) fn artifact_visible(owner_account_id: Option<&str>, account_id: Option<&str>) -> bool {
    match owner_account_id {
        None => true,
        Some(owner) => account_id.is_some_and(|acct| acct == owner),
    }
}

fn effective_owner<'a>(
    db_owner: Option<&'a str>,
    artifact_id: &str,
    legacy_owners: &'a HashMap<String, String>,
) -> Option<&'a str> {
    db_owner.or_else(|| legacy_owners.get(artifact_id).map(String::as_str))
}

fn check_schema_version(conn: &Connection) -> Result<(), &'static str> {
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| "request_failed")?;
    if ver != THREAD_DB_SCHEMA_VERSION {
        return Err("request_failed");
    }
    Ok(())
}

/// Opens `<profile>/state/threads.db` read-only. Returns `Ok(None)` when the database file
/// and its sidecars do not exist yet (fresh profile). Fails closed with `Err("request_failed")`
/// on symlinks, reparse points, stray sidecars, schema mismatch, or corruption.
pub(crate) fn open_read(profile: &Path) -> Result<Option<Connection>, &'static str> {
    let db_entry = probe_rel_entry(profile, &["state", "threads.db"])?;
    let Some((db_path, meta)) = db_entry else {
        for suffix in ["threads.db-wal", "threads.db-shm", "threads.db-journal"] {
            if probe_rel_entry(profile, &["state", suffix])?.is_some() {
                return Err("request_failed");
            }
        }
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("request_failed");
    }
    let conn = super::super::read_database(&db_path).map_err(|_| "request_failed")?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| "request_failed")?;
    check_schema_version(&conn)?;
    Ok(Some(conn))
}

/// Opens an existing `<profile>/state/threads.db` read-write with foreign keys enabled and
/// trusted_schema disabled. Returns `Ok(None)` when the database and sidecars do not exist yet,
/// and fails closed with `Err("request_failed")` on symlinks, reparse points, stray sidecars, or
/// schema mismatch.
pub(crate) fn open_write_if_exists(profile: &Path) -> Result<Option<Connection>, &'static str> {
    let Some((db_path, meta)) = probe_rel_entry(profile, &["state", "threads.db"])? else {
        for suffix in ["threads.db-wal", "threads.db-shm", "threads.db-journal"] {
            if probe_rel_entry(profile, &["state", suffix])?.is_some() {
                return Err("request_failed");
            }
        }
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("request_failed");
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = db_path.as_os_str().to_owned();
        name.push(suffix);
        match fs::symlink_metadata(&name) {
            Ok(side_meta) => {
                if is_symlink_or_reparse(&side_meta) || !side_meta.is_file() {
                    return Err("request_failed");
                }
                if suffix == "-journal" && side_meta.len() > 0 {
                    return Err("request_failed");
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err("request_failed"),
        }
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&db_path, flags).map_err(|_| "request_failed")?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| "request_failed")?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| "request_failed")?;
    check_schema_version(&conn)?;
    Ok(Some(conn))
}

/// Opens an existing `<profile>/state/threads.db` read-write with foreign keys enabled and
/// trusted_schema disabled. Never creates a new database file; returns `Err("not_found")` if
/// absent and `Err("request_failed")` on symlinks or schema mismatch.
pub(crate) fn open_write(profile: &Path) -> Result<Connection, &'static str> {
    open_write_if_exists(profile)?.ok_or("not_found")
}

/// Backfills verified legacy Kettu account ownership onto unowned artifacts without overwriting
/// existing owners, matching `ArtifactStore.claimOwners`.
pub(crate) fn claim_legacy_owners(
    conn: &mut Connection,
    legacy_owners: &HashMap<String, String>,
) -> Result<usize, &'static str> {
    if legacy_owners.is_empty() {
        return Ok(0);
    }
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let mut changed = 0usize;
    {
        let mut stmt = tx
            .prepare("UPDATE artifacts SET owner_account_id = ? WHERE id = ? AND owner_account_id IS NULL")
            .map_err(|_| "request_failed")?;
        for (id, acct) in legacy_owners {
            let n = stmt
                .execute(params![acct, id])
                .map_err(|_| "request_failed")?;
            changed += n;
        }
    }
    tx.commit().map_err(|_| "request_failed")?;
    Ok(changed)
}

pub(crate) fn list_artifacts(
    conn: &Connection,
    account_id: Option<&str>,
    legacy_owners: &HashMap<String, String>,
    deleted: bool,
) -> Result<Vec<ArtifactListingRow>, &'static str> {
    let mut head_types: HashMap<String, String> = HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT t.artifact_id, t.type FROM artifact_types t
                 JOIN artifacts a ON a.id = t.artifact_id AND t.n = a.head",
            )
            .map_err(|_| "request_failed")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| "request_failed")?;
        for r in rows {
            let (id, typ) = r.map_err(|_| "request_failed")?;
            head_types.insert(id, typ);
        }
    }

    let query = if deleted {
        "SELECT a.id, a.title, a.project, COALESCE(v.author, a.session_id) AS shown_under, a.head,
           v.pages, v.size, a.created_at, a.updated_at, a.deleted_at, a.seen,
           (SELECT COUNT(*) FROM artifact_files f WHERE f.artifact_id = a.id AND f.n = a.head) AS files,
           EXISTS (SELECT 1 FROM artifact_files f
             WHERE f.artifact_id = a.id AND f.n = a.head AND f.path = 'canvas.json') AS canvas,
           a.owner_account_id
         FROM artifacts a JOIN artifact_versions v ON v.artifact_id = a.id AND v.n = a.head
         WHERE a.deleted_at IS NOT NULL ORDER BY a.deleted_at DESC, a.id DESC"
    } else {
        "SELECT a.id, a.title, a.project, COALESCE(v.author, a.session_id) AS shown_under, a.head,
           v.pages, v.size, a.created_at, a.updated_at, a.deleted_at, a.seen,
           (SELECT COUNT(*) FROM artifact_files f WHERE f.artifact_id = a.id AND f.n = a.head) AS files,
           EXISTS (SELECT 1 FROM artifact_files f
             WHERE f.artifact_id = a.id AND f.n = a.head AND f.path = 'canvas.json') AS canvas,
           a.owner_account_id
         FROM artifacts a JOIN artifact_versions v ON v.artifact_id = a.id AND v.n = a.head
         WHERE a.deleted_at IS NULL ORDER BY a.updated_at DESC, a.id DESC"
    };
    let mut stmt = conn.prepare(query).map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map([], |row| {
            let id: String = row.get(0)?;
            Ok((
                ArtifactListingRow {
                    id,
                    title: row.get(1)?,
                    project: row.get(2)?,
                    shown_under: row.get(3)?,
                    head: row.get(4)?,
                    pages: row.get(5)?,
                    size: row.get(6)?,
                    created_at: row.get(7)?,
                    updated_at: row.get(8)?,
                    deleted_at: row.get(9)?,
                    seen: row.get(10)?,
                    files: row.get(11)?,
                    canvas: row.get::<_, i64>(12)? == 1,
                    type_name: None,
                },
                row.get::<_, Option<String>>(13)?,
            ))
        })
        .map_err(|_| "request_failed")?;

    let mut out = Vec::new();
    for r in rows {
        let (mut item, db_owner) = r.map_err(|_| "request_failed")?;
        let eff_owner = effective_owner(db_owner.as_deref(), &item.id, legacy_owners);
        if !artifact_visible(eff_owner, account_id) {
            continue;
        }
        let typ = head_types.get(&item.id).cloned();
        if let Some(ref t) = typ
            && !is_artifact_type_name(t)
        {
            continue;
        }
        item.type_name = typ;
        out.push(item);
    }
    Ok(out)
}

pub(crate) fn hidden_ids(
    conn: &Connection,
    account_id: Option<&str>,
    legacy_owners: &HashMap<String, String>,
) -> Result<Vec<String>, &'static str> {
    let mut stmt = conn
        .prepare("SELECT id, owner_account_id FROM artifacts")
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for r in rows {
        if out.len() >= MAX_HIDDEN_IDS {
            break;
        }
        let (id, db_owner) = r.map_err(|_| "request_failed")?;
        let eff_owner = effective_owner(db_owner.as_deref(), &id, legacy_owners);
        if eff_owner.is_some()
            && !artifact_visible(eff_owner, account_id)
            && is_artifact_id(&id)
            && seen.insert(id.clone())
        {
            out.push(id);
        }
    }
    Ok(out)
}

pub(crate) fn get_artifact_record(
    conn: &Connection,
    id: &str,
    account_id: Option<&str>,
    legacy_owners: &HashMap<String, String>,
) -> Result<ArtifactRecord, &'static str> {
    let row = conn
        .query_row(
            "SELECT id, project, title, head, session_id, created_at, updated_at, deleted_at, seen, owner_account_id
             FROM artifacts WHERE id = ?",
            params![id],
            |r| {
                Ok(ArtifactRecord {
                    id: r.get(0)?,
                    project: r.get(1)?,
                    title: r.get(2)?,
                    head: r.get(3)?,
                    session_id: r.get(4)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                    deleted_at: r.get(7)?,
                    seen: r.get(8)?,
                    owner_account_id: r.get(9)?,
                })
            },
        )
        .optional()
        .map_err(|_| "request_failed")?;
    let Some(mut artifact) = row else {
        return Err("not_found");
    };
    let eff_owner = effective_owner(
        artifact.owner_account_id.as_deref(),
        &artifact.id,
        legacy_owners,
    );
    if !artifact_visible(eff_owner, account_id) {
        return Err("not_found");
    }
    if artifact.owner_account_id.is_none()
        && let Some(claimed) = legacy_owners.get(&artifact.id)
    {
        artifact.owner_account_id = Some(claimed.clone());
    }
    // Check if head has an unsupported newer type (same exclusion as listArtifacts).
    let head_type: Option<String> = conn
        .query_row(
            "SELECT type FROM artifact_types WHERE artifact_id = ? AND n = ?",
            params![id, artifact.head],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    if let Some(ref t) = head_type
        && !is_artifact_type_name(t)
    {
        return Err("not_found");
    }
    Ok(artifact)
}

pub(crate) fn get_version_files(
    conn: &Connection,
    id: &str,
    version: i64,
) -> Result<Vec<StoredFile>, &'static str> {
    let mut stmt = conn
        .prepare("SELECT path, hash, size FROM artifact_files WHERE artifact_id = ? AND n = ? ORDER BY path")
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map(params![id, version], |r| {
            Ok(StoredFile {
                path: r.get(0)?,
                hash: r.get(1)?,
                size: r.get(2)?,
            })
        })
        .map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|_| "request_failed")?);
    }
    Ok(out)
}

pub(crate) fn get_found_version(
    conn: &Connection,
    id: &str,
    version: Option<i64>,
    account_id: Option<&str>,
    legacy_owners: &HashMap<String, String>,
) -> Result<FoundVersion, &'static str> {
    let artifact = get_artifact_record(conn, id, account_id, legacy_owners)?;
    let n = version.unwrap_or(artifact.head);
    let ver = conn
        .query_row(
            "SELECT n, size, pages, author, note, created_at FROM artifact_versions WHERE artifact_id = ? AND n = ?",
            params![id, n],
            |r| {
                Ok(VersionRecord {
                    version: r.get(0)?,
                    size: r.get(1)?,
                    pages: r.get(2)?,
                    author: r.get(3)?,
                    note: r.get(4)?,
                    created_at: r.get(5)?,
                })
            },
        )
        .optional()
        .map_err(|_| "request_failed")?
        .ok_or("not_found")?;
    let files = get_version_files(conn, id, n)?;
    let type_info = conn
        .query_row(
            "SELECT type, format FROM artifact_types WHERE artifact_id = ? AND n = ?",
            params![id, n],
            |r| {
                Ok(ArtifactTypeInfo {
                    name: r.get(0)?,
                    format: r.get(1)?,
                })
            },
        )
        .optional()
        .map_err(|_| "request_failed")?;
    if let Some(ref ti) = type_info
        && !is_artifact_type_name(&ti.name)
    {
        return Err("invalid_request");
    }
    Ok(FoundVersion {
        artifact,
        version: ver,
        files,
        type_info,
    })
}

pub(crate) fn get_versions(
    conn: &Connection,
    id: &str,
    account_id: Option<&str>,
    legacy_owners: &HashMap<String, String>,
) -> Result<Vec<VersionRecord>, &'static str> {
    get_artifact_record(conn, id, account_id, legacy_owners)?;
    let mut stmt = conn
        .prepare(
            "SELECT n, size, pages, author, note, created_at FROM artifact_versions WHERE artifact_id = ? ORDER BY n DESC",
        )
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map(params![id], |r| {
            Ok(VersionRecord {
                version: r.get(0)?,
                size: r.get(1)?,
                pages: r.get(2)?,
                author: r.get(3)?,
                note: r.get(4)?,
                created_at: r.get(5)?,
            })
        })
        .map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|_| "request_failed")?);
    }
    Ok(out)
}

pub(crate) fn declaration_at(
    conn: &Connection,
    id: &str,
    n: i64,
) -> Result<(Vec<String>, i64), &'static str> {
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT capabilities, runtime FROM artifact_runtime WHERE artifact_id = ? AND n = ?",
            params![id, n],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    let Some((caps_json, runtime)) = row else {
        return Ok((Vec::new(), RUNTIME_VERSION));
    };
    let caps: Vec<String> = serde_json::from_str(&caps_json).map_err(|_| "request_failed")?;
    Ok((caps, runtime))
}

pub(crate) fn is_strict_artifact(
    conn: &Connection,
    id: &str,
    head: i64,
) -> Result<bool, &'static str> {
    let (caps, _) = declaration_at(conn, id, head)?;
    Ok(caps.iter().any(|c| c == "files" || c == "sample"))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn create_artifact(
    conn: &mut Connection,
    profile: &Path,
    id: &str,
    project: &str,
    session_id: &str,
    title: &str,
    files: &[(String, Vec<u8>)],
    pages: i64,
    note: Option<&str>,
    type_info: Option<&ArtifactTypeInfo>,
    at: i64,
    owner_account_id: Option<&str>,
) -> Result<(), &'static str> {
    let mut stored: Vec<StoredFile> = Vec::with_capacity(files.len());
    let mut total_size = 0i64;
    for (file_path, bytes) in files {
        let hash = put_content(profile, bytes)?;
        let size = bytes.len() as i64;
        total_size = total_size.saturating_add(size);
        stored.push(StoredFile {
            path: file_path.clone(),
            hash,
            size,
        });
    }

    let author: Option<&str> = if session_id.is_empty() {
        None
    } else {
        Some(session_id)
    };
    let seen: Option<i64> = if author.is_none() { Some(1) } else { None };

    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO artifacts (id, project, title, head, session_id, created_at, updated_at, seen, owner_account_id)
         VALUES (?, ?, ?, 1, ?, ?, ?, ?, ?)",
        params![id, project, title, session_id, at, at, seen, owner_account_id],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO artifact_versions (artifact_id, n, size, pages, author, note, created_at, batch_id)
         VALUES (?, 1, ?, ?, ?, ?, ?, NULL)",
        params![id, total_size, pages, author, note, at],
    )
    .map_err(|_| "request_failed")?;
    for f in &stored {
        tx.execute(
            "INSERT INTO artifact_files (artifact_id, n, path, hash, size) VALUES (?, 1, ?, ?, ?)",
            params![id, f.path, f.hash, f.size],
        )
        .map_err(|_| "request_failed")?;
    }
    if let Some(ti) = type_info {
        tx.execute(
            "INSERT INTO artifact_types (artifact_id, n, type, format) VALUES (?, 1, ?, ?)",
            params![id, ti.name, ti.format],
        )
        .map_err(|_| "request_failed")?;
    }
    tx.execute(
        "INSERT INTO artifact_runtime (artifact_id, n, capabilities, runtime) VALUES (?, 1, '[]', ?)",
        params![id, RUNTIME_VERSION],
    )
    .map_err(|_| "request_failed")?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(())
}

pub(crate) fn see_artifact(
    conn: &mut Connection,
    id: &str,
    version: i64,
    account_id: Option<&str>,
) -> Result<(Option<i64>, bool), &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Ok((artifact.seen, false));
    }
    let next = artifact.head.min(artifact.seen.unwrap_or(0).max(version));
    if next < 1 || artifact.seen.is_some_and(|s| next <= s) {
        return Ok((artifact.seen, false));
    }
    let updated = tx
        .execute(
            "UPDATE artifacts SET seen = ? WHERE id = ? AND (seen IS NULL OR seen < ?)",
            params![next, id, next],
        )
        .map_err(|_| "request_failed")?;
    if updated == 0 {
        return Ok((artifact.seen, false));
    }
    tx.commit().map_err(|_| "request_failed")?;
    Ok((Some(next), true))
}

pub(crate) fn rename_artifact(
    conn: &mut Connection,
    id: &str,
    title: &str,
    account_id: Option<&str>,
) -> Result<bool, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    if artifact.title == title {
        return Ok(false);
    }
    let updated = tx
        .execute(
            "UPDATE artifacts SET title = ? WHERE id = ? AND deleted_at IS NULL",
            params![title, id],
        )
        .map_err(|_| "request_failed")?;
    if updated != 1 {
        return Err("conflict");
    }
    tx.commit().map_err(|_| "request_failed")?;
    Ok(true)
}

pub(crate) fn trash_artifact(
    conn: &mut Connection,
    id: &str,
    at: i64,
    account_id: Option<&str>,
) -> Result<(), &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let updated = tx
        .execute(
            "UPDATE artifacts SET deleted_at = ? WHERE id = ? AND deleted_at IS NULL",
            params![at, id],
        )
        .map_err(|_| "request_failed")?;
    if updated != 1 {
        return Err("conflict");
    }
    tx.commit().map_err(|_| "request_failed")?;
    Ok(())
}

pub(crate) fn restore_artifact(
    conn: &mut Connection,
    id: &str,
    account_id: Option<&str>,
) -> Result<(), &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_none() {
        return Err("conflict");
    }
    let updated = tx
        .execute(
            "UPDATE artifacts SET deleted_at = NULL WHERE id = ? AND deleted_at IS NOT NULL",
            params![id],
        )
        .map_err(|_| "request_failed")?;
    if updated != 1 {
        return Err("conflict");
    }
    tx.commit().map_err(|_| "request_failed")?;
    Ok(())
}

pub(crate) fn erase_artifact(
    conn: &mut Connection,
    profile: &Path,
    id: &str,
    account_id: Option<&str>,
) -> Result<(), &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_none() {
        return Err("conflict");
    }
    let hashes: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT DISTINCT hash FROM artifact_files WHERE artifact_id = ?")
            .map_err(|_| "request_failed")?;
        let rows = stmt
            .query_map(params![id], |r| r.get::<_, String>(0))
            .map_err(|_| "request_failed")?;
        let mut v = Vec::new();
        for r in rows {
            v.push(r.map_err(|_| "request_failed")?);
        }
        v
    };
    let deleted = tx
        .execute(
            "DELETE FROM artifacts WHERE id = ? AND deleted_at IS NOT NULL",
            params![id],
        )
        .map_err(|_| "request_failed")?;
    if deleted != 1 {
        return Err("conflict");
    }
    let mut orphans = Vec::new();
    {
        let mut stmt = tx
            .prepare("SELECT 1 FROM artifact_files WHERE hash = ? LIMIT 1")
            .map_err(|_| "request_failed")?;
        for h in hashes {
            let still_used = stmt
                .query_row(params![&h], |_| Ok(()))
                .optional()
                .map_err(|_| "request_failed")?;
            if still_used.is_none() {
                orphans.push(h);
            }
        }
    }
    tx.commit().map_err(|_| "request_failed")?;
    if !orphans.is_empty() {
        remove_content_hashes(profile, &orphans);
    }
    let _ = conn.execute_batch("PRAGMA incremental_vacuum(200)");
    Ok(())
}

pub(crate) fn check_from_base(
    conn: &Connection,
    artifact: &ArtifactRecord,
    base_version: i64,
    paths: &[String],
    declares: bool,
) -> Result<(), &'static str> {
    if base_version == artifact.head {
        return Ok(());
    }
    if base_version < 1 || base_version > artifact.head {
        return Err("conflict");
    }
    let base_map: HashMap<String, String> = get_version_files(conn, &artifact.id, base_version)?
        .into_iter()
        .map(|f| (f.path, f.hash))
        .collect();
    let head_map: HashMap<String, String> = get_version_files(conn, &artifact.id, artifact.head)?
        .into_iter()
        .map(|f| (f.path, f.hash))
        .collect();
    for p in paths {
        if base_map.get(p) != head_map.get(p) {
            return Err("conflict");
        }
    }
    if declares {
        let base_decl = declaration_at(conn, &artifact.id, base_version)?;
        let head_decl = declaration_at(conn, &artifact.id, artifact.head)?;
        if base_decl != head_decl {
            return Err("conflict");
        }
    }
    Ok(())
}

pub(crate) fn restore_version(
    conn: &mut Connection,
    id: &str,
    version: i64,
    base_version: i64,
    at: i64,
    account_id: Option<&str>,
) -> Result<i64, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    if artifact.head != base_version || version >= artifact.head {
        return Err("conflict");
    }
    let restored: VersionRecord = tx
        .query_row(
            "SELECT n, size, pages, author, note, created_at FROM artifact_versions WHERE artifact_id = ? AND n = ?",
            params![id, version],
            |r| {
                Ok(VersionRecord {
                    version: r.get(0)?,
                    size: r.get(1)?,
                    pages: r.get(2)?,
                    author: r.get(3)?,
                    note: r.get(4)?,
                    created_at: r.get(5)?,
                })
            },
        )
        .optional()
        .map_err(|_| "request_failed")?
        .ok_or("not_found")?;

    let n = artifact.head + 1;
    tx.execute(
        "INSERT INTO artifact_versions (artifact_id, n, size, pages, author, note, created_at, batch_id)
         VALUES (?, ?, ?, ?, NULL, NULL, ?, NULL)",
        params![id, n, restored.size, restored.pages, at],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO artifact_files (artifact_id, n, path, hash, size)
         SELECT artifact_id, ?, path, hash, size FROM artifact_files WHERE artifact_id = ? AND n = ?",
        params![n, id, restored.version],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO artifact_types (artifact_id, n, type, format)
         SELECT artifact_id, ?, type, format FROM artifact_types WHERE artifact_id = ? AND n = ?",
        params![n, id, restored.version],
    )
    .map_err(|_| "request_failed")?;
    let (caps, runtime) = declaration_at(&tx, id, restored.version)?;
    let caps_json = serde_json::to_string(&caps).map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO artifact_runtime (artifact_id, n, capabilities, runtime) VALUES (?, ?, ?, ?)",
        params![id, n, caps_json, runtime],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "UPDATE artifacts SET head = ?, updated_at = ?, seen = ? WHERE id = ?",
        params![n, at, n, id],
    )
    .map_err(|_| "request_failed")?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(n)
}

pub(super) struct AgentEdit<'a> {
    pub(super) author: &'a str,
    pub(super) title: Option<&'a str>,
    pub(super) note: Option<&'a str>,
    pub(super) expected: &'a ArtifactRecord,
}

pub(super) struct VersionEdit<'a> {
    pub(super) files: HashMap<&'a str, Option<&'a [u8]>>,
    pub(super) pages: Option<i64>,
    pub(super) expected_type: Option<&'a ArtifactTypeInfo>,
    pub(super) agent: Option<AgentEdit<'a>>,
}

pub(crate) fn write_single_file_version(
    conn: &mut Connection,
    profile: &Path,
    id: &str,
    base_version: i64,
    file_path: &str,
    bytes: &[u8],
    pages_if_entry: Option<i64>,
    expected_type: Option<&ArtifactTypeInfo>,
    at: i64,
    account_id: Option<&str>,
) -> Result<i64, &'static str> {
    write_version(
        conn,
        profile,
        id,
        base_version,
        VersionEdit {
            files: HashMap::from([(file_path, Some(bytes))]),
            pages: pages_if_entry,
            expected_type,
            agent: None,
        },
        at,
        account_id,
    )
}

pub(super) fn write_version(
    conn: &mut Connection,
    profile: &Path,
    id: &str,
    base_version: i64,
    edit: VersionEdit<'_>,
    at: i64,
    account_id: Option<&str>,
) -> Result<i64, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    if let Some(agent) = &edit.agent {
        if artifact.project != agent.expected.project
            || artifact.head != agent.expected.head
            || artifact.owner_account_id != agent.expected.owner_account_id
            || (agent.title.is_some() && agent.expected.title != artifact.title)
        {
            return Err("conflict");
        }
        if has_node_anchored_threads(&tx, id)? {
            return Err("operation_restricted");
        }
    }
    let paths = edit
        .files
        .keys()
        .map(|p| (*p).to_owned())
        .collect::<Vec<_>>();
    check_from_base(&tx, &artifact, base_version, &paths, edit.agent.is_some())?;
    let expected_type = edit.expected_type;

    let mut files: HashMap<String, StoredFile> = get_version_files(&tx, id, artifact.head)?
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect();
    let head_type: Option<ArtifactTypeInfo> = tx
        .query_row(
            "SELECT type, format FROM artifact_types WHERE artifact_id = ? AND n = ?",
            params![id, artifact.head],
            |r| {
                Ok(ArtifactTypeInfo {
                    name: r.get(0)?,
                    format: r.get(1)?,
                })
            },
        )
        .optional()
        .map_err(|_| "request_failed")?;
    if head_type.as_ref().map(|t| t.name.as_str()) != expected_type.map(|t| t.name.as_str()) {
        return Err("operation_restricted");
    }

    let projected_size: i64 = files
        .values()
        .filter(|f| !edit.files.contains_key(f.path.as_str()))
        .map(|f| f.size)
        .sum::<i64>()
        .saturating_add(edit.files.values().flatten().map(|b| b.len() as i64).sum());
    if projected_size as usize > MAX_VERSION_BYTES {
        return Err("text_too_long");
    }

    for (&file_path, bytes) in &edit.files {
        if let Some(bytes) = bytes {
            let hash = put_content(profile, bytes)?;
            files.insert(
                file_path.to_owned(),
                StoredFile {
                    path: file_path.to_owned(),
                    hash,
                    size: bytes.len() as i64,
                },
            );
        } else {
            files.remove(file_path);
        }
    }

    let head_pages: i64 = tx
        .query_row(
            "SELECT pages FROM artifact_versions WHERE artifact_id = ? AND n = ?",
            params![id, artifact.head],
            |r| r.get(0),
        )
        .map_err(|_| "request_failed")?;
    let entry_changed =
        edit.files.contains_key(ARTIFACT_ENTRY) || edit.files.contains_key(CANVAS_FILE);
    let pages = if entry_changed {
        edit.pages.unwrap_or(head_pages)
    } else if expected_type.is_some() {
        1
    } else {
        head_pages
    };

    let n = artifact.head + 1;
    let author = edit.agent.as_ref().map(|change| change.author);
    let title = edit.agent.as_ref().and_then(|change| change.title);
    let note = edit.agent.as_ref().and_then(|change| change.note);
    let seen = if author.is_some() {
        artifact.seen
    } else {
        Some(n)
    };
    tx.execute(
        "INSERT INTO artifact_versions (artifact_id, n, size, pages, author, note, created_at, batch_id)
         VALUES (?, ?, ?, ?, ?, ?, ?, NULL)",
        params![id, n, projected_size, pages, author, note, at],
    )
    .map_err(|_| "request_failed")?;
    for f in files.values() {
        tx.execute(
            "INSERT INTO artifact_files (artifact_id, n, path, hash, size) VALUES (?, ?, ?, ?, ?)",
            params![id, n, f.path, f.hash, f.size],
        )
        .map_err(|_| "request_failed")?;
    }
    if let Some(ti) = expected_type {
        tx.execute(
            "INSERT INTO artifact_types (artifact_id, n, type, format) VALUES (?, ?, ?, ?)",
            params![id, n, ti.name, ti.format],
        )
        .map_err(|_| "request_failed")?;
    }
    let (caps, runtime) = declaration_at(&tx, id, artifact.head)?;
    let caps_json = serde_json::to_string(&caps).map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO artifact_runtime (artifact_id, n, capabilities, runtime) VALUES (?, ?, ?, ?)",
        params![id, n, caps_json, runtime],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "UPDATE artifacts SET head = ?, updated_at = ?, seen = ?, title = COALESCE(?, title) WHERE id = ?",
        params![n, at, seen, title, id],
    )
    .map_err(|_| "request_failed")?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(n)
}

// ---------------------------------------------------------------------------
// Comments
// ---------------------------------------------------------------------------

fn read_comments_for_thread(
    conn: &Connection,
    artifact_id: &str,
    thread_id: &str,
) -> Result<Vec<ArtifactCommentRow>, &'static str> {
    let mut stmt = conn
        .prepare(
            "SELECT n, person, session_id, body, created_at, sent_at
             FROM artifact_comments WHERE artifact_id = ? AND thread_id = ? ORDER BY n",
        )
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map(params![artifact_id, thread_id], |r| {
            Ok(ArtifactCommentRow {
                n: r.get(0)?,
                person: r.get(1)?,
                session_id: r.get(2)?,
                body: r.get(3)?,
                created_at: r.get(4)?,
                sent_at: r.get(5)?,
            })
        })
        .map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|_| "request_failed")?);
    }
    Ok(out)
}

fn read_thread_now(
    conn: &Connection,
    artifact_id: &str,
    thread_id: &str,
) -> Result<CommentThreadRow, &'static str> {
    let row = conn
        .query_row(
            "SELECT id, anchor, resolved_at, sent_at, sent_to
             FROM artifact_threads WHERE artifact_id = ? AND id = ?",
            params![artifact_id, thread_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()
        .map_err(|_| "request_failed")?
        .ok_or("not_found")?;
    let comments = read_comments_for_thread(conn, artifact_id, thread_id)?;
    Ok(CommentThreadRow {
        id: row.0,
        anchor: parse_stored_anchor(&row.1),
        resolved_at: row.2,
        sent_at: row.3,
        sent_to: row.4,
        comments,
    })
}

pub(crate) fn has_node_anchored_threads(conn: &Connection, id: &str) -> Result<bool, &'static str> {
    let mut stmt = conn
        .prepare("SELECT anchor FROM artifact_threads WHERE artifact_id = ?")
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map(params![id], |r| r.get::<_, String>(0))
        .map_err(|_| "request_failed")?;
    for r in rows {
        let anchor_json = r.map_err(|_| "request_failed")?;
        if parse_stored_anchor(&anchor_json).has_nodes {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn read_threads(
    conn: &Connection,
    id: &str,
    account_id: Option<&str>,
    legacy_owners: &HashMap<String, String>,
) -> Result<Vec<CommentThreadRow>, &'static str> {
    get_artifact_record(conn, id, account_id, legacy_owners)?;
    let mut comments_by_thread: HashMap<String, Vec<ArtifactCommentRow>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT thread_id, n, person, session_id, body, created_at, sent_at
                 FROM artifact_comments WHERE artifact_id = ? ORDER BY thread_id, n",
            )
            .map_err(|_| "request_failed")?;
        let rows = stmt
            .query_map(params![id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    ArtifactCommentRow {
                        n: r.get(1)?,
                        person: r.get(2)?,
                        session_id: r.get(3)?,
                        body: r.get(4)?,
                        created_at: r.get(5)?,
                        sent_at: r.get(6)?,
                    },
                ))
            })
            .map_err(|_| "request_failed")?;
        for r in rows {
            let (tid, c) = r.map_err(|_| "request_failed")?;
            comments_by_thread.entry(tid).or_default().push(c);
        }
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, anchor, resolved_at, sent_at, sent_to
             FROM artifact_threads WHERE artifact_id = ? ORDER BY created_at, id",
        )
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map(params![id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    for r in rows {
        let (tid, anchor_json, resolved_at, sent_at, sent_to) = r.map_err(|_| "request_failed")?;
        let comments = comments_by_thread.remove(&tid).unwrap_or_default();
        out.push(CommentThreadRow {
            id: tid,
            anchor: parse_stored_anchor(&anchor_json),
            resolved_at,
            sent_at,
            sent_to,
            comments,
        });
    }
    Ok(out)
}

pub(crate) fn reanchor_threads(
    conn: &mut Connection,
    id: &str,
    updates: &[(String, CommentAnchor)],
    account_id: Option<&str>,
) -> Result<(), &'static str> {
    if updates.is_empty() {
        return Ok(());
    }
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    for (tid, anchor) in updates {
        let json_str = serde_json::to_string(&serialize_comment_anchor(anchor))
            .map_err(|_| "request_failed")?;
        tx.execute(
            "UPDATE artifact_threads SET anchor = ? WHERE artifact_id = ? AND id = ?",
            params![json_str, id, tid],
        )
        .map_err(|_| "request_failed")?;
    }
    tx.commit().map_err(|_| "request_failed")?;
    Ok(())
}

pub(crate) fn add_thread(
    conn: &mut Connection,
    id: &str,
    thread_id: &str,
    anchor: &CommentAnchor,
    body: &str,
    at: i64,
    account_id: Option<&str>,
) -> Result<CommentThreadRow, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let count: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM artifact_threads WHERE artifact_id = ?",
            params![id],
            |r| r.get(0),
        )
        .map_err(|_| "request_failed")?;
    if count >= THREADS_PER_ARTIFACT {
        return Err("conflict");
    }
    let anchor_json =
        serde_json::to_string(&serialize_comment_anchor(anchor)).map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO artifact_threads (artifact_id, id, anchor, created_at) VALUES (?, ?, ?, ?)",
        params![id, thread_id, anchor_json, at],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO artifact_comments (artifact_id, thread_id, n, person, session_id, body, created_at)
         VALUES (?, ?, 0, ?, NULL, ?, ?)",
        params![id, thread_id, OWNER, body, at],
    )
    .map_err(|_| "request_failed")?;
    let thread = read_thread_now(&tx, id, thread_id)?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(thread)
}

pub(crate) fn reply_thread(
    conn: &mut Connection,
    id: &str,
    thread_id: &str,
    body: &str,
    at: i64,
    account_id: Option<&str>,
) -> Result<CommentThreadRow, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let current = read_thread_now(&tx, id, thread_id)?;
    if current.comments.len() >= COMMENTS_PER_THREAD {
        return Err("conflict");
    }
    tx.execute(
        "INSERT INTO artifact_comments (artifact_id, thread_id, n, person, session_id, body, created_at)
         VALUES (?, ?, COALESCE((SELECT MAX(n) FROM artifact_comments WHERE artifact_id = ? AND thread_id = ?), -1) + 1, ?, NULL, ?, ?)",
        params![id, thread_id, id, thread_id, OWNER, body, at],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "UPDATE artifact_threads SET sent_at = NULL, sent_to = NULL WHERE artifact_id = ? AND id = ?",
        params![id, thread_id],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "UPDATE artifact_threads
         SET changed_at = NULL,
             changed_by = NULL,
             batch_id = CASE
               WHEN EXISTS (
                 SELECT 1
                 FROM artifact_comment_batches b
                 JOIN artifact_comment_batch_items i
                   ON i.artifact_id = b.artifact_id AND i.batch_id = b.id
                 WHERE b.artifact_id = artifact_threads.artifact_id
                   AND b.id = artifact_threads.batch_id
                   AND i.thread_id = artifact_threads.id
                   AND b.status IN ('running', 'queued')
                   AND i.outcome = 'queued'
               ) THEN batch_id
               ELSE NULL
             END
         WHERE artifact_id = ? AND id = ?",
        params![id, thread_id],
    )
    .map_err(|_| "request_failed")?;
    let thread = read_thread_now(&tx, id, thread_id)?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(thread)
}

pub(crate) fn resolve_thread(
    conn: &mut Connection,
    id: &str,
    thread_id: &str,
    resolved: bool,
    at: i64,
    account_id: Option<&str>,
) -> Result<CommentThreadRow, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let _ = read_thread_now(&tx, id, thread_id)?;
    if resolved {
        tx.execute(
            "UPDATE artifact_threads SET resolved_at = ?, changed_at = NULL, changed_by = NULL WHERE artifact_id = ? AND id = ?",
            params![at, id, thread_id],
        )
        .map_err(|_| "request_failed")?;
    } else {
        tx.execute(
            "UPDATE artifact_threads SET resolved_at = NULL, sent_at = NULL, sent_to = NULL, changed_at = NULL, changed_by = NULL, batch_id = NULL WHERE artifact_id = ? AND id = ?",
            params![id, thread_id],
        )
        .map_err(|_| "request_failed")?;
    }
    let thread = read_thread_now(&tx, id, thread_id)?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(thread)
}

pub(crate) fn delete_thread(
    conn: &mut Connection,
    id: &str,
    thread_id: &str,
    account_id: Option<&str>,
) -> Result<(), &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let _ = read_thread_now(&tx, id, thread_id)?;
    let deleted = tx
        .execute(
            "DELETE FROM artifact_threads WHERE artifact_id = ? AND id = ?",
            params![id, thread_id],
        )
        .map_err(|_| "request_failed")?;
    if deleted != 1 {
        return Err("not_found");
    }
    tx.commit().map_err(|_| "request_failed")?;
    Ok(())
}

pub(crate) fn delete_comment_message(
    conn: &mut Connection,
    id: &str,
    thread_id: &str,
    comment_n: i64,
    account_id: Option<&str>,
) -> Result<Option<CommentThreadRow>, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let _ = read_thread_now(&tx, id, thread_id)?;
    let comment: Option<(Option<String>, Option<i64>)> = tx
        .query_row(
            "SELECT session_id, sent_at FROM artifact_comments WHERE artifact_id = ? AND thread_id = ? AND n = ?",
            params![id, thread_id, comment_n],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    let Some((session_id, sent_at)) = comment else {
        return Err("not_found");
    };
    if session_id.is_some() || sent_at.is_some() {
        return Err("conflict");
    }
    let deleted = tx
        .execute(
            "DELETE FROM artifact_comments WHERE artifact_id = ? AND thread_id = ? AND n = ?",
            params![id, thread_id, comment_n],
        )
        .map_err(|_| "request_failed")?;
    if deleted != 1 {
        return Err("not_found");
    }
    let remaining = read_comments_for_thread(&tx, id, thread_id)?;
    if remaining.is_empty() {
        tx.execute(
            "DELETE FROM artifact_threads WHERE artifact_id = ? AND id = ?",
            params![id, thread_id],
        )
        .map_err(|_| "request_failed")?;
        tx.commit().map_err(|_| "request_failed")?;
        return Ok(None);
    }
    let has_unsent = remaining
        .iter()
        .any(|c| c.session_id.is_none() && c.sent_at.is_none());
    if !has_unsent {
        let last_sent: Option<(Option<i64>, Option<String>)> = tx
            .query_row(
                "SELECT sent_at, sent_to FROM artifact_comments
                 WHERE artifact_id = ? AND thread_id = ? AND session_id IS NULL AND sent_at IS NOT NULL
                 ORDER BY sent_at DESC, n DESC LIMIT 1",
                params![id, thread_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|_| "request_failed")?;
        if let Some((Some(sa), st)) = last_sent {
            tx.execute(
                "UPDATE artifact_threads SET sent_at = ?, sent_to = ? WHERE artifact_id = ? AND id = ?",
                params![sa, st, id, thread_id],
            )
            .map_err(|_| "request_failed")?;
        } else {
            let last_agent: Option<(i64, Option<String>)> = tx
                .query_row(
                    "SELECT created_at, session_id FROM artifact_comments
                     WHERE artifact_id = ? AND thread_id = ? AND session_id IS NOT NULL
                     ORDER BY n DESC LIMIT 1",
                    params![id, thread_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|_| "request_failed")?;
            if let Some((ca, sid)) = last_agent {
                tx.execute(
                    "UPDATE artifact_threads SET sent_at = ?, sent_to = ? WHERE artifact_id = ? AND id = ?",
                    params![ca, sid, id, thread_id],
                )
                .map_err(|_| "request_failed")?;
            }
        }
    }
    let thread = read_thread_now(&tx, id, thread_id)?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(Some(thread))
}

pub(crate) fn repin_thread(
    conn: &mut Connection,
    id: &str,
    thread_id: &str,
    anchor: &CommentAnchor,
    account_id: Option<&str>,
) -> Result<CommentThreadRow, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let _ = read_thread_now(&tx, id, thread_id)?;
    let anchor_json =
        serde_json::to_string(&serialize_comment_anchor(anchor)).map_err(|_| "request_failed")?;
    let updated = tx
        .execute(
            "UPDATE artifact_threads SET anchor = ? WHERE artifact_id = ? AND id = ?",
            params![anchor_json, id, thread_id],
        )
        .map_err(|_| "request_failed")?;
    if updated != 1 {
        return Err("not_found");
    }
    let thread = read_thread_now(&tx, id, thread_id)?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(thread)
}

pub(crate) fn mark_threads_sent(
    conn: &mut Connection,
    id: &str,
    thread_ids: &[String],
    session_id: &str,
    sent_comments: Option<&[SentThreadScope]>,
    at: i64,
    account_id: Option<&str>,
) -> Result<(), &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let empty_legacy = HashMap::new();
    let artifact = get_artifact_record(&tx, id, account_id, &empty_legacy)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let scope_map: Option<HashMap<&str, &SentThreadScope>> =
        sent_comments.map(|list| list.iter().map(|s| (s.thread_id.as_str(), s)).collect());

    for tid in thread_ids {
        let _ = read_thread_now(&tx, id, tid)?;
        if let Some(scope) = scope_map.as_ref().and_then(|m| m.get(tid.as_str())) {
            for r in &scope.comments {
                if let Some(created_at) = r.created_at {
                    tx.execute(
                        "UPDATE artifact_comments SET sent_at = ?, sent_to = ?
                         WHERE artifact_id = ? AND thread_id = ? AND n = ? AND created_at = ? AND session_id IS NULL AND sent_at IS NULL",
                        params![at, session_id, id, tid, r.n, created_at],
                    )
                    .map_err(|_| "request_failed")?;
                } else {
                    tx.execute(
                        "UPDATE artifact_comments SET sent_at = ?, sent_to = ?
                         WHERE artifact_id = ? AND thread_id = ? AND n = ? AND session_id IS NULL AND sent_at IS NULL",
                        params![at, session_id, id, tid, r.n],
                    )
                    .map_err(|_| "request_failed")?;
                }
            }
            let has_unsent: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM artifact_comments WHERE artifact_id = ? AND thread_id = ? AND session_id IS NULL AND sent_at IS NULL LIMIT 1",
                    params![id, tid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|_| "request_failed")?;
            if has_unsent.is_some() {
                tx.execute(
                    "UPDATE artifact_threads SET sent_at = NULL, sent_to = NULL WHERE artifact_id = ? AND id = ?",
                    params![id, tid],
                )
                .map_err(|_| "request_failed")?;
            } else {
                tx.execute(
                    "UPDATE artifact_threads SET sent_at = ?, sent_to = ? WHERE artifact_id = ? AND id = ?",
                    params![at, session_id, id, tid],
                )
                .map_err(|_| "request_failed")?;
            }
        } else {
            tx.execute(
                "UPDATE artifact_threads SET sent_at = ?, sent_to = ? WHERE artifact_id = ? AND id = ?",
                params![at, session_id, id, tid],
            )
            .map_err(|_| "request_failed")?;
            tx.execute(
                "UPDATE artifact_comments SET sent_at = ?, sent_to = ?
                 WHERE artifact_id = ? AND thread_id = ? AND session_id IS NULL AND sent_at IS NULL",
                params![at, session_id, id, tid],
            )
            .map_err(|_| "request_failed")?;
        }
    }
    tx.commit().map_err(|_| "request_failed")?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Consents
// ---------------------------------------------------------------------------

pub(crate) fn list_consents(
    conn: &Connection,
    account_id: Option<&str>,
    legacy_owners: &HashMap<String, String>,
) -> Result<Vec<ConsentDbRow>, &'static str> {
    let mut stmt = conn
        .prepare(
            "SELECT a.id, a.title, a.project, group_concat(c.capability) AS capabilities, a.owner_account_id
             FROM artifact_consents c JOIN artifacts a ON a.id = c.artifact_id
             WHERE a.deleted_at IS NULL
             GROUP BY a.id ORDER BY a.title COLLATE NOCASE, a.id",
        )
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map([], |r| {
            let raw_caps: String = r.get(3)?;
            let mut caps: Vec<String> = raw_caps
                .split(',')
                .filter(|c| is_consent_capability(c))
                .map(ToOwned::to_owned)
                .collect();
            caps.sort();
            caps.dedup();
            Ok((
                ConsentDbRow {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    project: r.get(2)?,
                    capabilities: caps,
                },
                r.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    for r in rows {
        if out.len() >= MAX_CONSENTS {
            break;
        }
        let (row, db_owner) = r.map_err(|_| "request_failed")?;
        let eff_owner = effective_owner(db_owner.as_deref(), &row.id, legacy_owners);
        if artifact_visible(eff_owner, account_id) {
            out.push(row);
        }
    }
    Ok(out)
}

pub(crate) fn has_consent(
    conn: &Connection,
    id: &str,
    capability: &str,
) -> Result<bool, &'static str> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM artifact_consents WHERE artifact_id = ? AND capability = ? LIMIT 1",
            params![id, capability],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    Ok(found.is_some())
}

// ---------------------------------------------------------------------------
// Artifact runtime data store (`artifact_data` / `artifact_data_totals`)
// ---------------------------------------------------------------------------

pub(crate) fn data_collections(
    conn: &Connection,
    artifact_id: &str,
) -> Result<Vec<String>, &'static str> {
    let mut stmt = conn
        .prepare("SELECT DISTINCT collection FROM artifact_data WHERE artifact_id = ? ORDER BY collection")
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map(params![artifact_id], |r| r.get::<_, String>(0))
        .map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|_| "request_failed")?);
    }
    Ok(out)
}

pub(crate) fn data_get(
    conn: &Connection,
    artifact_id: &str,
    collection: &str,
    doc_id: &str,
) -> Result<Option<Value>, &'static str> {
    let row: Option<(String, i64, i64)> = conn
        .query_row(
            "SELECT json, version, updated_at FROM artifact_data WHERE artifact_id = ? AND collection = ? AND doc_id = ?",
            params![artifact_id, collection, doc_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    let Some((raw_json, version, updated_at)) = row else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(&raw_json).map_err(|_| "request_failed")?;
    Ok(Some(json!({
        "id": doc_id,
        "version": version,
        "updatedAt": updated_at,
        "value": value,
    })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn data_put(
    conn: &mut Connection,
    artifact_id: &str,
    collection: &str,
    doc_id: &str,
    input: &Value,
    merge: bool,
    base_version: Option<i64>,
    at: i64,
) -> Result<(String, i64), &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let existing: Option<(String, i64, i64)> = tx
        .query_row(
            "SELECT json, size, version FROM artifact_data WHERE artifact_id = ? AND collection = ? AND doc_id = ?",
            params![artifact_id, collection, doc_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|_| "request_failed")?;

    let (cur_ver, old_size, next_val) = match existing {
        Some((raw, sz, ver)) => {
            if let Some(exp) = base_version
                && exp != ver
            {
                return Err("conflict");
            }
            let val = if merge {
                let mut cur: Value = serde_json::from_str(&raw).map_err(|_| "request_failed")?;
                let (Some(cur_obj), Some(patch_obj)) = (cur.as_object_mut(), input.as_object())
                else {
                    return Err("invalid_request");
                };
                for (k, v) in patch_obj {
                    if v.is_null() {
                        cur_obj.remove(k);
                    } else {
                        cur_obj.insert(k.clone(), v.clone());
                    }
                }
                cur
            } else {
                input.clone()
            };
            (ver, sz, val)
        }
        None => {
            if let Some(exp) = base_version
                && exp != 0
            {
                return Err("conflict");
            }
            if merge && !input.is_object() {
                return Err("invalid_request");
            }
            (0, 0, input.clone())
        }
    };

    let serialized = serde_json::to_string(&next_val).map_err(|_| "invalid_request")?;
    let new_size = serialized.len();
    if new_size > MAX_DATA_DOC_BYTES {
        return Err("text_too_long");
    }
    let cur_total: i64 = tx
        .query_row(
            "SELECT bytes FROM artifact_data_totals WHERE artifact_id = ?",
            params![artifact_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?
        .unwrap_or(0);
    let next_total = cur_total
        .saturating_sub(old_size)
        .saturating_add(new_size as i64);
    if next_total > MAX_DATA_TOTAL_BYTES {
        return Err("text_too_long");
    }
    let next_ver = cur_ver + 1;
    tx.execute(
        "INSERT INTO artifact_data (artifact_id, collection, doc_id, json, size, version, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT (artifact_id, collection, doc_id) DO UPDATE SET
           json = excluded.json,
           size = excluded.size,
           version = excluded.version,
           updated_at = excluded.updated_at",
        params![artifact_id, collection, doc_id, serialized, new_size as i64, next_ver, at],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT INTO artifact_data_totals (artifact_id, bytes, seq) VALUES (?, ?, 1)
         ON CONFLICT (artifact_id) DO UPDATE SET bytes = excluded.bytes, seq = seq + 1",
        params![artifact_id, next_total],
    )
    .map_err(|_| "request_failed")?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok((doc_id.to_owned(), next_ver))
}

pub(crate) fn data_delete(
    conn: &mut Connection,
    artifact_id: &str,
    collection: &str,
    doc_id: &str,
    base_version: Option<i64>,
) -> Result<bool, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let existing: Option<(i64, i64)> = tx
        .query_row(
            "SELECT size, version FROM artifact_data WHERE artifact_id = ? AND collection = ? AND doc_id = ?",
            params![artifact_id, collection, doc_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    let Some((old_size, ver)) = existing else {
        return Ok(false);
    };
    if let Some(exp) = base_version
        && exp != ver
    {
        return Err("conflict");
    }
    tx.execute(
        "DELETE FROM artifact_data WHERE artifact_id = ? AND collection = ? AND doc_id = ?",
        params![artifact_id, collection, doc_id],
    )
    .map_err(|_| "request_failed")?;
    tx.execute(
        "UPDATE artifact_data_totals SET bytes = MAX(0, bytes - ?), seq = seq + 1 WHERE artifact_id = ?",
        params![old_size, artifact_id],
    )
    .map_err(|_| "request_failed")?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(true)
}

pub(crate) fn data_list(
    conn: &Connection,
    artifact_id: &str,
    collection: &str,
    after: Option<&str>,
    limit: usize,
) -> Result<Value, &'static str> {
    let fetch = (limit + 1) as i64;
    let mut stmt = if after.is_some() {
        conn.prepare(
            "SELECT doc_id, json, version, updated_at FROM artifact_data
             WHERE artifact_id = ? AND collection = ? AND doc_id > ?
             ORDER BY doc_id LIMIT ?",
        )
    } else {
        conn.prepare(
            "SELECT doc_id, json, version, updated_at FROM artifact_data
             WHERE artifact_id = ? AND collection = ?
             ORDER BY doc_id LIMIT ?",
        )
    }
    .map_err(|_| "request_failed")?;

    let mut items = Vec::new();
    let mut next_cursor: Option<String> = None;
    let map_row = |r: &rusqlite::Row<'_>| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    };
    let rows_vec: Vec<(String, String, i64, i64)> = if let Some(cur) = after {
        stmt.query_map(params![artifact_id, collection, cur, fetch], map_row)
            .map_err(|_| "request_failed")?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "request_failed")?
    } else {
        stmt.query_map(params![artifact_id, collection, fetch], map_row)
            .map_err(|_| "request_failed")?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "request_failed")?
    };

    for (idx, (did, raw_json, ver, updated_at)) in rows_vec.into_iter().enumerate() {
        if idx >= limit {
            next_cursor = items
                .last()
                .and_then(|v: &Value| v.get("id").and_then(Value::as_str).map(ToOwned::to_owned));
            break;
        }
        let val: Value = serde_json::from_str(&raw_json).map_err(|_| "request_failed")?;
        items.push(json!({
            "id": did,
            "version": ver,
            "updatedAt": updated_at,
            "value": val,
        }));
    }
    Ok(json!({ "items": items, "next": next_cursor }))
}

pub(crate) fn revoke_consent(
    conn: &mut Connection,
    id: &str,
    account_id: Option<&str>,
) -> Result<bool, &'static str> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    let owner: Option<Option<String>> = tx
        .query_row(
            "SELECT owner_account_id FROM artifacts WHERE id = ?",
            params![id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "request_failed")?;
    if let Some(owner_acct) = owner
        && !artifact_visible(owner_acct.as_deref(), account_id)
    {
        return Err("not_found");
    }
    let changed = tx
        .execute(
            "DELETE FROM artifact_consents WHERE artifact_id = ?",
            params![id],
        )
        .map_err(|_| "request_failed")?;
    tx.commit().map_err(|_| "request_failed")?;
    Ok(changed > 0)
}
