//! Read a single original image without projecting or materializing the entire turn.
use super::{catalog::probe_rel_entry, entries, read_database};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read, path::Path};

const LIMIT: usize = 10 * 1024 * 1024;
const FAILED: &str = "storage_unavailable";
type ResultOf<T> = Result<T, &'static str>;

pub enum Source<'a> {
    Blob(&'a str),
    Entry(&'a str, usize),
}

pub struct Original {
    pub bytes: Vec<u8>,
    pub mime: Option<String>,
}

fn has_table(db: &Connection, name: &str) -> ResultOf<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |row| row.get(0),
    )
    .map_err(|_| FAILED)
}

pub fn original(profile: &Path, session: &str, source: Source<'_>) -> ResultOf<Original> {
    if session.is_empty() {
        return Err("invalid_session_id");
    }
    let Some((path, meta)) = probe_rel_entry(profile, &["state", "threads.db"])? else {
        return Err("not_found");
    };
    if !meta.is_file() {
        return Err("operation_restricted");
    }
    let db = read_database(&path)?;
    let tx = db.unchecked_transaction().map_err(|_| FAILED)?;
    match source {
        Source::Blob(hash) => blob(&tx, profile, session, hash),
        Source::Entry(id, index) => {
            if !has_table(&tx, "entries")? {
                return Err("not_found");
            }
            let has_zstd = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('entries') WHERE name = 'json_zstd')",
                [], |row| row.get::<_, bool>(0),
            ).map_err(|_| FAILED)?;
            let sql = if has_zstd {
                "SELECT json, json_zstd FROM entries WHERE session_id=?1 AND entry_id=?2"
            } else {
                "SELECT json FROM entries WHERE session_id=?1 AND entry_id=?2"
            };
            let mut stmt = tx.prepare(sql).map_err(|_| FAILED)?;
            let mut rows = stmt.query(params![session, id]).map_err(|_| FAILED)?;
            let row = rows.next().map_err(|_| FAILED)?.ok_or("not_found")?;
            if row
                .get_ref(0)
                .map_err(|_| FAILED)?
                .as_bytes()
                .map_err(|_| FAILED)?
                .len()
                > 24 * 1024 * 1024
            {
                return Err("too_large");
            }
            let decoded = entries::read_column(row, 0, has_zstd)?;
            let entry: Value = serde_json::from_str(&decoded).map_err(|_| "invalid_entry")?;
            if entry["id"] != id || !matches!(entry["kind"].as_str(), Some("user" | "tool")) {
                return Err("not_found");
            }
            let item = &entry["content"][index];
            let reference = &item["ref"];
            if item["type"] != "ref" || reference["kind"] != "image" {
                return Err("not_found");
            }
            if let Some(hash) = reference["blob"].as_str() {
                return blob(&tx, profile, session, hash);
            }
            let data = reference["data"].as_str().ok_or("not_found")?;
            if data.len() > LIMIT.div_ceil(3) * 4 {
                return Err("too_large");
            }
            let bytes = STANDARD.decode(data).map_err(|_| "invalid_entry")?;
            if bytes.len() > LIMIT {
                return Err("too_large");
            }
            Ok(Original {
                bytes,
                mime: reference["mimeType"].as_str().map(str::to_owned),
            })
        }
    }
}

fn blob(db: &Connection, profile: &Path, session: &str, hash: &str) -> ResultOf<Original> {
    if !super::sidechat::is_valid_blob_hash(hash) {
        return Err("invalid_request");
    }
    // Verify the reference in the bound session before touching shared content.
    let external = if has_table(db, "blob_refs")? {
        db.query_row(
            "SELECT mime, size FROM blob_refs WHERE session_id=?1 AND hash=?2",
            params![session, hash],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()
        .map_err(|_| FAILED)?
    } else {
        None
    };
    let (mime, bytes) = if let Some((mime, size)) = external {
        let size = usize::try_from(size).map_err(|_| "invalid_blob")?;
        if size > LIMIT {
            return Err("too_large");
        }
        let (path, meta) =
            probe_rel_entry(profile, &["state", "blobs", &hash[..2], hash])?.ok_or("not_found")?;
        if !meta.is_file() || meta.len() != size as u64 {
            return Err("invalid_blob");
        }
        let mut bytes = Vec::with_capacity(size);
        File::open(path)
            .map_err(|_| FAILED)?
            .take(size as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| FAILED)?;
        if bytes.len() != size {
            return Err("invalid_blob");
        }
        (mime, bytes)
    } else {
        if !has_table(db, "blobs")? {
            return Err("not_found");
        }
        let (mime, data) = db
            .query_row(
                "SELECT mime, CASE WHEN length(data)<=?3 THEN data END FROM blobs
             WHERE session_id=?1 AND hash=?2",
                params![session, hash, LIMIT as i64],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
            )
            .optional()
            .map_err(|_| FAILED)?
            .ok_or("not_found")?;
        (mime, data.ok_or("too_large")?)
    };
    if format!("{:x}", Sha256::digest(&bytes)) != hash {
        return Err("invalid_blob");
    }
    Ok(Original {
        bytes,
        mime: Some(mime),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_images_are_scoped_to_the_original_session_and_item() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        super::super::threads::create_if_missing(profile).unwrap();
        let db = Connection::open(profile.join("state/threads.db")).unwrap();
        db.execute("INSERT INTO threads VALUES ('s','codex','','{}',1,1)", [])
            .unwrap();
        let json = r#"{"id":"item","kind":"tool","content":[{"type":"ref","ref":{"kind":"image","mimeType":"image/png","data":"AQID"}}]}"#;
        let compressed = zstd::stream::encode_all(json.as_bytes(), 1).unwrap();
        db.execute(
            "INSERT INTO entries VALUES ('s',0,1,'item','tool','',?1)",
            [compressed],
        )
        .unwrap();
        drop(db);
        let fetch = |session: &str, index| original(profile, session, Source::Entry("item", index));
        let found = fetch("s", 0).unwrap();
        assert_eq!(found.bytes, vec![1, 2, 3]);
        assert_eq!(found.mime.as_deref(), Some("image/png"));
        assert!(matches!(fetch("other", 0), Err("not_found")));
        assert!(matches!(fetch("s", 1), Err("not_found")));
    }

    #[test]
    fn shared_blob_requires_a_matching_session_reference_and_digest() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        super::super::threads::create_if_missing(profile).unwrap();
        let db = Connection::open(profile.join("state/threads.db")).unwrap();
        db.execute("INSERT INTO threads VALUES ('s','codex','','{}',1,1)", [])
            .unwrap();
        let hash = format!("{:x}", Sha256::digest(b"abc"));
        db.execute(
            "INSERT INTO blob_refs VALUES ('s',?1,'image/png',3)",
            [&hash],
        )
        .unwrap();
        drop(db);
        let shard = profile.join("state/blobs").join(&hash[..2]);
        std::fs::create_dir_all(&shard).unwrap();
        let file = shard.join(&hash);
        std::fs::write(&file, b"abc").unwrap();
        let fetch = |session: &str| original(profile, session, Source::Blob(&hash));
        assert_eq!(fetch("s").unwrap().bytes, b"abc");
        assert!(matches!(fetch("other"), Err("not_found")));
        std::fs::write(&file, b"xyz").unwrap();
        assert!(matches!(fetch("s"), Err("invalid_blob")));
    }
}
