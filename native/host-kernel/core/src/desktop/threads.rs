//! The broker creates a store only for the first write under the profile lock.
//! Existing schemas, including databases awaiting migration, stay untouched.

use super::catalog::probe_rel_entry;
use rusqlite::{Connection, OpenFlags};
use std::{fs, path::Path};

const FAILED: &str = "request_failed";

pub(crate) fn create_if_missing(profile: &Path) -> Result<(), &'static str> {
    if let Some((_, meta)) = probe_rel_entry(profile, &["state", "threads.db"])? {
        return meta.is_file().then_some(()).ok_or(FAILED);
    }
    for name in ["threads.db-wal", "threads.db-shm", "threads.db-journal"] {
        if probe_rel_entry(profile, &["state", name])?.is_some() {
            return Err(FAILED);
        }
    }
    let state = profile.join("state");
    match probe_rel_entry(profile, &["state"])? {
        Some((_, meta)) if !meta.is_dir() => return Err(FAILED),
        Some(_) => {}
        None => fs::create_dir(&state).map_err(|_| FAILED)?,
    }

    // Publish only a complete schema. A competing creator can never be replaced.
    let tmp = tempfile::NamedTempFile::new_in(&state)
        .map_err(|_| FAILED)?
        .into_temp_path();
    let mut db = Connection::open_with_flags(
        &tmp,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| FAILED)?;
    let tx = db.transaction().map_err(|_| FAILED)?;
    tx.execute_batch(include_str!("threads.sql"))
        .map_err(|_| FAILED)?;
    tx.commit().map_err(|_| FAILED)?;
    db.close().map_err(|_| FAILED)?;
    tmp.persist_noclobber(state.join("threads.db"))
        .map_err(|_| FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_a_complete_empty_database_without_clobbering_existing_rows() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("state/threads.db");
        create_if_missing(root.path()).unwrap();
        let db = Connection::open(&path).unwrap();
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 20);
        db.execute("INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) VALUES ('s','codex','','{}',0,1)", []).unwrap();
        drop(db);
        create_if_missing(root.path()).unwrap();
        let db = Connection::open(path).unwrap();
        let count: i64 = db
            .query_row("SELECT count(*) FROM threads", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn orphaned_wal_is_not_replayed_on_a_new_schema() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir(&state).unwrap();
        fs::write(state.join("threads.db-wal"), b"orphan").unwrap();
        assert_eq!(create_if_missing(root.path()), Err(FAILED));
        assert!(!state.join("threads.db").exists());
        assert_eq!(fs::read(state.join("threads.db-wal")).unwrap(), b"orphan");
    }
}
